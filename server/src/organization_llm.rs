//! 組織の LLM の接続設定の上書きと、組織のワークスペースの上書きの禁止（10-llm-and-budget.md「接続設定の単位」の「組織」、
//! 2026-12-13、INV-ORG-11）。
//!
//! - 組織が上書きしてよいかは、サーバー管理者が組織ごとに決める（`organizations.llm_override`。既定は許さない）。
//!   許可を取り消したら、組織の設定をキーごと消す（`admin_organizations::update_organization`）。
//! - 組織の管理者は、組織のワークスペースの上書きをまとめて禁止できる（`organizations.workspace_llm_forbidden`）。
//!   禁止したら、保存してあるワークスペースの上書きをキーごと消す。
//! - 埋め込みのモデルは、選んだだけでは切り替わらない（`organization_embedding`）。
//! - 組織の設定が効くのは、その組織のワークスペースだけ（`llm_tiers`）。

use anyhow::Result;
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::audit::{self, action};
use crate::config::Config;
use crate::keys::KeyRing;
use crate::llm_settings::{self, Change, Owner, Rejected, Settings};

/// 管理APIで返す組織の設定（キーそのものは返さない）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// サーバー管理者が、組織の上書きを許しているか。
    pub allowed: bool,
    /// 組織のワークスペースの上書きを禁止しているか。
    pub workspace_overrides_forbidden: bool,
    /// 選べる接続先の名前（サーバーの設定の許可の一覧）。
    pub endpoints: Vec<String>,
    /// 選べる埋め込みのモデルの名前（サーバーの設定の許可の一覧）。
    pub embedding_models: Vec<String>,
    /// 今の上書き（なければ null。インスタンスの設定で動く）。
    pub settings: Option<Settings>,
}

/// 組織の設定を読む。組織がなければ None。
pub async fn view(pool: &PgPool, config: &Config, organization: Uuid) -> Result<Option<View>> {
    let flags: Option<(bool, bool)> = sqlx::query_as(
        "SELECT llm_override, workspace_llm_forbidden FROM yomi.organizations
         WHERE id = $1 AND deleting_at IS NULL",
    )
    .bind(organization)
    .fetch_optional(pool)
    .await?;
    let Some((allowed, workspace_overrides_forbidden)) = flags else {
        return Ok(None);
    };
    Ok(Some(View {
        allowed,
        workspace_overrides_forbidden,
        endpoints: llm_settings::endpoint_names(config),
        embedding_models: llm_settings::embedding_model_names(config),
        settings: llm_settings::read(pool, Owner::Organization(organization)).await?,
    }))
}

/// 組織の上書きを保存する（なければ作る）。
pub async fn save(
    pool: &PgPool,
    keys: &KeyRing,
    config: &Config,
    organization: Uuid,
    user: Uuid,
    change: &Change,
) -> Result<Result<(), Rejected>> {
    let mut tx = pool.begin().await?;
    // 許可の取り消しと同時に保存して、消したはずのキーが残るのを防ぐため、組織の行をロックしてから確かめる
    let allowed: Option<bool> = sqlx::query_scalar(
        "SELECT llm_override FROM yomi.organizations
         WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(organization)
    .fetch_optional(&mut *tx)
    .await?;
    match allowed {
        Some(true) => {}
        Some(false) => return Ok(Err(Rejected::NotAllowed)),
        None => return Ok(Err(Rejected::NotFound)),
    }
    let owner = Owner::Organization(organization);
    let fields = match llm_settings::store(&mut tx, keys, config, owner, user, change).await? {
        Ok(fields) => fields,
        Err(rejected) => return Ok(Err(rejected)),
    };
    audit::record_in_organization(
        &mut *tx,
        organization,
        Some(user),
        action::ORGANIZATION_LLM_CHANGED,
        &[organization],
        false,
        Some(&serde_json::json!({ "fields": fields })),
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(()))
}

/// 組織の上書きをやめる（インスタンスの設定に戻す。キーも消す）。
pub async fn remove(pool: &PgPool, organization: Uuid, user: Uuid) -> Result<()> {
    let mut tx = pool.begin().await?;
    remove_in(&mut tx, organization, user).await?;
    tx.commit().await?;
    Ok(())
}

/// [`remove`] を、ほかの変更と同じトランザクションの中で行う（許可の取り消し）。
pub async fn remove_in(conn: &mut PgConnection, organization: Uuid, user: Uuid) -> Result<()> {
    if llm_settings::remove(&mut *conn, Owner::Organization(organization)).await? {
        audit::record_in_organization(
            &mut *conn,
            organization,
            Some(user),
            action::ORGANIZATION_LLM_REMOVED,
            &[organization],
            false,
            None,
        )
        .await?;
    }
    Ok(())
}

/// 組織のワークスペースの上書きを、禁止する・禁止をやめる。禁止したら、保存してある上書きをキーごと消す。
/// 組織がなければ false。
pub async fn set_workspace_overrides_forbidden(
    pool: &PgPool,
    organization: Uuid,
    user: Uuid,
    forbidden: bool,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let before: Option<bool> = sqlx::query_scalar(
        "SELECT workspace_llm_forbidden FROM yomi.organizations
         WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(organization)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(before) = before else {
        return Ok(false);
    };
    if before == forbidden {
        return Ok(true);
    }
    sqlx::query("UPDATE yomi.organizations SET workspace_llm_forbidden = $2 WHERE id = $1")
        .bind(organization)
        .bind(forbidden)
        .execute(&mut *tx)
        .await?;
    audit::record_in_organization(
        &mut *tx,
        organization,
        Some(user),
        action::ORGANIZATION_WORKSPACE_LLM_CHANGED,
        &[organization],
        false,
        Some(&serde_json::json!({ "forbidden": forbidden })),
    )
    .await?;
    if forbidden {
        remove_workspace_overrides(&mut tx, organization, user).await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// 組織のすべてのワークスペースの上書きを消す。消したことは、それぞれのワークスペースの監査ログに残す。
async fn remove_workspace_overrides(
    conn: &mut PgConnection,
    organization: Uuid,
    user: Uuid,
) -> Result<()> {
    let removed: Vec<Uuid> = sqlx::query_scalar(
        "DELETE FROM yomi.workspace_llm l USING yomi.workspaces w
         WHERE w.id = l.workspace_id AND w.organization_id = $1
         RETURNING l.workspace_id",
    )
    .bind(organization)
    .fetch_all(&mut *conn)
    .await?;
    // 上書きしていたワークスペースの数だけなので、1件ずつ記録する（それぞれの監査ログに載せるため）
    for workspace in removed {
        llm_settings::forget_embedding_starts(&mut *conn, Owner::Workspace(workspace)).await?;
        audit::record(
            &mut *conn,
            Some(workspace),
            Some(user),
            action::LLM_OVERRIDE_REMOVED,
            &[],
        )
        .await?;
    }
    Ok(())
}
