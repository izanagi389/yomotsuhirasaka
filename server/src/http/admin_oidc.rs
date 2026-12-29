//! 管理API: 外部のOIDC/SSOでのログイン・招待の承諾・ひも付け・再認証（13-security.md「OIDC/SSO」、Q103, Q108, Q126, Q131）。
//!
//! | メソッド | パス | 内容 |
//! |---|---|---|
//! | GET | /api/admin/session/oidc | SSOが使えるか、ボタンに出す名前（`?org=<短い名前>` なら、組織の入口が使えるか） |
//! | POST | /api/admin/session/oidc/start | ログイン（`invitationToken` があれば招待の承諾）を始める。`organizationSlug` があれば組織の入口 |
//! | POST | /api/admin/me/identities/oidc/start | ログイン中の本人が、IdPのアカウントをひも付ける（再認証が必要）。`organizationSlug` があれば組織の入口。`invitationToken` もあれば、その組織の招待の承諾も同時に済ませる |
//! | POST | /api/admin/session/reauth/oidc | IdPでの再ログインによる再認証を始める（SSOのセッションで、管理者でない人だけ）。ログインした入口の IdP を使う |
//! | GET | /api/admin/session/oidc/callback | インスタンスの IdP からの戻り先 |
//! | GET | /api/admin/session/oidc/organizations/{org}/callback | 組織の IdP からの戻り先 |
//! | POST | /api/admin/session/oidc/complete | SSOでログインした画面が、CSRFトークンを一度だけ受け取る |
//!
//! - 始めるときに、`state`・`nonce`・PKCE の値をサーバーに保存し、ブラウザには短命のCookie（SameSite=Lax）だけを渡す。
//!   戻ってきたら、Cookie と `state` の両方が一致した記録だけを使い、使ったら消す。
//! - メールアドレスが同じというだけで、既存のアカウントにひも付けない。ひも付けは、招待の承諾か、ログイン中の本人の操作だけ。
//! - アカウントの作成（JIT・招待）とひも付けは、`email_verified` が真のときだけ（INV-AUTH-19）。
//! - 組織の入口（その組織のIdP。2026-12-15）では、その組織の招待だけを承諾でき、アカウントを作るのは、サーバー管理者が
//!   その組織に割り当てたドメインのときだけ（INV-ORG-08・13）。ログインとひも付けができるのは、今その組織に所属する人だけ。
//!   セッションはその組織だけに届く（INV-ORG-12）。ひも付けは入口ごとに別のもの。戻り先も入口ごとに分け、始めた入口と
//!   違う戻り先に来たものは受け付けない（`auth::oidc::organization_redirect_uri`）。
//! - SSO必須の組織への招待は、例外に指定した招待を除き、インスタンスの入口では承諾できない（INV-ORG-18）。
//!   既にアカウントがある人は、元のアカウントでログインしてから、ひも付けと承諾を同時に行う（[`start_link`]）。
//! - 戻り先では、結果を管理画面の `/admin/sso/complete` へのリダイレクトで伝える（失敗は `error` に種類だけ）。

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AppState;
use super::admin_auth::{Me, Via, establish, set_login_cookies};
use super::admin_invitations::invalid_token;
use super::error::ApiError;
use super::extract::{
    AuthSession, AuthSessionForMfaSetup, ClientIp, JsonBody, SESSION_COOKIE, check_origin, cookie,
    refuse_organization_session, require_cookie_session,
};
use crate::audit::{self, action};
use crate::auth::oidc::{Oidc, OidcError, Verified};
use crate::auth::session::{self, Current};
use crate::auth::token;
use crate::egress::Egress;
use crate::invitations;
use crate::invitations::Held;
use crate::organization_oidc::{self, InUse};
use crate::organizations;
use crate::sso_required;

/// ログインの途中で使う短命のCookie。IdPからのリダイレクト（別のサイトからの移動）で送られるよう、SameSite=Lax にする。
const FLOW_COOKIE: &str = "__Host-yomi_oidc";
/// 始めてから戻るまでの期限（秒）。
const FLOW_SECONDS: u32 = 10 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Login,
    Invite,
    Link,
    Reauth,
}

impl Purpose {
    fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Invite => "invite",
            Self::Link => "link",
            Self::Reauth => "reauth",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "login" => Self::Login,
            "invite" => Self::Invite,
            "link" => Self::Link,
            "reauth" => Self::Reauth,
            _ => return None,
        })
    }
}

fn oidc_not_configured() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "oidc_not_configured",
        "Single sign-on is not configured on this server.",
    )
}

fn oidc_unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "oidc_unavailable",
        "Single sign-on is not available because outbound HTTP is not configured correctly.",
    )
}

fn idp_unreachable() -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "idp_unreachable",
        "The identity provider could not be reached or is not configured correctly.",
    )
}

/// ログインの入口（インスタンスの IdP か、組織の IdP）。
struct Entrance {
    oidc: Arc<Oidc>,
    /// 組織の入口なら、使っている接続先。
    organization: Option<InUse>,
}

impl Entrance {
    fn organization_id(&self) -> Option<Uuid> {
        self.organization.as_ref().map(|o| o.organization)
    }

