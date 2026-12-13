//! 組織の埋め込みのモデルの、まとめての切り替え（10-llm-and-budget.md「接続設定の単位」の「埋め込みのモデル」、
//! 08-search-and-related.md「モデルの変更」、2026-12-13）。
//!
//! - 組織がモデルを選んだだけでは、埋め込みを作り直さない。組織の管理者が、対象のワークスペース全体の見積もりを見てから
//!   まとめて開始する。開始の記録はワークスペースごと（`workspace_embedding_switch`）。組織がモデルを外したときに、
//!   インスタンスの今のモデルへ戻す切り替えも、同じ操作で始める。
//! - 自分で埋め込みのモデルを選んでいるワークスペースは対象外。
//! - 作り直しは、各ワークスペースの予算の範囲で行う。そろうまでは前のモデルで検索を続ける（`search::switch`）。

use anyhow::Result;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit::{self, action};
use crate::config::Config;
use crate::keys::KeyRing;
use crate::llm_settings::Owner;
use crate::search::switch::{self, ModelId, State};
use crate::workspace_db;
use crate::workspace_llm::{self, Starter};

/// 1つのワークスペースの、切り替えの状態と見積もり。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSwitch {
    pub workspace_id: Uuid,
    pub name: String,
    /// 自分で埋め込みのモデルを選んでいるか（まとめての切り替えの対象外）。
    pub own_model: bool,
    /// まとめて開始したら、切り替えが始まるか。
    pub will_start: bool,
    /// notStarted・inProgress・paused・switched・needsMigration（`switch::State`）。
    pub state: &'static str,
    pub active_model: String,
    pub desired_model: String,
    pub chunks_to_embed: i64,
    pub estimated_tokens: i64,
    /// 費用の見積もり（モデルの単価があるときだけ）。
    pub estimated_cost: Option<f64>,
    /// 切り替えを止めた理由（次元数が合わないなど）。
    pub failed_code: Option<String>,
    #[serde(skip)]
    desired: ModelId,
}

/// 開始したら始まる切り替えの合計。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Total {
    pub workspaces: usize,
    pub chunks_to_embed: i64,
    pub estimated_tokens: i64,
    /// 単価のないモデルが1つでもあれば null。
    pub estimated_cost: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub total: Total,
    pub workspaces: Vec<WorkspaceSwitch>,
}

fn total(workspaces: &[WorkspaceSwitch]) -> Total {
    let starting: Vec<&WorkspaceSwitch> = workspaces.iter().filter(|w| w.will_start).collect();
    Total {
        workspaces: starting.len(),
        chunks_to_embed: starting.iter().map(|w| w.chunks_to_embed).sum(),
        estimated_tokens: starting.iter().map(|w| w.estimated_tokens).sum(),
        estimated_cost: starting.iter().map(|w| w.estimated_cost).sum(),
    }
}

/// 組織のすべてのワークスペースの、切り替えの状態と見積もり。
/// 検索用データはワークスペースごとのスキーマにあるので、1つずつ読む（INV-DB-*）。
pub async fn view(
    pool: &PgPool,
    keys: &KeyRing,
    config: &Config,
    organization: Uuid,
) -> Result<View> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, name FROM yomi.workspaces WHERE organization_id = $1 ORDER BY created_at, id",
    )
    .bind(organization)
    .fetch_all(pool)
    .await?;
    let mut workspaces = Vec::new();
    for (id, name) in rows {
        let Some(db) = workspace_db::lookup(pool, id).await? else {
            continue;
        };
        let Some(setup) = workspace_llm::embedding(pool, keys, config, id).await? else {
            break;
        };
        let status = switch::status(pool, &setup.llm, &db, &setup.started).await?;
        let failed_code = workspace_llm::embedding_switch_failure(pool, id).await?;
        // 止まった切り替え（failed_code）は、開始していない状態に戻っている
        let waiting = matches!(status.state, State::NotStarted | State::NeedsMigration);
        let by_organization = matches!(
            workspace_llm::starter(&setup),
            Starter::Organization | Starter::Either
        );
        workspaces.push(WorkspaceSwitch {
            workspace_id: id,
            name,
            own_model: matches!(setup.chosen_by, Some(Owner::Workspace(_))),
            will_start: waiting && by_organization,
            state: status.state.name(),
            active_model: status.active.0,
            desired_model: status.desired.0.clone(),
            chunks_to_embed: status.chunks_to_embed,
            estimated_tokens: status.estimated_tokens,
            estimated_cost: status.estimated_cost,
            failed_code,
            desired: status.desired,
        });
    }
    Ok(View {
        total: total(&workspaces),
        workspaces,
    })
}

/// 切り替えを待っているワークスペースの切り替えを、まとめて開始する。開始したワークスペースを返す（なければ空）。
/// 埋め込みを作るジョブは、呼び出し側が積む。
pub async fn start(
    pool: &PgPool,
    keys: &KeyRing,
    config: &Config,
    organization: Uuid,
    user: Uuid,
) -> Result<Vec<Uuid>> {
    let mut tx = pool.begin().await?;
    // 組織とワークスペースの上書きの保存は、組織の行のロックを待つ。対象を読んでから記録するまで、モデルを変えさせない
    sqlx::query("SELECT 1 FROM yomi.organizations WHERE id = $1 FOR NO KEY UPDATE")
        .bind(organization)
        .execute(&mut *tx)
        .await?;
    let view = view(pool, keys, config, organization).await?;
    let mut started = Vec::new();
    // ワークスペースの数だけなので、1つずつ記録する（それぞれの監査ログに載せるため）
    for w in view.workspaces.iter().filter(|w| w.will_start) {
        if !workspace_llm::start_embedding_switch(&mut *tx, w.workspace_id, &w.desired, user)
            .await?
        {
            // 見積もりの後に消されたワークスペース
            continue;
        }
        audit::record(
            &mut *tx,
            Some(w.workspace_id),
            Some(user),
            action::EMBEDDING_SWITCH_STARTED,
            &[w.workspace_id],
        )
        .await?;
        started.push(w.workspace_id);
    }
    if started.is_empty() {
        return Ok(started);
    }
    audit::record_in_organization(
        &mut *tx,
        organization,
        Some(user),
        action::ORGANIZATION_EMBEDDING_SWITCH_STARTED,
        &[organization],
        false,
        Some(&serde_json::json!({ "workspaces": started.len() })),
    )
    .await?;
    tx.commit().await?;
    Ok(started)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(will_start: bool, tokens: i64, cost: Option<f64>) -> WorkspaceSwitch {
        WorkspaceSwitch {
            workspace_id: Uuid::nil(),
            name: String::new(),
            own_model: false,
            will_start,
            state: State::NotStarted.name(),
            active_model: "old".into(),
            desired_model: "new".into(),
            chunks_to_embed: 1,
            estimated_tokens: tokens,
            estimated_cost: cost,
            failed_code: None,
            desired: ("new".into(), 8),
        }
    }

    #[test]
    fn totals_count_only_the_workspaces_that_will_start() {
        let mut all = vec![
            workspace(true, 10, Some(0.5)),
            workspace(false, 100, Some(5.0)),
            workspace(true, 20, Some(0.25)),
        ];
        let t = total(&all);
        assert_eq!(
            (t.workspaces, t.chunks_to_embed, t.estimated_tokens),
            (2, 2, 30)
        );
        assert_eq!(t.estimated_cost, Some(0.75));
        // 単価が分からないものがあれば、少なく見せない
        all.push(workspace(true, 1, None));
        assert_eq!(total(&all).estimated_cost, None);
    }
}
