//! 管理API: 管理者への通知（13-security.md「管理者への通知」、計画の15番）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | POST | /api/admin/workspaces/{ws}/notifications/{id}/read | ワークスペースの通知を「確認した」にする（一覧は「やること」） | そのワークスペースの管理者・サーバー管理者 |
//! | GET | /api/admin/notifications | インスタンス単位の通知（まだ確認していないもの） | サーバー管理者 |
//! | POST | /api/admin/notifications/{id}/read | インスタンス単位の通知を「確認した」にする | サーバー管理者 |
//! | GET | /api/admin/organizations/{org}/notifications | 組織の通知（まだ確認していないもの） | その組織の管理者・サーバー管理者 |
//! | POST | /api/admin/organizations/{org}/notifications/{id}/read | 組織の通知を「確認した」にする | その組織の管理者・サーバー管理者 |
//!
//! - 「確認した」は1人ずつ。記録そのもの（監査ログ）は変えない（INV-AUD-02）。
//! - ワークスペースの管理者には、そのワークスペースの通知だけ。インスタンス単位の通知はサーバー管理者だけ（INV-AUD-08）。
//! - 組織の管理者には、その組織の単位の通知だけ（INV-ORG-09）。ほかの組織は存在しない組織と同じ 404（INV-ORG-01）。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use uuid::Uuid;

use super::AppState;
use super::error::ApiError;
use super::extract::AuthSession;
use crate::access;
use crate::audit::{Entry, Scope};
use crate::notifications;

fn parse(id: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(id).map_err(|_| ApiError::not_found())
}

pub async fn read_workspace(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    access::workspace_admin(&state.pool, &current, ws).await??;
    if notifications::mark_read(&state.pool, Scope::Workspace(ws), current.user_id, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}

pub async fn instance(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
) -> Result<Json<Vec<Entry>>, ApiError> {
    access::server_admin(&current)?;
    Ok(Json(
        notifications::unread(&state.pool, Scope::Instance, current.user_id).await?,
    ))
}

pub async fn read_instance(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    access::server_admin(&current)?;
    if notifications::mark_read(&state.pool, Scope::Instance, current.user_id, parse(&id)?).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}

pub async fn organization(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<Vec<Entry>>, ApiError> {
    let org = parse(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    Ok(Json(
        notifications::unread(&state.pool, Scope::Organization(org), current.user_id).await?,
    ))
}

pub async fn read_organization(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (org, id) = (parse(&org)?, parse(&id)?);
    access::organization_admin(&state.pool, &current, org).await??;
    if notifications::mark_read(&state.pool, Scope::Organization(org), current.user_id, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}