    fn via(&self) -> Via<'_> {
        self.organization
            .as_ref()
            .map_or(Via::InstanceOidc, Via::OrganizationOidc)
    }

    /// IdP と通信する仕組み。組織の管理者が決めた宛先には、ワークスペースの宛先と同じ制限を掛ける。
    fn egress(&self, state: &AppState) -> Option<Egress> {
        let egress = state.egress.as_ref()?;
        Some(if self.organization.is_some() {
            egress.for_workspace_destinations()
        } else {
            egress.clone()
        })
    }

    /// このメールアドレスのアカウントを、新しく作ってよいか（JIT。組織の入口では、招待の承諾でも確かめる）。
    async fn jit_allows(&self, state: &AppState, email: &str) -> anyhow::Result<bool> {
        match self.organization_id() {
            None => Ok(self.oidc.jit_allows(email)),
            Some(org) => {
                organization_oidc::jit_allows(&state.pool, &state.config, org, email).await
            }
        }
    }
}

fn instance_entrance(state: &AppState) -> Option<Entrance> {
    Some(Entrance {
        oidc: state.oidc.clone()?,
        organization: None,
    })
}

async fn organization_entrance(
    state: &AppState,
    organization: Uuid,
) -> anyhow::Result<Option<Entrance>> {
    let found = organization_oidc::entrance(&state.pool, &state.keys, organization).await?;
    Ok(found.map(|e| Entrance {
        oidc: Arc::new(Oidc::for_organization(
            e.config,
            &state.config.public_url,
            organization,
        )),
        organization: Some(e.in_use),
    }))
}

fn flow_cookie(value: &str) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{FLOW_COOKIE}={value}; Path=/; Max-Age={FLOW_SECONDS}; Secure; HttpOnly; SameSite=Lax"
    ))
    .expect("token is URL-safe base64")
}

fn clear_flow_cookie() -> HeaderValue {
    HeaderValue::from_static("__Host-yomi_oidc=; Path=/; Max-Age=0; Secure; HttpOnly; SameSite=Lax")
}

/// PKCE の検証用の値を暗号化するときの、追加の認証データ。
fn pkce_aad(id: Uuid) -> Vec<u8> {
    format!("yomi:oidc:{id}").into_bytes()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
}

#[derive(Deserialize)]
pub struct InfoQuery {
    /// 組織の短い名前。
    #[serde(default)]
    org: Option<String>,
}

