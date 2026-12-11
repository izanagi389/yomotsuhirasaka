//! 管理API: ワークスペースの監査ログの書き出し先（Webhook。11-permissions-and-audit.md「外部への書き出し」、計画の14番）。
//!
//! | メソッド | パス | 内容 |
//! |---|---|---|
//! | GET | /api/admin/workspaces/{ws}/audit-sinks | 書き出し先の一覧（状態: 送れていない理由、停止） |
//! | POST | /api/admin/workspaces/{ws}/audit-sinks | 作る（`{url}`）。署名の秘密は、この応答で一度だけ返す |
//! | DELETE | /api/admin/workspaces/{ws}/audit-sinks/{id} | 消す |
//! | POST | /api/admin/workspaces/{ws}/audit-sinks/{id}/resume | 停止したものを再開する（続きから送る） |
//! | GET・POST | /api/admin/organizations/{org}/audit-sinks | 組織の書き出し先の一覧・作成（ワークスペースと同じ形） |
//! | DELETE | /api/admin/organizations/{org}/audit-sinks/{id} | 組織の書き出し先を消す |
//! | POST | /api/admin/organizations/{org}/audit-sinks/{id}/resume | 組織の書き出し先を再開する |
//!
//! - ワークスペースのものは、そのワークスペースの管理者とサーバー管理者だけ。組織のものは、その組織の管理者と
//!   サーバー管理者だけ（ほかの組織は存在しない組織と同じ 404。INV-ORG-01）。変更は再認証が要り、監査ログに残る。
//! - 届くのは、ワークスペースのものにはそのワークスペースの記録だけ（INV-AUD-03）、組織のものには組織の操作と
//!   その組織のワークスペースの記録だけ（Q10）。どちらも作った時点より後のもの。送るのは `audit_export.rs`。
//! - 宛先は記事の Webhook と同じく、登録の時点と送るたびに外部への送信の仕組み（egress）で確かめる。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AppState;
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access;
use crate::audit::{self, action};
use crate::audit_export;

/// ワークスペース・組織あたりの書き出し先の上限。
const MAX_SINKS: i64 = 5;
/// URL の長さの上限。
const MAX_URL_CHARS: usize = 2048;

/// 持ち主で絞る条件（$1 がワークスペース、$2 が組織。`Owner::columns`）。
const OWNED_BY: &str =
    "workspace_id IS NOT DISTINCT FROM $1 AND organization_id IS NOT DISTINCT FROM $2";

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;

fn parse_id(id: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(id).map_err(|_| ApiError::not_found())
}

/// 書き出し先の持ち主。
#[derive(Debug, Clone, Copy)]
enum Owner {
    Workspace(Uuid),
    Organization(Uuid),
}

impl Owner {
    /// 持ち主の列の値（`workspace_id`, `organization_id`）。どちらか一方だけが入る。
    /// SQL は列を組み立てず、両方を `IS NOT DISTINCT FROM` で比べる。
    fn columns(self) -> (Option<Uuid>, Option<Uuid>) {
        match self {
            Owner::Workspace(id) => (Some(id), None),
            Owner::Organization(id) => (None, Some(id)),
        }
    }
    fn id(self) -> Uuid {
        match self {
            Owner::Workspace(id) | Owner::Organization(id) => id,
        }
    }
    fn workspace(raw: &str) -> Result<Self, ApiError> {
        Ok(Owner::Workspace(parse_id(raw)?))
    }
    fn organization(raw: &str) -> Result<Self, ApiError> {
        Ok(Owner::Organization(parse_id(raw)?))
    }

    /// 書き出し先の操作の監査ログ。ワークスペースのものはワークスペースに、組織のものは組織に残す。
    async fn record(
        self,
        executor: impl sqlx::PgExecutor<'_>,
        actor: Uuid,
        what: &str,
        sink: Uuid,
    ) -> anyhow::Result<()> {
        match self {
            Owner::Workspace(ws) => {
                audit::record(executor, Some(ws), Some(actor), what, &[sink]).await
            }
            Owner::Organization(org) => {
                audit::record_in_organization(
                    executor,
                    org,
                    Some(actor),
                    what,
                    &[org, sink],
                    false,
                    None,
                )
                .await
            }
        }
    }
}

