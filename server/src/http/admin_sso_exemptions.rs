//! 管理API: 組織のSSO必須の例外（13-security.md「OIDC/SSO」の「SSO必須」、INV-ORG-14・16、2026-12-28）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/organizations/{org}/sso-exemptions | 期限内の例外の一覧（最後に決めた人のIDを含む）と、既定・最長の日数 | サーバー管理者・その組織の管理者（多要素認証） |
//! | PUT | /api/admin/organizations/{org}/sso-exemptions/{user} | 所属者を例外に指定する。指定済みなら期限を変える | 組織の入口でログインしパスキーで確かめた管理者と、サーバー管理者（再認証） |
//! | DELETE | /api/admin/organizations/{org}/sso-exemptions/{user} | 指定を取り消す | 同上 |
//!
//! 例外の人が管理者でも、その人のパスワードのセッションでは指定も延長もできない（自分の期限を自分で延ばし続けさせない）。
//! 組織の入口からでも、自分自身は指定できない。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AppState;
use super::admin_organizations::parse_id;
use super::admin_sso_required::require_entrance_admin;
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access;
use crate::auth::personal_tokens::ExpiryError;
use crate::auth::session::Current;
use crate::sso_exemptions::{self, DEFAULT_DAYS, Exemption, MAX_DAYS, Rejected};

/// `expiry_field` は、期限を受け取ったリクエストの項目の名前。
pub(super) fn rejection(rejected: Rejected, expiry_field: &str) -> ApiError {
    match rejected {
        Rejected::Oneself => ApiError::new(
            StatusCode::FORBIDDEN,
            "self_exemption_not_allowed",
            "Another administrator must exempt you from the single sign-on requirement.",
        ),
        Rejected::NotMember => ApiError::not_found(),
        Rejected::SessionEnded => ApiError::unauthenticated(),
        Rejected::Expiry(ExpiryError::Invalid) => {
            ApiError::bad_request(format!("`{expiry_field}` must be an RFC 3339 time."))
        }
        Rejected::Expiry(ExpiryError::OutOfRange) => ApiError::bad_request(format!(
            "`{expiry_field}` must be in the future and within {MAX_DAYS} days."
        )),
    }
}

/// 指定・取り消しをしてよい人かを確かめ、組織と対象の利用者のIDを返す。
async fn authorize(
    state: &AppState,
    current: &Current,
    (org, user): (String, String),
) -> Result<(Uuid, Uuid), ApiError> {
    let (org, user) = (parse_id(&org)?, parse_id(&user)?);
    let found = access::organization_admin(&state.pool, current, org).await??;
    require_entrance_admin(current, org, found.server_admin)?;
    Ok((org, user))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    exemptions: Vec<Exemption>,
    default_days: i32,
    max_days: i32,
}

pub async fn list(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<View>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    Ok(Json(View {
        exemptions: sso_exemptions::list(&state.pool, org).await?,
        default_days: DEFAULT_DAYS,
        max_days: MAX_DAYS,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Put {
    /// RFC 3339 の時刻。省略できない（INV-ORG-16）。
    expires_at: String,
}

pub async fn put(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(target): Path<(String, String)>,
    JsonBody(req): JsonBody<Put>,
) -> Result<StatusCode, ApiError> {
    let (org, user) = authorize(&state, &current, target).await?;
    sso_exemptions::set(&state.pool, org, user, &req.expires_at, &current)
        .await?
        .map_err(|r| rejection(r, "expiresAt"))?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(target): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (org, user) = authorize(&state, &current, target).await?;
    if sso_exemptions::remove(&state.pool, org, user, current.user_id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found())
    }
}
