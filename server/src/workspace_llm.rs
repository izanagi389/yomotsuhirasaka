//! ワークスペースで使う LLM の接続設定（10-llm-and-budget.md「接続設定の単位」、Q26、INV-LLM-01, 02、INV-ORG-11）。
//!
//! - 設定は、ワークスペースの上書き → 組織の上書き → インスタンスの設定の順に、項目ごとに引き継ぐ（`llm_tiers`）。
//!   保存の形と、接続先・APIキーの扱いは `llm_settings`、組織の上書きは `organization_llm`。
//! - ワークスペースの上書きを許すかどうかは、サーバー管理者がワークスペースごとに決める（`workspace_limits.llm_override`。
//!   既定は許さない）。許可を取り消したら、上書きの設定（キーを含む）を消し、上の段の設定に戻る。組織の管理者は、組織の
//!   ワークスペースの上書きをまとめて禁止できる。
//! - チャット（回答の生成）と画像を読むモデル（代替テキストの案。2026-11-17）は、[`effective`] の接続先・キー・モデルで呼ぶ。
//!   送信は外部への送信の共通の仕組みを通る（IPアドレスの固定・内部の宛先の遮断）。
//! - 埋め込みは、ワークスペースがモデルを選んだときだけ、引き継いだ接続先・キーで作る（[`embedding`]）。モデルはサーバーの設定の
//!   許可の一覧（`[[llm.allowed_embedding_models]]`）の中から選ぶ。モデルを変えたら、すべてのチャンクの埋め込みを作り直す
//!   ので、manageLlm を持つ人が見積もりを見てから開始する（[`start_embedding_switch`]）。そろうまでは前のモデルで検索を
//!   続ける（`search::switch`。INV-EMB-01 と同じ考え方）。次元数が合わなければ、切り替えを止めて理由を記録する。
//! - 許可の一覧から名前が消えた接続先やモデルの上書きは使わず、上の段の設定で動く。

use anyhow::Result;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::{Config, LlmConfig, NextEmbeddingConfig};
use crate::keys::KeyRing;
use crate::llm_settings::{self, Change, Owner, Rejected, Settings};
use crate::llm_tiers::Tiers;
use crate::search::switch::{self, ModelId};

/// サーバー管理者がワークスペースに上書きを許しているか（組織の管理者による禁止は含まない）。
pub async fn allowed(pool: &PgPool, workspace: Uuid) -> Result<bool> {
    Ok(
        sqlx::query_scalar(
            "SELECT llm_override FROM yomi.workspace_limits WHERE workspace_id = $1",
        )
        .bind(workspace)
        .fetch_optional(pool)
        .await?
        .unwrap_or(false),
    )
}

/// ワークスペースで使う LLM の設定（上書きがあれば、インスタンスの設定に重ねたもの）と、接続先の名前（インスタンスなら空）。
/// インスタンスに LLM の設定がなければ None。
pub async fn effective(
    pool: &PgPool,
    keys: &KeyRing,
    config: &Config,
    workspace: Uuid,
) -> Result<Option<(LlmConfig, String)>> {
    let Some(base) = config.llm.as_ref() else {
        return Ok(None);
    };
    let tiers = Tiers::load(pool, base, workspace).await?;
    for owner in tiers.skipped() {
        tracing::warn!(
            ?owner,
            "the LLM endpoint of an override is no longer allowed; using the settings above it"
        );
    }
    let connection = tiers.connection(base, keys)?;
    let (input_price, output_price) = tiers.chat_prices(base);
    // 埋め込みのモデルはインスタンスの設定のまま（埋め込みは [`embedding`] の設定で作る）
    Ok(Some((
        LlmConfig {
            base_url: connection.base_url,
            api_key: connection.api_key,
            chat_model: tiers.chat_model(base),
            vision_model: tiers.vision_model(base),
            chat_input_price_per_million_tokens: input_price,
            chat_output_price_per_million_tokens: output_price,
            ..base.current()
        },
        connection.endpoint,
    )))
}

/// ワークスペースの埋め込みの設定（`search::switch` に渡す）。
#[derive(Debug, Clone)]
pub struct EmbeddingSetup {
    /// 埋め込みの接続先。今のモデルはインスタンスのもの、切り替え先はワークスペースが選んだモデル（なければインスタンスの
    /// 切り替え先）。
    pub llm: LlmConfig,
    /// 開始の操作で記録された切り替え先（インスタンスの切り替えと、このワークスペースの切り替え。止まったものは除く）。
    pub started: Vec<ModelId>,
    /// ワークスペースが埋め込みのモデルを上書きしているか。
    pub overridden: bool,
}