async fn admin(
    state: &AppState,
    current: &crate::auth::session::Current,
    owner: Owner,
    change: bool,
) -> Result<(), ApiError> {
    match owner {
        Owner::Workspace(ws) => {
            access::workspace_admin(&state.pool, current, ws).await??;
        }
        Owner::Organization(org) => {
            access::organization_admin(&state.pool, current, org).await??;
        }
    }
    if change && !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sink {
    id: Uuid,
    url: String,
    created_at: String,
    /// 送れなくなった時刻（送れていれば null）。
    failing_since: Option<String>,
    /// 最後の失敗の理由のコード（相手の応答の本文は記録しない）。
    last_error: Option<String>,
    /// 停止した時刻（7日間続けて送れなかったとき）。
    stopped_at: Option<String>,
}

pub async fn list(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<Vec<Sink>>, ApiError> {
    list_of(&state, &current, Owner::workspace(&ws)?).await
}

pub async fn organization_list(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<Vec<Sink>>, ApiError> {
    list_of(&state, &current, Owner::organization(&org)?).await
}

async fn list_of(
    state: &AppState,
    current: &crate::auth::session::Current,
    owner: Owner,
) -> Result<Json<Vec<Sink>>, ApiError> {
    type Row = (
        Uuid,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    admin(state, current, owner, false).await?;
    let (workspace, organization) = owner.columns();
    let rows: Vec<Row> = sqlx::query_as(crate::sql!(
        "SELECT id, url, to_char(created_at AT TIME ZONE 'UTC', {RFC3339}),
                to_char(failing_since AT TIME ZONE 'UTC', {RFC3339}), last_error,
                to_char(stopped_at AT TIME ZONE 'UTC', {RFC3339})
         FROM yomi.audit_sinks WHERE {OWNED_BY} ORDER BY created_at"
    ))
    .bind(workspace)
    .bind(organization)
    .fetch_all(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    Ok(Json(
        rows.into_iter()
            .map(
                |(id, url, created_at, failing_since, last_error, stopped_at)| Sink {
                    id,
                    url,
                    created_at,
                    failing_since,
                    last_error,
                    stopped_at,
                },
            )
            .collect(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    url: String,
}

#[derive(Serialize)]
pub struct Created {
    id: Uuid,
    url: String,
    secret: String,
}

fn destination_refused(e: crate::egress::EgressError) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "destination_not_allowed",
        format!(
            "This destination cannot receive audit records ({}). Use an https:// URL that resolves to a public address, \
             or ask the server administrator to allow this internal destination.",
            e.code()
        ),
    )
}

pub async fn create(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
    JsonBody(req): JsonBody<Create>,
) -> Result<(StatusCode, Json<Created>), ApiError> {
    create_for(&state, &current, Owner::workspace(&ws)?, req).await
}

pub async fn organization_create(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
    JsonBody(req): JsonBody<Create>,
) -> Result<(StatusCode, Json<Created>), ApiError> {
    create_for(&state, &current, Owner::organization(&org)?, req).await
}

async fn create_for(
    state: &AppState,
    current: &crate::auth::session::Current,
    owner: Owner,
    req: Create,
) -> Result<(StatusCode, Json<Created>), ApiError> {
    admin(state, current, owner, true).await?;
    let url = req.url.trim().to_owned();
    if url.is_empty() || url.chars().count() > MAX_URL_CHARS || url.chars().any(char::is_control) {
        return Err(ApiError::bad_request(format!(
            "`url` must be 1 to {MAX_URL_CHARS} characters without control characters."
        )));
    }
    let egress = state
        .egress
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("outbound HTTP is not available"))?;
    egress
        .for_workspace_destinations()
        .check(&url)
        .await
        .map_err(destination_refused)?;

    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    // ワークスペースと組織の ID はどちらも UUID なので、同じ鍵の名前でぶつからない
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('yomi:audit-sinks:' || $1::text, 0))",
    )
    .bind(owner.id())
    .execute(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    let (workspace, organization) = owner.columns();
    let count: i64 = sqlx::query_scalar(crate::sql!(
        "SELECT count(*) FROM yomi.audit_sinks WHERE {OWNED_BY}"
    ))
    .bind(workspace)
    .bind(organization)
    .fetch_one(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    if count >= MAX_SINKS {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "too_many_audit_sinks",
            format!(
                "A workspace or an organization can have at most {MAX_SINKS} audit log destinations."
            ),
        ));
    }
    let id = Uuid::new_v4();
    let (secret, sealed) = audit_export::new_secret(&state.keys, id)?;
    sqlx::query(
        "INSERT INTO yomi.audit_sinks (workspace_id, organization_id, id, url, secret_enc, created_by)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(workspace)
    .bind(organization)
    .bind(id)
    .bind(&url)
    .bind(sealed)
    .bind(current.user_id)
    .execute(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    owner
        .record(&mut *tx, current.user_id, action::AUDIT_SINK_CREATED, id)
        .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok((StatusCode::CREATED, Json(Created { id, url, secret })))
}

pub async fn delete(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    change(
        &state,
        &current,
        Owner::workspace(&ws)?,
        &id,
        Change::Delete,
    )
    .await
}

pub async fn organization_delete(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    change(
        &state,
        &current,
        Owner::organization(&org)?,
        &id,
        Change::Delete,
    )
    .await
}

pub async fn resume(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    change(
        &state,
        &current,
        Owner::workspace(&ws)?,
        &id,
        Change::Resume,
    )
    .await
}

pub async fn organization_resume(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    change(
        &state,
        &current,
        Owner::organization(&org)?,
        &id,
        Change::Resume,
    )
    .await
}

/// 1つの書き出し先への変更。
#[derive(Debug, Clone, Copy)]
enum Change {
    Delete,
    /// 停止したものを再開する（続きから送る）。
    Resume,
}

async fn change(
    state: &AppState,
    current: &crate::auth::session::Current,
    owner: Owner,
    id: &str,
    what: Change,
) -> Result<StatusCode, ApiError> {
    let id = parse_id(id)?;
    admin(state, current, owner, true).await?;
    let (statement, recorded) = match what {
        Change::Delete => (
            crate::sql!("DELETE FROM yomi.audit_sinks WHERE {OWNED_BY} AND id = $3"),
            action::AUDIT_SINK_DELETED,
        ),
        Change::Resume => (
            crate::sql!(
                "UPDATE yomi.audit_sinks
                 SET stopped_at = NULL, failing_since = NULL, last_error = NULL, last_attempt_at = NULL
                 WHERE {OWNED_BY} AND id = $3"
            ),
            action::AUDIT_SINK_RESUMED,
        ),
    };
    let (workspace, organization) = owner.columns();
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let done = sqlx::query(statement)
        .bind(workspace)
        .bind(organization)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(anyhow::Error::from)?
        .rows_affected()
        > 0;
    if !done {
        return Err(ApiError::not_found());
    }
    owner
        .record(&mut *tx, current.user_id, recorded, id)
        .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}
