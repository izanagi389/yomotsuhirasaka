//! 管理API: 組織のテンプレート（11-permissions-and-audit.md「組織のテンプレート」、13-security.md「デプロイ」）。
//!
//! | メソッド | パス | 内容 |
//! |---|---|---|
//! | POST | /api/admin/organizations/{org}/templates/{name}/deploy | 組織にテンプレートをデプロイする（その組織を選んだデプロイの範囲の個人トークンだけ）。`dryRun` なら検査だけ |
//! | GET | /api/admin/organizations/{org}/templates | 組織のテンプレートの一覧（組織の管理者とサーバー管理者） |
//! | GET | /api/admin/organizations/{org}/bundled-templates | 組織での同梱のテンプレートの一覧（組織の管理者とサーバー管理者） |
//! | POST | /api/admin/organizations/{org}/bundled-templates/{name}/deploy | 組織に同梱のテンプレートをデプロイする（組織の管理者とサーバー管理者のセッションと再認証） |
//!
//! ほかの組織や、トークンで選んでいない組織は、存在しない組織と同じ応答にする（INV-ORG-10）。

use axum::Json;
use axum::extract::{Path, Request, State};
use uuid::Uuid;

use super::AppState;
use super::admin_templates::{
    BundledDeployRequest, BundledTemplate, DeployRequest, DeployResponse, DeployToken,
    TemplateOption, bundled_in, deploy_bundled_in, run_deploy, templates_in, valid_target,
};
use super::error::ApiError;
use super::extract::{AuthSession, read_json, require_cookie_session};
use crate::access;

/// 組織にデプロイする。トークンで選んだ組織でなければ、存在しない組織と同じ404にする（組織の存在を知らせない）。
pub async fn deploy(
    State(state): State<AppState>,
    token: DeployToken,
    Path((org, name)): Path<(String, String)>,
    request: Request,
) -> Result<Json<DeployResponse>, ApiError> {
    let organization_id = Uuid::parse_str(&org).map_err(|_| ApiError::not_found())?;
    if organization_id != token.organization_id {
        return Err(ApiError::not_found());
    }
    valid_target(&name)?;
    let req: DeployRequest = read_json(request).await?;
    let flags = req.flags();
    run_deploy(
        &state,
        organization_id,
        &name,
        req.manifest,
        flags,
        token.current.user_id,
    )
    .await
}

/// 組織の管理者かサーバー管理者のセッションでだけ通す（ほかの組織は、存在しない組織と同じ404）。
async fn organization_session(
    state: &AppState,
    current: &crate::auth::session::Current,
    org: &str,
) -> Result<Uuid, ApiError> {
    let organization_id = Uuid::parse_str(org).map_err(|_| ApiError::not_found())?;
    let access = access::organization_admin(&state.pool, current, organization_id).await??;
    require_cookie_session(current)?;
    Ok(access.organization_id)
}

/// 組織のテンプレートの一覧（デプロイ済みのものと、まだデプロイしていない同梱のもの）。
pub async fn list(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<Vec<TemplateOption>>, ApiError> {
    let organization_id = organization_session(&state, &current, &org).await?;
    templates_in(&state, organization_id).await
}

/// 組織での同梱のテンプレートの一覧。
pub async fn bundled(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<Vec<BundledTemplate>>, ApiError> {
    let organization_id = organization_session(&state, &current, &org).await?;
    bundled_in(&state, organization_id).await
}

/// 組織に同梱のテンプレートをデプロイする（再認証は試行でなければ求める）。
pub async fn deploy_bundled(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, name)): Path<(String, String)>,
    request: Request,
) -> Result<Json<DeployResponse>, ApiError> {
    let organization_id = organization_session(&state, &current, &org).await?;
    let _slot = state.long_request(&current)?;
    let req: BundledDeployRequest = read_json(request).await?;
    deploy_bundled_in(&state, &current, organization_id, &name, req).await
}