/// ワークスペースの埋め込みの設定。インスタンスに LLM の設定がなければ None。
pub async fn embedding(
    pool: &PgPool,
    keys: &KeyRing,
    config: &Config,
    workspace: Uuid,
) -> Result<Option<EmbeddingSetup>> {
    let Some(base) = config.llm.as_ref() else {
        return Ok(None);
    };
    let mut started: Vec<ModelId> = switch::started(pool).await?.into_iter().collect();
    let own: Option<(String, i32)> = sqlx::query_as(
        "SELECT model, dimensions FROM yomi.workspace_embedding_switch
         WHERE workspace_id = $1 AND failed_code IS NULL",
    )
    .bind(workspace)
    .fetch_optional(pool)
    .await?;
    started.extend(own.map(|(m, d)| (m, u32::try_from(d).unwrap_or(0))));
    let mut llm = base.clone();
    let mut overridden = false;
    let tiers = Tiers::load(pool, base, workspace).await?;
    if let Some(chosen) = tiers.workspace().and_then(|t| t.embedding_model.as_ref())
        && let Some(m) = base
            .allowed_embedding_models
            .iter()
            .find(|m| &m.model == chosen)
    {
        // ワークスペースのモデルを「切り替え先」にする（インスタンスの切り替え先より優先する）。
        // 接続先を自分で決めていなければ、上の段の接続先とキーで作る
        let connection = tiers.connection(base, keys)?;
        llm.next_embedding = Some(NextEmbeddingConfig {
            model: m.model.clone(),
            dimensions: m.dimensions,
            base_url: Some(connection.base_url),
            api_key: Some(connection.api_key),
            embedding_price_per_million_tokens: m.embedding_price_per_million_tokens,
        });
        overridden = true;
    }
    Ok(Some(EmbeddingSetup {
        llm,
        started,
        overridden,
    }))
}

/// ワークスペースから切り替えを始めてよいか。ワークスペースが選んだモデルへの切り替えと、インスタンスの今のモデルへ戻す切り替え
/// だけ。インスタンスの切り替え先（`[llm.next_embedding]`）への切り替えは、サーバー管理者が始める。
pub fn workspace_may_start(setup: &EmbeddingSetup, desired: &ModelId) -> bool {
    let chosen = setup
        .overridden
        .then(|| setup.llm.next())
        .flatten()
        .map(|n| (n.embedding_model, n.embedding_dimensions));
    let instance_current = (
        setup.llm.embedding_model.clone(),
        setup.llm.embedding_dimensions,
    );
    chosen.as_ref() == Some(desired) || *desired == instance_current
}

/// ワークスペースの埋め込みのモデルの切り替えを開始する（前の記録は書き直す）。
pub async fn start_embedding_switch(
    executor: impl sqlx::PgExecutor<'_>,
    workspace: Uuid,
    model: &ModelId,
    user: Uuid,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO yomi.workspace_embedding_switch (workspace_id, model, dimensions, started_by)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (workspace_id) DO UPDATE SET model = $2, dimensions = $3, started_by = $4,
           started_at = now(), failed_code = NULL",
    )
    .bind(workspace)
    .bind(&model.0)
    .bind(i32::try_from(model.1).unwrap_or(i32::MAX))
    .bind(user)
    .execute(executor)
    .await?;
    Ok(())
}

/// ワークスペースの切り替えを止める（次元数が合わないなど。理由の種類だけを記録する）。
pub async fn embedding_switch_failed(
    pool: &PgPool,
    workspace: Uuid,
    model: &ModelId,
    code: &str,
) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE yomi.workspace_embedding_switch SET failed_code = $4
         WHERE workspace_id = $1 AND model = $2 AND dimensions = $3 AND failed_code IS NULL",
    )
    .bind(workspace)
    .bind(&model.0)
    .bind(i32::try_from(model.1).unwrap_or(i32::MAX))
    .bind(code)
    .execute(pool)
    .await?
    .rows_affected()
        > 0)
}

/// ワークスペースの切り替えが止まった理由（なければ None）。
pub async fn embedding_switch_failure(pool: &PgPool, workspace: Uuid) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT failed_code FROM yomi.workspace_embedding_switch WHERE workspace_id = $1 AND failed_code IS NOT NULL",
    )
    .bind(workspace)
    .fetch_optional(pool)
    .await?)
}

