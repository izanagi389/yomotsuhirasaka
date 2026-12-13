//! 管理API: 組織の LLM の接続設定の上書き（10-llm-and-budget.md「接続設定の単位」の「組織」、2026-12-13、INV-ORG-11）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/organizations/{org}/llm | 上書きを許されているか・選べる接続先の名前・今の上書き（キーは「設定済みか」だけ）・ワークスペースの上書きを禁止しているか | サーバー管理者・その組織の管理者（多要素認証） |
//! | PUT | /api/admin/organizations/{org}/llm | 上書きを保存する（接続先は名前で選ぶ。URL は受け付けない） | 同上（再認証） |
//! | DELETE | /api/admin/organizations/{org}/llm | 上書きをやめて、インスタンスの設定に戻す（キーも消す） | 同上（再認証） |
//! | PUT | /api/admin/organizations/{org}/llm/workspace-overrides | 組織のワークスペースの上書きを禁止する・禁止をやめる（禁止したら、保存してある上書きをキーごと消す） | 同上（再認証） |
//! | GET | /api/admin/organizations/{org}/llm/embedding-switch | 埋め込みのモデルの切り替えの、ワークスペースごとの状態と見積もり、合計 | 同上 |
//! | POST | /api/admin/organizations/{org}/llm/embedding-switch | 切り替えをまとめて開始する（見積もりを見てから。自分でモデルを選んだワークスペースは対象外） | 同上（再認証） |
//!
//! - 上書きを許すかどうかは、サーバー管理者が `PATCH /api/admin/organizations/{org}` の `llmOverride` で決める。
//! - その組織の管理者でなければ、存在しない組織と同じ404にする。
//! - 監査ログには、変えた項目の名前だけを残す。キーの値は、応答・ログ・監査ログ・エラーのどこにも出さない。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use uuid::Uuid;

use super::AppState;
use super::admin_organizations::{parse_id, require_reauth};
use super::admin_workspace_llm::{nothing_to_switch, rejection};
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access;
use crate::auth::session::Current;
use crate::llm_settings::Change;
use crate::organization_llm::{self, View};
use crate::{organization_embedding, organizations};

async fn organization_view(state: &AppState, org: Uuid) -> Result<Json<View>, ApiError> {
    organization_llm::view(&state.pool, &state.config, org)
        .await?
        .map(Json)
        .ok_or_else(ApiError::not_found)
}

pub async fn get(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<View>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    organization_view(&state, org).await
}

pub async fn put(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
    JsonBody(change): JsonBody<Change>,
) -> Result<Json<View>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    require_reauth(&current)?;
    organization_llm::save(
        &state.pool,
        &state.keys,
        &state.config,
        org,
        current.user_id,
        &change,
    )
    .await?
    .map_err(rejection)?;
    organization_view(&state, org).await
}

pub async fn delete(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<StatusCode, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    require_reauth(&current)?;
    organization_llm::remove(&state.pool, org, current.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceOverrides {
    forbidden: bool,
}

pub async fn put_workspace_overrides(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
    JsonBody(req): JsonBody<WorkspaceOverrides>,
) -> Result<Json<View>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    require_reauth(&current)?;
    let found = organization_llm::set_workspace_overrides_forbidden(
        &state.pool,
        org,
        current.user_id,
        req.forbidden,
    )
    .await?;
    if !found {
        return Err(ApiError::not_found());
    }
    organization_view(&state, org).await
}

async fn embedding_view(
    state: &AppState,
    org: Uuid,
) -> Result<organization_embedding::View, ApiError> {
    Ok(organization_embedding::view(&state.pool, &state.keys, &state.config, org).await?)
}

/// 組織の管理者であり、組織が削除を始めていないことを確かめる。
async fn active_organization(
    state: &AppState,
    current: &Current,
    org: &str,
) -> Result<Uuid, ApiError> {
    let org = parse_id(org)?;
    access::organization_admin(&state.pool, current, org).await??;
    if !organizations::is_active(&state.pool, org).await? {
        return Err(ApiError::not_found());
    }
    Ok(org)
}

pub async fn get_embedding_switch(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<organization_embedding::View>, ApiError> {
    let org = active_organization(&state, &current, &org).await?;
    Ok(Json(embedding_view(&state, org).await?))
}

pub async fn start_embedding_switch(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<organization_embedding::View>, ApiError> {
    let org = active_organization(&state, &current, &org).await?;
    require_reauth(&current)?;
    let user = current.user_id;
    let started =
        organization_embedding::start(&state.pool, &state.keys, &state.config, org, user).await?;
    if started.is_empty() {
        return Err(nothing_to_switch());
    }
    // 新しいモデルの埋め込みを、すぐに作り始める
    for ws in started {
        super::admin_publishing::schedule_search(&state, ws).await;
    }
    Ok(Json(embedding_view(&state, org).await?))
}
