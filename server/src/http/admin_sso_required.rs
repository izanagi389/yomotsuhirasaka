//! 管理API: 組織のSSO必須（13-security.md「OIDC/SSO」の「SSO必須」、INV-ORG-15、2026-12-28）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/organizations/{org}/sso-required | 今の設定と、有効にすると使えなくなるものの数 | サーバー管理者・その組織の管理者（多要素認証） |
//! | PUT | /api/admin/organizations/{org}/sso-required | 有効・無効を切り替える | 有効は、その組織の入口でログインしパスキーで確かめた管理者だけ。無効は、同じ管理者とサーバー管理者（再認証） |

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use uuid::Uuid;

use super::AppState;
use super::admin_organizations::{parse_id, require_reauth};
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access::{self, OrganizationAccess};
use crate::auth::session::Current;
use crate::sso_required::{self, Rejected, View};

fn sign_in_needed() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "organization_sign_in_needed",
        "Sign in again through this organization's current identity provider to change this setting.",
    )
}

fn rejection(rejected: Rejected) -> ApiError {
    match rejected {
        Rejected::NotFound => ApiError::not_found(),
        Rejected::SignInAgain => sign_in_needed(),
        Rejected::SessionEnded => ApiError::unauthenticated(),
    }
}

/// SSO必須にかかわる設定を変えてよい人か。その組織の入口のセッションで、パスキーで確かめた管理者だけ。
/// `server_admin` が真なら（サーバー管理者として見ていて、許す操作なら）、入口を問わない。
/// 組織の入口の管理者の再認証は、CMS側のパスキーだけが有効になる（`auth::session` の `sso_reauth_counts`）。
pub(super) fn require_entrance_admin(
    current: &Current,
    org: Uuid,
    server_admin: bool,
) -> Result<(), ApiError> {
    if !server_admin && current.entrance_organization_id != Some(org) {
        return Err(sign_in_needed());
    }
    require_reauth(current)
}

/// 切り替えてよい人か。有効にできるのは、その組織の入口のセッションだけ（ログインできることを確かめるため。サーバー管理者も不可）。
fn authorize(
    current: &Current,
    found: OrganizationAccess,
    org: Uuid,
    required: bool,
) -> Result<(), ApiError> {
    require_entrance_admin(current, org, !required && found.server_admin)
}

pub async fn get(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<View>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    Ok(Json(
        sso_required::view(&state.pool, &state.config.session, org).await?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Put {
    required: bool,
}

pub async fn put(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
    JsonBody(req): JsonBody<Put>,
) -> Result<Json<View>, ApiError> {
    let org = parse_id(&org)?;
    let found = access::organization_admin(&state.pool, &current, org).await??;
    authorize(&current, found, org, req.required)?;
    let done = if req.required {
        sso_required::enable(&state.pool, org, current.user_id, current.id).await?
    } else {
        sso_required::disable(&state.pool, org, current.user_id).await?
    };
    done.map_err(rejection)?;
    Ok(Json(
        sso_required::view(&state.pool, &state.config.session, org).await?,
    ))
}