/// ワークスペースのチャットの設定のうち、予算の画面に出すもの（キーは復号しない）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatTerms {
    /// チャットのモデルが、どれかの段で決まっているか。
    pub configured: bool,
    /// 単価（100万トークンあたり）。なければ費用を出さない。
    pub input_price: Option<f64>,
    pub output_price: Option<f64>,
}

pub async fn chat_terms(pool: &PgPool, config: &Config, workspace: Uuid) -> Result<ChatTerms> {
    let Some(base) = config.llm.as_ref() else {
        return Ok(ChatTerms::default());
    };
    let tiers = Tiers::load(pool, base, workspace).await?;
    let (input_price, output_price) = tiers.chat_prices(base);
    Ok(ChatTerms {
        configured: tiers.chat_model(base).is_some(),
        input_price,
        output_price,
    })
}

/// 管理APIで返す設定（キーそのものは返さない）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// サーバー管理者が上書きを許しているか。
    pub allowed: bool,
    /// 組織の管理者が、組織のワークスペースの上書きを禁止しているか（禁止の間は、許されていても上書きできない）。
    pub forbidden_by_organization: bool,
    /// 選べる接続先の名前（サーバーの設定の許可の一覧）。
    pub endpoints: Vec<String>,
    /// 選べる埋め込みのモデルの名前（サーバーの設定の許可の一覧）。
    pub embedding_models: Vec<String>,
    /// 今の上書き（なければ null。上の段の設定で動く）。
    pub settings: Option<Settings>,
    /// 上書きしていない項目を引き継ぐ、上の段。
    pub inherited: Inherited,
}

/// 引き継ぐ段。組織の設定なら、接続先とモデルの名前を見せる。キーについては何も見せない（設定済みかどうかも、日時も）。
/// インスタンスの設定なら、その事実だけを見せる（10-llm-and-budget.md「接続設定の単位」の「見え方」）。
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "source",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Inherited {
    /// 組織が決めていない項目は null（インスタンスの設定を使う）。
    Organization {
        endpoint: Option<String>,
        chat_model: Option<String>,
        vision_model: Option<String>,
    },
    Instance,
}

pub async fn view(pool: &PgPool, config: &Config, workspace: Uuid) -> Result<View> {
    let embedding_models = config
        .llm
        .iter()
        .flat_map(|l| l.allowed_embedding_models.iter().map(|m| m.model.clone()))
        .collect();
    let tiers = match config.llm.as_ref() {
        Some(base) => Some(Tiers::load(pool, base, workspace).await?),
        None => None,
    };
    let inherited = match tiers.as_ref().and_then(Tiers::organization) {
        Some(t) => Inherited::Organization {
            endpoint: t.endpoint().map(str::to_owned),
            chat_model: t.chat_model.clone(),
            vision_model: t.vision_model.clone(),
        },
        None => Inherited::Instance,
    };
    Ok(View {
        allowed: allowed(pool, workspace).await?,
        forbidden_by_organization: forbidden(pool, workspace).await?,
        endpoints: llm_settings::endpoint_names(config),
        embedding_models,
        settings: llm_settings::read(pool, Owner::Workspace(workspace)).await?,
        inherited,
    })
}

/// 組織の管理者が、このワークスペースの組織の上書きを禁止しているか。
async fn forbidden(pool: &PgPool, workspace: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT o.workspace_llm_forbidden
         FROM yomi.workspaces w JOIN yomi.organizations o ON o.id = w.organization_id
         WHERE w.id = $1",
    )
    .bind(workspace)
    .fetch_optional(pool)
    .await?
    .unwrap_or(false))
}

/// 上書きの許可の変更と、上書きの保存を、ワークスペースごとに1つずつ行うためのロック（トランザクションの間）。
/// 許可の取り消しと同時に保存して、消したはずのキーが残るのを防ぐ。
/// `workspace_limits` の行のロックにはしない: ワークスペースの削除（`workspace_db::destroy`）は、`workspaces` の行の後に
/// `workspace_limits` の行をロックするので、保存（外部キーの確認で `workspaces` の行を後からロックする）と逆順になる。
pub async fn lock_permission(conn: &mut sqlx::PgConnection, workspace: Uuid) -> Result<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('yomi:workspace-llm:' || $1::text, 0))",
    )
    .bind(workspace)
    .execute(conn)
    .await?;
    Ok(())
}

