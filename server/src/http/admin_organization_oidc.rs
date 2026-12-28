//! 管理API: 組織のOIDCの接続先と、JITのドメインの割り当て（13-security.md「OIDC/SSO」の「組織の入口」、2026-12-15）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/organizations/{org}/oidc | 今の接続先（秘密の値は返さない）、割り当てられたドメイン、IdPに登録する戻り先 | サーバー管理者・その組織の管理者（多要素認証） |
//! | PUT | /api/admin/organizations/{org}/oidc | 接続先を保存する（初めてのときと、発行者かクライアントIDを変えるときは、秘密の値が必要） | 同上（再認証） |
//! | DELETE | /api/admin/organizations/{org}/oidc | 接続先を消す | 同上（再認証） |
//! | POST | /api/admin/organizations/{org}/jit-domains | 組織にドメインを割り当てる | サーバー管理者（再認証） |
//! | DELETE | /api/admin/organizations/{org}/jit-domains/{domain} | 組織からドメインを外す | 同上 |
//!
//! - その組織の管理者でなければ、存在しない組織と同じ404にする。
//! - 発行者は、ワークスペースの管理者が決める宛先と同じ外部への送信の検査を通す（内部の宛先は、
//!   `egress.workspace_internal_destination_exceptions` にあるときだけ）。保存の時点では、IdPに接続しない。
//! - 秘密の値は、応答・ログ・監査ログ・エラーのどこにも出さない。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AppState;
use super::admin_organizations::{parse_id, require_reauth};
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access;
use crate::auth::oidc::organization_redirect_uri;
use crate::egress::EgressError;
use crate::organization_oidc::{
    self, Change, MAX_CLIENT_ID_CHARS, MAX_CLIENT_SECRET_CHARS, MAX_DOMAINS_PER_ORGANIZATION,
    MAX_ISSUER_CHARS, Rejected, View,
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(flatten)]
    view: View,
    /// IdP に登録する、この組織だけの戻り先。
    redirect_uri: String,
}

async fn organization_view(state: &AppState, org: Uuid) -> Result<Json<Settings>, ApiError> {
    let view = organization_oidc::view(&state.pool, org)
        .await?
        .ok_or_else(ApiError::not_found)?;
    Ok(Json(Settings {
        view,
        redirect_uri: organization_redirect_uri(&state.config.public_url, org),
    }))
}

fn rejection(rejected: Rejected) -> ApiError {
    let (status, code, message) = match rejected {
        Rejected::NotFound | Rejected::DomainNotAssigned => return ApiError::not_found(),
        Rejected::SecretRequired => (
            StatusCode::BAD_REQUEST,
            "client_secret_required",
            "`clientSecret` is required when setting up the connection or changing `issuer` or `clientId`.".to_owned(),
        ),
        Rejected::DomainTaken => (
            StatusCode::CONFLICT,
            "domain_taken",
            "This domain is already assigned to another organization.".to_owned(),
        ),
        Rejected::DomainUsedByInstance => (
            StatusCode::CONFLICT,
            "domain_used_by_instance",
            "This domain is in the instance's `auth.oidc.jit_domains` and cannot be assigned to an organization."
                .to_owned(),
        ),
        Rejected::SsoRequired => (
            StatusCode::CONFLICT,
            "sso_required",
            "This organization requires single sign-on, so only `clientSecret` can be replaced. Turn the requirement off first."
                .to_owned(),
        ),
        Rejected::TooManyDomains => (
            StatusCode::CONFLICT,
            "too_many_domains",
            format!("An organization can have at most {MAX_DOMAINS_PER_ORGANIZATION} domains."),
        ),
    };
    ApiError::new(status, code, message)
}

/// 文字列の項目の検査（前後の空白を除き、1文字以上 `max` 文字以下で、制御文字を含まない）。
fn text_field(field: &str, raw: &str, max: usize) -> Result<String, ApiError> {
    exact_text_field(field, raw.trim(), max)
}