/// SSOが使えるか（ログインの画面がボタンを出すかを決める）。
/// 組織がないときと、組織の接続先が設定されていないときは、同じ応答にする。
pub async fn info(
    State(state): State<AppState>,
    Query(query): Query<InfoQuery>,
) -> Result<Json<Info>, ApiError> {
    if let Some(slug) = &query.org {
        let connected = organization_oidc::connected_organization(&state.pool, slug).await?;
        return Ok(Json(Info {
            enabled: connected.is_some(),
            display_name: None,
        }));
    }
    Ok(Json(match state.oidc.as_deref() {
        Some(o) => Info {
            enabled: true,
            display_name: Some(o.display_name().to_owned()),
        },
        None => Info {
            enabled: false,
            display_name: None,
        },
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StartedResponse {
    /// ブラウザを移動させる、IdPの認可のURL。
    authorization_url: String,
}

/// 認可を始め、途中の状態を保存して、IdPへのURLと短命のCookieを返す。
async fn begin(
    state: &AppState,
    entrance: &Entrance,
    purpose: Purpose,
    owner: Option<(Uuid, Uuid)>,
    invitation_id: Option<Uuid>,
) -> Result<Response, ApiError> {
    let egress = entrance.egress(state).ok_or_else(oidc_unavailable)?;
    let started = entrance
        .oidc
        .begin(&egress, purpose == Purpose::Reauth)
        .await
        .map_err(|e| {
            tracing::warn!("OIDC: could not start sign-in: {e}");
            idp_unreachable()
        })?;
    let id = Uuid::new_v4();
    let browser = token::generate();
    let sealed = state
        .keys
        .encrypt(started.pkce_verifier.as_bytes(), &pkce_aad(id))?;
    // 期限を過ぎた途中の状態は、ここで消す
    sqlx::query("DELETE FROM yomi.oidc_logins WHERE expires_at < now()")
        .execute(&state.pool)
        .await
        .map_err(anyhow::Error::from)?;
    sqlx::query(
        "INSERT INTO yomi.oidc_logins
             (id, browser_hash, state_hash, nonce, pkce_verifier, purpose, user_id, session_id, invitation_id, expires_at,
              entrance_organization_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now() + make_interval(secs => $10), $11)",
    )
    .bind(id)
    .bind(token::digest(&browser))
    .bind(token::digest(&started.state))
    .bind(&started.nonce)
    .bind(sealed)
    .bind(purpose.as_str())
    .bind(owner.map(|(user, _)| user))
    .bind(owner.map(|(_, session)| session))
    .bind(invitation_id)
    .bind(f64::from(FLOW_SECONDS))
    .bind(entrance.organization_id())
    .execute(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    let mut res = Json(StartedResponse {
        authorization_url: started.authorization_url,
    })
    .into_response();
    res.headers_mut()
        .append(header::SET_COOKIE, flow_cookie(&browser));
    Ok(res)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartLogin {
    /// 招待のリンクのトークン。あれば、SSOで招待を承諾する（新しい利用者として）。
    #[serde(default)]
    invitation_token: Option<String>,
    /// 組織の短い名前。あれば、その組織の入口（組織の IdP）でログインする。
    #[serde(default)]
    organization_slug: Option<String>,
}

/// SSOでのログイン（または招待の承諾）を始める。
pub async fn start_login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    JsonBody(req): JsonBody<StartLogin>,
) -> Result<Response, ApiError> {
    check_origin(&headers, &state.public_origin)?;
    state.limit_login_attempts(ip).await?;
    // 組織がないときと、組織の接続先が設定されていないときは、同じ応答にする
    let entrance = match &req.organization_slug {
        None => instance_entrance(&state),
        Some(slug) => match organization_oidc::connected_organization(&state.pool, slug).await? {
            Some(organization) => organization_entrance(&state, organization).await?,
            None => None,
        },
    }
    .ok_or_else(oidc_not_configured)?;
    let (purpose, invitation_id) = match req.invitation_token {
        Some(t) => {
            // 組織の入口では、その組織の招待だけを承諾できる（ほかの組織の招待は、ないものとして扱う）
            let invitation = invitations::find_valid(&state.pool, &t).await?.filter(|i| {
                entrance
                    .organization_id()
                    .is_none_or(|org| org == i.target.organization_id)
            });
            let Some(invitation) = invitation else {
                return Err(invalid_token());
            };
            if entrance.organization.is_none()
                && !invitation.sso_exempt
                && sso_required::is_required(&state.pool, invitation.target.organization_id).await?
            {
                return Err(ApiError::organization_sso_required());
            }
            (Purpose::Invite, Some(invitation.id))
        }
        None => (Purpose::Login, None),
    };
    begin(&state, &entrance, purpose, None, invitation_id).await
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartLink {
    /// 組織の短い名前。あれば、その組織の入口（組織の IdP）のアカウントをひも付ける。
    #[serde(default)]
    organization_slug: Option<String>,
    /// その組織への、本人宛の招待のトークン。あれば、ひも付けと同時に承諾する。
    #[serde(default)]
    invitation_token: Option<String>,
}

/// ひも付けと同時に承諾する招待。その組織への本人宛の招待でなければ、使えないトークンと同じ応答にする。
async fn invitation_to_link(
    state: &AppState,
    presented: &str,
    slug: Option<&str>,
    current: &Current,
) -> Result<invitations::Pending, ApiError> {
    let organization = match slug {
        Some(slug) => organization_oidc::connected_organization(&state.pool, slug).await?,
        None => None,
    };
    invitations::find_valid(&state.pool, presented)
        .await?
        .filter(|i| Some(i.target.organization_id) == organization && i.email == current.email)
        .ok_or_else(invalid_token)
}

/// ログイン中の本人が、IdPのアカウントをひも付ける操作を始める。再認証が必要。
/// 組織の入口では、今その組織に所属する人と、その組織に招待された本人だけ。どちらでもなければ、組織がないときと同じ応答にする。
pub async fn start_link(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    body: Option<JsonBody<StartLink>>,
) -> Result<Response, ApiError> {
    require_cookie_session(&current)?;
    refuse_organization_session(&current)?;
    let req = body.map(|JsonBody(req)| req).unwrap_or_default();
    let invitation = match &req.invitation_token {
        Some(t) => {
            Some(invitation_to_link(&state, t, req.organization_slug.as_deref(), &current).await?)
        }
        None => None,
    };
    let entrance = match (&req.organization_slug, &invitation) {
        (_, Some(i)) => organization_entrance(&state, i.target.organization_id).await?,
        (None, None) => instance_entrance(&state),
        (Some(slug), None) => match organization_oidc::connected_organization(&state.pool, slug)
            .await?
        {
            Some(org) if organizations::is_member(&state.pool, org, current.user_id).await? => {
                organization_entrance(&state, org).await?
            }
            _ => None,
        },
    }
    .ok_or_else(oidc_not_configured)?;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    begin(
        &state,
        &entrance,
        Purpose::Link,
        Some((current.user_id, current.id)),
        invitation.map(|i| i.id),
    )
    .await
}

/// ひも付けの変更を本人に知らせる（乗っ取りの間に作られたものに気づけるように）。
async fn notify_identity(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: Uuid,
    event: crate::mail::notify::Event,
) -> Result<(), anyhow::Error> {
    let (email, locale): (String, Option<String>) =
        sqlx::query_as("SELECT email, locale FROM yomi.users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&mut **tx)
            .await?;
    let locale = locale
        .as_deref()
        .and_then(|l| l.parse().ok())
        .unwrap_or(state.config.default_locale);
    let notice = crate::mail::notify::mail(&email, &state.issuer, event, locale);
    crate::mail::enqueue(&mut **tx, &state.keys, state.config.smtp.as_ref(), &notice).await?;
    Ok(())
}

/// 外部のアカウントのひも付けを解除する。再認証が必要。ログインの手段がなくなる場合は断る。
/// 組織の入口のひも付けは、手段に数えない（その組織にしか届かず、組織の管理者が接続先を消すことも、本人を外すこともできる）。
pub async fn unlink(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    require_cookie_session(&current)?;
    refuse_organization_session(&current)?;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    let id = Uuid::parse_str(&id).map_err(|_| ApiError::not_found())?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let (has_password, others): (bool, i64) = sqlx::query_as(
        "SELECT u.password_hash IS NOT NULL,
                (SELECT count(*) FROM yomi.external_identities x
                 WHERE x.user_id = u.id AND x.id <> $2 AND x.entrance_organization_id IS NULL)
         FROM yomi.users u WHERE u.id = $1",
    )
    .bind(current.user_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    if !has_password && others == 0 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "last_sign_in_method",
            "Set a password before removing your only way to sign in.",
        ));
    }
    let done = sqlx::query("DELETE FROM yomi.external_identities WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(current.user_id)
        .execute(&mut *tx)
        .await
        .map_err(anyhow::Error::from)?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found());
    }
    audit::record(
        &mut *tx,
        None,
        Some(current.user_id),
        action::IDENTITY_UNLINKED,
        &[current.user_id, id],
    )
    .await?;
    notify_identity(
        &state,
        &mut tx,
        current.user_id,
        crate::mail::notify::Event::IdentityUnlinked,
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// IdPでの再ログインによる再認証を始める。SSOでログインした、管理者でない人だけ（管理者はパスキー。Q131）。
/// ログインした入口の IdP を使う（組織の入口のセッションなら、その組織の IdP）。
pub async fn start_reauth(
    State(state): State<AppState>,
    AuthSessionForMfaSetup(current): AuthSessionForMfaSetup,
) -> Result<Response, ApiError> {
    require_cookie_session(&current)?;
    let entrance = match current.entrance_organization_id {
        None => instance_entrance(&state),
        Some(org) => organization_entrance(&state, org).await?,
    }
    .ok_or_else(oidc_not_configured)?;
    if !current.idp_reauth_allowed() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "reauth_method_not_allowed",
            "Confirm your identity with a passkey or your usual second factor instead.",
        ));
    }
    begin(
        &state,
        &entrance,
        Purpose::Reauth,
        Some((current.user_id, current.id)),
        None,
    )
    .await
}

/// 途中の状態（使ったら消したもの）。
struct Flow {
    id: Uuid,
    nonce: String,
    pkce_verifier: Vec<u8>,
    purpose: Purpose,
    user_id: Option<Uuid>,
    session_id: Option<Uuid>,
    invitation_id: Option<Uuid>,
    created_at: i64,
}

/// 戻り先での失敗。管理画面には種類（`code`）だけを伝える。
#[derive(Debug)]
enum Fail {
    Code(&'static str),
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Self {
        Self::Internal(e)
    }
}

impl From<sqlx::Error> for Fail {
    fn from(e: sqlx::Error) -> Self {
        Self::Internal(e.into())
    }
}

impl From<ApiError> for Fail {
    fn from(_: ApiError) -> Self {
        Self::Code("internal")
    }
}

/// `state` と短命のCookieの両方が一致する、期限内の途中の状態を取り出して消す（一度だけ使える）。
/// `entrance` は、戻り先の入口。始めた入口と違えば、ないものとして扱う。
async fn take_flow(
    state: &AppState,
    entrance: Option<Uuid>,
    state_param: &str,
    browser: &str,
) -> Result<Option<Flow>, Fail> {
    type Row = (
        Uuid,
        String,
        Vec<u8>,
        String,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        i64,
    );
    let row: Option<Row> = sqlx::query_as(
        "DELETE FROM yomi.oidc_logins
         WHERE state_hash = $1 AND browser_hash = $2 AND expires_at > now()
           AND entrance_organization_id IS NOT DISTINCT FROM $3
         RETURNING id, nonce, pkce_verifier, purpose, user_id, session_id, invitation_id,
                   floor(extract(epoch FROM created_at))::bigint",
    )
    .bind(token::digest(state_param))
    .bind(token::digest(browser))
    .bind(entrance)
    .fetch_optional(&state.pool)
    .await?;
    Ok(row.and_then(
        |(id, nonce, pkce_verifier, purpose, user_id, session_id, invitation_id, created_at)| {
            Some(Flow {
                id,
                nonce,
                pkce_verifier,
                purpose: Purpose::parse(&purpose)?,
                user_id,
                session_id,
                invitation_id,
                created_at,
            })
        },
    ))
}

/// 戻り先の処理の結果。ログインと招待の承諾では、新しいセッションを発行する。
enum Done {
    SignedIn(Box<super::admin_auth::Established>),
    Linked,
    Reauthenticated,
}

/// 管理画面の、SSOの結果を受け取るページのURL。
fn complete_page(state: &AppState, purpose: Option<Purpose>, error: Option<&str>) -> String {
    let mut url = format!(
        "{}/admin/sso/complete",
        state.config.public_url.trim_end_matches('/')
    );
    let mut sep = '?';
    if let Some(p) = purpose {
        url.push(sep);
        url.push_str("purpose=");
        url.push_str(p.as_str());
        sep = '&';
    }
    if let Some(code) = error {
        // code は下の固定の値だけ（利用者やIdPの入力ではない）
        url.push(sep);
        url.push_str("error=");
        url.push_str(code);
    }
    url
}

fn redirect(location: &str) -> Response {
    let mut res = StatusCode::SEE_OTHER.into_response();
    if let Ok(v) = HeaderValue::from_str(location) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    res
}

/// インスタンスの IdP からの戻り先。結果は管理画面へのリダイレクトで伝える。
// axum の Query が作る HashMap をそのまま受け取る。ハッシュの種類を選ぶ必要はない
#[allow(clippy::implicit_hasher)]
pub async fn callback(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    respond_to_callback(&state, None, ip, &headers, &params).await
}

/// 組織の IdP からの戻り先。
#[allow(clippy::implicit_hasher)] // [`callback`] と同じ
pub async fn organization_callback(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Path(org): Path<Uuid>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    respond_to_callback(&state, Some(org), ip, &headers, &params).await
}

async fn respond_to_callback(
    state: &AppState,
    organization: Option<Uuid>,
    ip: std::net::IpAddr,
    headers: &HeaderMap,
    params: &HashMap<String, String>,
) -> Response {
    let mut purpose = None;
    let outcome = handle_callback(state, organization, ip, headers, params, &mut purpose).await;
    let mut res = match outcome {
        Ok(done) => {
            let mut res = redirect(&complete_page(state, purpose, None));
            if let Done::SignedIn(established) = &done {
                set_login_cookies(state, &mut res, established);
            }
            res
        }
        Err(Fail::Code(code)) => redirect(&complete_page(state, purpose, Some(code))),
        Err(Fail::Internal(e)) => {
            tracing::error!("OIDC callback failed: {e:#}");
            redirect(&complete_page(state, purpose, Some("internal")))
        }
    };
    res.headers_mut()
        .append(header::SET_COOKIE, clear_flow_cookie());
    res
}

fn finish_error(e: OidcError) -> Fail {
    tracing::warn!("OIDC: sign-in rejected: {e}");
    match e {
        OidcError::InvalidIdToken => Fail::Code("invalid_id_token"),
        OidcError::Unreachable(_) | OidcError::BadDiscovery | OidcError::TokenRejected => {
            Fail::Code("idp_error")
        }
    }
}

async fn handle_callback(
    state: &AppState,
    organization: Option<Uuid>,
    ip: std::net::IpAddr,
    headers: &HeaderMap,
    params: &HashMap<String, String>,
    purpose_out: &mut Option<Purpose>,
) -> Result<Done, Fail> {
    let entrance = match organization {
        None => instance_entrance(state),
        Some(org) => organization_entrance(state, org).await?,
    }
    .ok_or(Fail::Code("oidc_not_configured"))?;
    let egress = entrance.egress(state).ok_or(Fail::Code("idp_error"))?;
    let browser = cookie(headers, FLOW_COOKIE).ok_or(Fail::Code("invalid_state"))?;
    let state_param = params.get("state").ok_or(Fail::Code("invalid_state"))?;
    let flow = take_flow(state, organization, state_param, &browser)
        .await?
        .ok_or(Fail::Code("invalid_state"))?;
    *purpose_out = Some(flow.purpose);
    // IdPが断った・利用者が取りやめた
    if params.contains_key("error") {
        return Err(Fail::Code("cancelled"));
    }
    let code = params.get("code").ok_or(Fail::Code("invalid_request"))?;
    let verifier = state
        .keys
        .decrypt(&flow.pkce_verifier, &pkce_aad(flow.id))
        .ok()
        .and_then(|v| String::from_utf8(v).ok())
        .ok_or(Fail::Code("invalid_state"))?;
    let since = (flow.purpose == Purpose::Reauth).then_some(flow.created_at);
    let verified = entrance
        .oidc
        .finish(&egress, code, verifier, &flow.nonce, since)
        .await
        .map_err(finish_error)?;

    let done = match flow.purpose {
        Purpose::Login => login(state, &entrance, ip, headers, &verified).await?,
        Purpose::Invite => {
            let invitation_id = flow.invitation_id.ok_or(Fail::Code("invitation_invalid"))?;
            accept_invitation(state, &entrance, ip, headers, &verified, invitation_id).await?
        }
        Purpose::Link => {
            let (user_id, session_id) = owner(state, &flow).await?;
            link(
                state,
                &entrance,
                &verified,
                user_id,
                session_id,
                flow.invitation_id,
            )
            .await?
        }
        Purpose::Reauth => {
            let (user_id, session_id) = owner(state, &flow).await?;
            reauthenticate(state, &entrance, &verified, user_id, session_id).await?
        }
    };
    // パスワードのログインと同じく、ログインの前に持っていたセッションは失効させる（Q107）。
    // 新しいセッションのクッキーはまだ送っていないので、提示されたクッキーは古いセッションのもの
    if matches!(done, Done::SignedIn(_))
        && let Some(old) = cookie(headers, SESSION_COOKIE)
    {
        session::revoke_presented(&state.pool, &old).await?;
    }
    Ok(done)
}

/// ひも付け・再認証を始めた本人と、そのセッション（まだ有効であること）。
async fn owner(state: &AppState, flow: &Flow) -> Result<(Uuid, Uuid), Fail> {
    let (Some(user_id), Some(session_id)) = (flow.user_id, flow.session_id) else {
        return Err(Fail::Code("invalid_state"));
    };
    if !session::is_active(&state.pool, session_id, user_id).await? {
        return Err(Fail::Code("session_expired"));
    }
    Ok((user_id, session_id))
}

/// その入口で (iss, sub) にひも付いた利用者と、無効にされているか。
/// ほかの入口のひも付けは、発行者と `sub` が同じでも使わない（組織の管理者が偽れる IdP のアカウントで、範囲の制限のない
/// セッションを作らせない。INV-ORG-12）。
async fn find_identity(
    executor: impl sqlx::PgExecutor<'_>,
    organization: Option<Uuid>,
    v: &Verified,
) -> Result<Option<(Uuid, bool)>, Fail> {
    Ok(sqlx::query_as(
        "SELECT u.id, u.disabled FROM yomi.external_identities x JOIN yomi.users u ON u.id = x.user_id
         WHERE x.issuer = $1 AND x.subject = $2 AND x.entrance_organization_id IS NOT DISTINCT FROM $3",
    )
    .bind(&v.issuer)
    .bind(&v.subject)
    .bind(organization)
    .fetch_optional(executor)
    .await?)
}

/// 確認済みのメールアドレス（`email_verified` が真のときだけ）。
fn verified_email(v: &Verified) -> Option<&str> {
    v.email.as_deref().filter(|_| v.email_verified)
}

async fn insert_identity<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    user_id: Uuid,
    organization: Option<Uuid>,
    v: &Verified,
) -> Result<Option<Uuid>, Fail> {
    let id = Uuid::new_v4();
    let done = sqlx::query(
        "INSERT INTO yomi.external_identities (id, user_id, issuer, subject, last_login_at, entrance_organization_id)
         VALUES ($1, $2, $3, $4, NULL, $5)
         ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(user_id)
    .bind(&v.issuer)
    .bind(&v.subject)
    .bind(organization)
    .execute(executor)
    .await?;
    Ok((done.rows_affected() == 1).then_some(id))
}

async fn touch_identity(
    state: &AppState,
    organization: Option<Uuid>,
    v: &Verified,
    suggested_name: Option<&str>,
) -> Result<(), Fail> {
    sqlx::query(
        "UPDATE yomi.external_identities SET last_login_at = now()
         WHERE issuer = $1 AND subject = $2 AND entrance_organization_id IS NOT DISTINCT FROM $3",
    )
    .bind(&v.issuer)
    .bind(&v.subject)
    .bind(organization)
    .execute(&state.pool)
    .await?;
    // 表示名をまだ決めていなければ、IdPの名前を入力欄の初期値として覚える（表示名にはしない）
    if let Some(name) = suggested_name {
        sqlx::query(
            "UPDATE yomi.users SET display_name_suggestion = $3
             WHERE display_name IS NULL
               AND id = (SELECT user_id FROM yomi.external_identities
                         WHERE issuer = $1 AND subject = $2 AND entrance_organization_id IS NOT DISTINCT FROM $4)",
        )
        .bind(&v.issuer)
        .bind(&v.subject)
        .bind(name)
        .bind(organization)
        .execute(&state.pool)
        .await?;
    }
    Ok(())
}

/// セッションを発行し、ひも付けに最後のログインを記録する。`suggested_name` は、表示名の候補として覚える名前。
async fn sign_in(
    state: &AppState,
    entrance: &Entrance,
    ip: std::net::IpAddr,
    headers: &HeaderMap,
    v: &Verified,
    user_id: Uuid,
    suggested_name: Option<&str>,
) -> Result<Done, Fail> {
    let established = establish(state, user_id, ip, headers, entrance.via())
        .await
        .map_err(|e| {
            // IdPとやり取りする間に、組織の接続先が変わったか、組織から外された
            if e.status == StatusCode::UNAUTHORIZED {
                Fail::Code("not_registered")
            } else {
                e.into()
            }
        })?;
    touch_identity(state, entrance.organization_id(), v, suggested_name).await?;
    Ok(Done::SignedIn(Box::new(established)))
}

/// ログイン。ひも付いた利用者がいればログインさせる。
/// いなければ、`email_verified` が真でドメインがJITの対象のときだけ、新しい利用者を作る。
/// 同じメールアドレスの利用者がいても、ひも付けない。
/// 組織の入口では、今その組織に所属する人だけをログインさせる（外された人は、JITでも所属を戻さない）。
async fn login(
    state: &AppState,
    entrance: &Entrance,
    ip: std::net::IpAddr,
    headers: &HeaderMap,
    v: &Verified,
) -> Result<Done, Fail> {
    let organization = entrance.organization_id();
    if let Some((user_id, disabled)) = find_identity(&state.pool, organization, v).await? {
        let member = match organization {
            Some(org) => organizations::is_member(&state.pool, org, user_id).await?,
            None => true,
        };
        if disabled || !member {
            return Err(Fail::Code("not_registered"));
        }
        // 組織の入口では、既にいる人の名前の候補を書き換えない（候補は入口によらず共通なので、組織の IdP に決めさせない）
        let name = v.name.as_deref().filter(|_| organization.is_none());
        return sign_in(state, entrance, ip, headers, v, user_id, name).await;
    }
    // ひも付けがない: JITの条件を満たさなければ、どの場合も同じ応答にする（アカウントの有無を推測させない）
    let Some(email) = verified_email(v) else {
        return Err(Fail::Code("not_registered"));
    };
    if !entrance.jit_allows(state, email).await? {
        return Err(Fail::Code("not_registered"));
    }
    let mut tx = state.pool.begin().await?;
    ensure_still_connected(&mut tx, entrance).await?;
    let user_id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO yomi.users (id, email) VALUES ($1, $2) ON CONFLICT (email) DO NOTHING",
    )
    .bind(user_id)
    .bind(email)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(Fail::Code("not_registered"));
    }
    let Some(identity_id) = insert_identity(&mut *tx, user_id, organization, v).await? else {
        return Err(Fail::Code("already_linked"));
    };
    let targets = [user_id, identity_id];
    if let Some(org) = organization {
        // 組織のIdPのJITで作った利用者は、その組織にだけ所属させる（INV-ORG-08）
        organizations::add_member(&mut *tx, org, user_id).await?;
        audit::record_in_organization(
            &mut *tx,
            org,
            Some(user_id),
            action::USER_PROVISIONED,
            &targets,
            false,
            None,
        )
        .await?;
    } else {
        // インスタンスのIdPのJITで作った利用者は、既定の組織にだけ所属させる（Q13）
        let default = organizations::default_id(&mut *tx).await?;
        organizations::add_member(&mut *tx, default, user_id).await?;
        audit::record(
            &mut *tx,
            None,
            Some(user_id),
            action::USER_PROVISIONED,
            &targets,
        )
        .await?;
    }
    tx.commit().await?;
    sign_in(state, entrance, ip, headers, v, user_id, v.name.as_deref()).await
}

/// 組織の入口なら、IdP とやり取りする間に、接続先が変わったり消えたりしていないことを確かめる。
async fn ensure_still_connected(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    entrance: &Entrance,
) -> Result<(), Fail> {
    if let Some(in_use) = &entrance.organization
        && !organization_oidc::still_connected(tx, in_use).await?
    {
        return Err(Fail::Code("oidc_not_configured"));
    }
    Ok(())
}

/// 招待の承諾（新しい利用者として）。招待の宛先と、確認済みのメールアドレスが同じであること。
/// 組織の入口では、割り当てられたドメインのメールアドレスであることも求める（INV-ORG-13。組織の管理者は、自分の IdP で
/// 確認済みのメールアドレスを自由に名乗らせられる）。既にアカウントがあるかを調べる前に確かめ、ほかのドメインの
/// アカウントの有無を知らせない。
async fn accept_invitation(
    state: &AppState,
    entrance: &Entrance,
    ip: std::net::IpAddr,
    headers: &HeaderMap,
    v: &Verified,
    invitation_id: Uuid,
) -> Result<Done, Fail> {
    let Some(email) = verified_email(v) else {
        return Err(Fail::Code("email_not_verified"));
    };
    let organization = entrance.organization_id();
    if organization.is_some() && !entrance.jit_allows(state, email).await? {
        return Err(Fail::Code("domain_not_assigned"));
    }
    if find_identity(&state.pool, organization, v).await?.is_some() {
        return Err(Fail::Code("already_linked"));
    }
    let mut tx = state.pool.begin().await?;
    ensure_still_connected(&mut tx, entrance).await?;
    let Some(Held {
        invitation,
        needs_entrance,
    }) = invitations::hold(&mut tx, invitation_id).await?
    else {
        return Err(Fail::Code("invitation_invalid"));
    };
    // 組織の入口では、始めるときに、その組織の招待であることを確かめてある
    if needs_entrance && organization.is_none() {
        return Err(Fail::Code("organization_sso_required"));
    }
    if invitation.email != email {
        return Err(Fail::Code("email_mismatch"));
    }
    let user_id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO yomi.users (id, email) VALUES ($1, $2) ON CONFLICT (email) DO NOTHING",
    )
    .bind(user_id)
    .bind(email)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() != 1 {
        // 既にアカウントがある人は、ログインしてから承諾し、本人の操作でひも付ける
        return Err(Fail::Code("account_exists"));
    }
    let Some(identity_id) = insert_identity(&mut *tx, user_id, organization, v).await? else {
        return Err(Fail::Code("already_linked"));
    };
    invitations::accept(&mut tx, &invitation, user_id).await?;
    audit::record(
        &mut *tx,
        None,
        Some(user_id),
        action::IDENTITY_LINKED,
        &[user_id, identity_id],
    )
    .await?;
    tx.commit().await?;
    sign_in(state, entrance, ip, headers, v, user_id, v.name.as_deref()).await
}

/// ひも付けと同時に、その組織への本人宛の招待を承諾する。始めてからIdPとやり取りする間に変わっていないかを確かめ直す。
async fn accept_while_linking(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    organization: Uuid,
    invitation_id: Uuid,
    user_id: Uuid,
) -> Result<(), Fail> {
    let email: String = sqlx::query_scalar("SELECT email FROM yomi.users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&mut **tx)
        .await?;
    let invitation = invitations::hold(&mut *tx, invitation_id)
        .await?
        .map(|held| held.invitation)
        .filter(|i| i.target.organization_id == organization && i.email == email)
        .ok_or(Fail::Code("invitation_invalid"))?;
    invitations::accept(tx, &invitation, user_id).await?;
    Ok(())
}

/// ログイン中の本人の操作によるひも付け。`email_verified` が真で、そのIdPのアカウントが誰にもひも付いていないこと。
/// 1人の利用者は、入口ごとに、同じ発行者のアカウントを1つだけひも付ける。
/// 組織の入口では、今その組織に所属する人（IdP とやり取りする間に外されていれば断る）と、同時に招待を承諾する人だけ。
/// 招待の承諾では、前に所属したときのひも付けが本人に残っていれば、それを使う。
async fn link(
    state: &AppState,
    entrance: &Entrance,
    v: &Verified,
    user_id: Uuid,
    session_id: Uuid,
    invitation_id: Option<Uuid>,
) -> Result<Done, Fail> {
    if verified_email(v).is_none() {
        return Err(Fail::Code("email_not_verified"));
    }
    let organization = entrance.organization_id();
    let mut tx = state.pool.begin().await?;
    ensure_still_connected(&mut tx, entrance).await?;
    if let Some(org) = organization {
        if let Some(invitation) = invitation_id {
            accept_while_linking(&mut tx, org, invitation, user_id).await?;
        } else if !organizations::is_member(&mut *tx, org, user_id).await? {
            return Err(Fail::Code("oidc_not_configured"));
        }
    }
    let inserted = insert_identity(&mut *tx, user_id, organization, v).await?;
    let already_own = inserted.is_none()
        && invitation_id.is_some()
        && matches!(find_identity(&mut *tx, organization, v).await?, Some((id, _)) if id == user_id);
    if inserted.is_none() && !already_own {
        return Err(Fail::Code("already_linked"));
    }
    // ひも付けはセッションの失効の後も残るので、失効したセッションからは作らせない
    if !session::lock_active(&mut *tx, session_id).await? {
        return Err(Fail::Code("session_expired"));
    }
    if let Some(identity_id) = inserted {
        audit::record(
            &mut *tx,
            None,
            Some(user_id),
            action::IDENTITY_LINKED,
            &[user_id, identity_id],
        )
        .await?;
        notify_identity(
            state,
            &mut tx,
            user_id,
            crate::mail::notify::Event::IdentityLinked,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Done::Linked)
}

/// IdPでの再ログインによる再認証。ログインした入口で、ひも付いた本人であること。
async fn reauthenticate(
    state: &AppState,
    entrance: &Entrance,
    v: &Verified,
    user_id: Uuid,
    session_id: Uuid,
) -> Result<Done, Fail> {
    let organization = entrance.organization_id();
    match find_identity(&state.pool, organization, v).await? {
        Some((id, false)) if id == user_id => {}
        _ => return Err(Fail::Code("identity_mismatch")),
    }
    // 組織の IdP には、表示名の候補を決めさせない（[`login`] と同じ）
    let name = v.name.as_deref().filter(|_| organization.is_none());
    touch_identity(state, organization, v, name).await?;
    session::mark_reauthenticated(&state.pool, session_id, session::Method::Oidc).await?;
    Ok(Done::Reauthenticated)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Completed {
    csrf_token: String,
    user: Me,
}

/// SSOでログインした画面が、CSRFトークンを一度だけ受け取る。
/// まだCSRFトークンを持っていないので、CSRFトークンは確かめない（セッションのCookieは SameSite=Strict、`Origin` も確かめる）。
pub async fn complete(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<impl Serialize>, ApiError> {
    check_origin(&headers, &state.public_origin)?;
    if headers.contains_key(header::AUTHORIZATION) {
        return Err(ApiError::unauthenticated());
    }
    let presented = cookie(&headers, SESSION_COOKIE).ok_or_else(ApiError::unauthenticated)?;
    let current = session::resolve(&state.pool, &presented, &state.config.session)
        .await?
        .ok_or_else(ApiError::unauthenticated)?;
    let Some(csrf_token) = session::take_csrf_handoff(&state.pool, current.id).await? else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "csrf_already_issued",
            "The CSRF token for this session was already issued. Sign in again if you lost it.",
        ));
    };
    Ok(Json(Completed {
        csrf_token,
        user: Me::load(&state, &current).await?,
    }))
}