/// 上書きしてよいかを、許可と禁止が変わらないようにロックしてから確かめる。
async fn lock_allowed(
    tx: &mut sqlx::PgConnection,
    workspace: Uuid,
) -> Result<Result<(), Rejected>> {
    lock_permission(&mut *tx, workspace).await?;
    let allowed: Option<bool> = sqlx::query_scalar(
        "SELECT llm_override FROM yomi.workspace_limits WHERE workspace_id = $1",
    )
    .bind(workspace)
    .fetch_optional(&mut *tx)
    .await?;
    if !allowed.unwrap_or(false) {
        return Ok(Err(Rejected::NotAllowed));
    }
    let forbidden: Option<bool> = sqlx::query_scalar(
        "SELECT o.workspace_llm_forbidden FROM yomi.organizations o
         WHERE o.id = (SELECT organization_id FROM yomi.workspaces WHERE id = $1) FOR SHARE",
    )
    .bind(workspace)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(match forbidden {
        Some(false) => Ok(()),
        Some(true) | None => Err(Rejected::ForbiddenByOrganization),
    })
}

/// 上書きを保存する（なければ作る）。
pub async fn save(
    pool: &PgPool,
    keys: &KeyRing,
    config: &Config,
    workspace: Uuid,
    user: Uuid,
    change: &Change,
) -> Result<Result<(), Rejected>> {
    let mut tx = pool.begin().await?;
    if let Err(rejected) = lock_allowed(&mut tx, workspace).await? {
        return Ok(Err(rejected));
    }
    let owner = Owner::Workspace(workspace);
    let fields = match llm_settings::store(&mut tx, keys, config, owner, user, change).await? {
        Ok(fields) => fields,
        Err(rejected) => return Ok(Err(rejected)),
    };
    crate::audit::record_full(
        &mut *tx,
        Some(workspace),
        Some(user),
        crate::audit::action::LLM_OVERRIDE_CHANGED,
        &[],
        false,
        Some(&serde_json::json!({ "fields": fields })),
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(()))
}

/// 上書きをやめる（上の段の設定に戻す。キーも消す）。消したものがなければ false。
pub async fn remove<'e>(executor: impl sqlx::PgExecutor<'e>, workspace: Uuid) -> Result<bool> {
    llm_settings::remove(executor, Owner::Workspace(workspace)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspaces_start_only_their_own_or_back_to_the_instance_model() {
        let base = LlmConfig {
            base_url: "https://llm.example.test/v1".into(),
            api_key: "k".into(),
            embedding_model: "current".into(),
            embedding_dimensions: 8,
            embedding_price_per_million_tokens: None,
            default_workspace_embedding_tokens_per_month: None,
            default_workspace_embedding_tokens_per_day: None,
            chat_model: None,
            vision_model: None,
            chat_input_price_per_million_tokens: None,
            chat_output_price_per_million_tokens: None,
            default_workspace_answer_input_tokens_per_month: None,
            default_workspace_answer_input_tokens_per_day: None,
            default_workspace_answer_output_tokens_per_month: None,
            default_workspace_answer_output_tokens_per_day: None,
            default_workspace_assist_input_tokens_per_month: None,
            default_workspace_assist_input_tokens_per_day: None,
            default_workspace_assist_output_tokens_per_month: None,
            default_workspace_assist_output_tokens_per_day: None,
            next_embedding: Some(NextEmbeddingConfig {
                model: "next".into(),
                dimensions: 16,
                base_url: None,
                api_key: None,
                embedding_price_per_million_tokens: None,
            }),
            allowed_endpoints: Vec::new(),
            allowed_embedding_models: Vec::new(),
        };
        let id = |m: &str, d: u32| (m.to_owned(), d);
        // 上書きしていない: インスタンスの切り替え先へは始められない。今のモデルへ戻すのはよい
        let instance = EmbeddingSetup {
            llm: base.clone(),
            started: Vec::new(),
            overridden: false,
        };
        assert!(!workspace_may_start(&instance, &id("next", 16)));
        assert!(workspace_may_start(&instance, &id("current", 8)));
        // 上書きしている: 選んだモデル（切り替え先として渡したもの）へは始められる
        let own = EmbeddingSetup {
            llm: base,
            started: Vec::new(),
            overridden: true,
        };
        assert!(workspace_may_start(&own, &id("next", 16)));
        assert!(!workspace_may_start(&own, &id("other", 4)));
    }
}