/// [`text_field`] と同じ検査を、前後の空白を除かずに行う（秘密の値は、黙って書き換えない）。
fn exact_text_field(field: &str, value: &str, max: usize) -> Result<String, ApiError> {
    if value.trim().is_empty() || value.chars().count() > max || value.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request(format!(
            "`{field}` must be 1 to {max} characters without control characters."
        )));
    }
    Ok(value.to_owned())
}

fn destination_refused(e: EgressError) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "destination_not_allowed",
        format!(
            "This identity provider cannot be reached ({}). Use an https:// issuer that resolves to a public address, \
             or ask the server administrator to allow this internal destination.",
            e.code()
        ),
    )
}

/// 発行者の検査。`/.well-known/openid-configuration` を足して使うので、問い合わせとフラグメントは受け付けない。
/// 末尾の `/` は除く（インスタンスの接続先の `Oidc::issuer` と同じ扱い）。
async fn checked_issuer(state: &AppState, raw: &str) -> Result<String, ApiError> {
    let issuer = text_field("issuer", raw, MAX_ISSUER_CHARS)?
        .trim_end_matches('/')
        .to_owned();
    let parsed = url::Url::parse(&issuer)
        .map_err(|_| ApiError::bad_request("`issuer` must be an http(s) URL."))?;
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ApiError::bad_request(
            "`issuer` must not have a query or a fragment.",
        ));
    }
    let egress = state
        .egress
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("outbound HTTP is not available"))?;
    // 保存の時点でも検査する（IdPと通信するたびにも検査し直す）
    egress
        .for_workspace_destinations()
        .check(&issuer)
        .await
        .map_err(destination_refused)?;
    Ok(issuer)
}

pub async fn get(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<Settings>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    organization_view(&state, org).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Put {
    issuer: String,
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
}

pub async fn put(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
    JsonBody(req): JsonBody<Put>,
) -> Result<Json<Settings>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    require_reauth(&current)?;
    let client_secret = match &req.client_secret {
        Some(secret) => Some(exact_text_field(
            "clientSecret",
            secret,
            MAX_CLIENT_SECRET_CHARS,
        )?),
        None => None,
    };
    let change = Change {
        issuer: checked_issuer(&state, &req.issuer).await?,
        client_id: text_field("clientId", &req.client_id, MAX_CLIENT_ID_CHARS)?,
        client_secret,
    };
    organization_oidc::save(&state.pool, &state.keys, org, current.user_id, &change)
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
    organization_oidc::remove(&state.pool, org, current.user_id)
        .await?
        .map_err(rejection)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssignDomain {
    domain: String,
}

fn checked_domain(raw: &str) -> Result<String, ApiError> {
    organization_oidc::normalize_domain(raw).ok_or_else(|| {
        ApiError::bad_request(
            "`domain` must be a domain name such as `example.com` (no `@`, no wildcard; use Punycode for international names).",
        )
    })
}

pub async fn assign_domain(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
    JsonBody(req): JsonBody<AssignDomain>,
) -> Result<Json<Settings>, ApiError> {
    let org = parse_id(&org)?;
    access::server_admin(&current)?;
    require_reauth(&current)?;
    let domain = checked_domain(&req.domain)?;
    organization_oidc::assign_domain(&state.pool, &state.config, org, current.user_id, &domain)
        .await?
        .map_err(rejection)?;
    organization_view(&state, org).await
}

pub async fn unassign_domain(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, domain)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let org = parse_id(&org)?;
    access::server_admin(&current)?;
    require_reauth(&current)?;
    let domain = checked_domain(&domain).map_err(|_| ApiError::not_found())?;
    organization_oidc::unassign_domain(&state.pool, org, current.user_id, &domain)
        .await?
        .map_err(rejection)?;
    Ok(StatusCode::NO_CONTENT)
}
