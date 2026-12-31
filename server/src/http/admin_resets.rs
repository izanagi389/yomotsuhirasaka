//! 管理API: パスワードと多要素認証のリセット（Q100, Q104, Q117）。
//!
//! | メソッド | パス | 誰が |
//! |---|---|---|
//! | POST | /api/admin/password-resets | 誰でも（本人がメールでリセットを要求する。SMTPがあるときだけ送る） |
//! | POST | /api/admin/password-resets/complete | トークンを持つ人（新しいパスワードを決める） |
//! | POST | /api/admin/mfa-resets/complete | トークンを持つ人（多要素認証を解除する） |
//! | POST | /api/admin/workspaces/{ws}/members/{user}/password-reset | 管理者・サーバー管理者（多要素認証・再認証） |
//! | POST | /api/admin/workspaces/{ws}/members/{user}/mfa-reset | 同上 |
//! | POST | /api/admin/users/{user}/password-reset | サーバー管理者（多要素認証・再認証） |
//! | POST | /api/admin/users/{user}/mfa-reset | 同上 |
//!
//! - 本人の要求への応答は、メールアドレスが登録されているかどうかで変えない（INV-AUTH-16）。
//! - ワークスペースの管理者が発行できるのは、自分が管理者であるワークスペースにしか所属していない利用者だけ（INV-AUTH-14）。
//!   自分が管理していない組織の管理者には発行できない（11-permissions-and-audit.md）。
//! - サーバー管理者のリセットは、どの経路でも発行も完了もできない（INV-AUTH-10）。サーバー上のCLIで行う。
//! - 管理者は新しいパスワードを直接は決められない。本人向けのリンクを発行するだけ。
//!   SMTPがあればメールで送り、なければ発行した人に一度だけ渡す（Q117, Q193）。
//! - 完了したら、その利用者のセッションをすべて失効させる。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AppState;
use super::account_mail::{self, Sender};
use super::error::ApiError;
use super::extract::{AuthSession, ClientIp, JsonBody, check_origin};
use crate::access;
use crate::audit::{self, action};
use crate::auth::{mfa, password, session, users};
use crate::locale::Locale;
use crate::mail::{self, notify::Event};
use crate::resets::{self, Kind};

fn parse_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::not_found())
}

fn invalid_token() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_token",
        "The reset link is invalid or has expired.",
    )
}

fn locale_of(state: &AppState, stored: Option<&str>) -> Locale {
    stored
        .and_then(|l| l.parse().ok())
        .unwrap_or(state.config.default_locale)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestReset {
    email: String,
}

#[derive(Serialize)]
pub struct Accepted {
    status: &'static str,
}

/// 本人の要求の応答にかける時間（登録があるときの処理より十分に長く）。
const RESET_REQUEST_MIN_TIME: std::time::Duration = std::time::Duration::from_millis(300);

/// 本人がメールでパスワードのリセットを要求する。応答は、登録の有無・SMTPの有無によらず同じ。
pub async fn request_password_reset(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    JsonBody(req): JsonBody<RequestReset>,
) -> Result<(StatusCode, Json<Accepted>), ApiError> {
    // 登録の有無で応答の時間が変わらないよう、どの経路も同じ時間だけ待ってから返す
    let answer_at = tokio::time::Instant::now() + RESET_REQUEST_MIN_TIME;
    let result = handle_password_reset_request(&state, ip, &headers, req).await;
    tokio::time::sleep_until(answer_at).await;
    result
}

async fn handle_password_reset_request(
    state: &AppState,
    ip: std::net::IpAddr,
    headers: &HeaderMap,
    req: RequestReset,
) -> Result<(StatusCode, Json<Accepted>), ApiError> {
    check_origin(headers, &state.public_origin)?;
    state.limit_login_attempts(ip).await?;
    let accepted = (StatusCode::ACCEPTED, Json(Accepted { status: "accepted" }));
    if state.config.smtp.is_none() {
        return Ok(accepted);
    }
    let Some(email) = users::normalize_email(&req.email) else {
        return Ok(accepted);
    };
    let row: Option<(Uuid, bool, bool, Option<String>, bool)> = sqlx::query_as(
        "SELECT id, disabled, is_server_admin, locale, password_hash IS NULL
         FROM yomi.users WHERE email = $1",
    )
    .bind(&email)
    .fetch_optional(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    let Some((user_id, disabled, server_admin, locale, no_password)) = row else {
        return Ok(accepted);
    };
    // 無効にされた利用者と、サーバー管理者（ネットワーク越しには回復させない）と、
    // パスワードのない人（SSOだけでログインする。IdPから外された後に、メールだけでパスワードを作らせない）には送らない
    if disabled || server_admin || no_password {
        return Ok(accepted);
    }
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    if resets::recently_issued(&mut *tx, user_id, Kind::Password).await? {
        return Ok(accepted);
    }
    let issued = resets::issue_alongside(
        &mut tx,
        user_id,
        Kind::Password,
        None,
        state.config.session.one_time_token_lifetime_seconds,
    )
    .await?;
    let link = resets::link(&state.config.public_url, Kind::Password, &issued.token);
    let message = mail::reset(
        &email,
        &state.issuer,
        Kind::Password,
        &link,
        &issued.expires_at,
        locale_of(state, locale.as_deref()),
    );
    mail::enqueue(&mut *tx, &state.keys, state.config.smtp.as_ref(), &message).await?;
    audit::record(
        &mut *tx,
        None,
        None,
        action::PASSWORD_RESET_REQUESTED,
        &[user_id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(accepted)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompletePasswordReset {
    token: String,
    new_password: String,
}

/// リセットのリンクから、新しいパスワードを決める。パスワードの規則に合わないときは、トークンを使わずに断る。
pub async fn complete_password_reset(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    JsonBody(req): JsonBody<CompletePasswordReset>,
) -> Result<StatusCode, ApiError> {
    check_origin(&headers, &state.public_origin)?;
    state.limit_login_attempts(ip).await?;
    let Some(preview) = resets::find_valid(&state.pool, &req.token, Kind::Password, false).await?
    else {
        return Err(invalid_token());
    };
    let words = password::personal_words(&preview.email, &state.config.public_url);
    let refs: Vec<&str> = words.iter().map(String::as_str).collect();
    if let Err(weakness) = password::check_policy(&req.new_password, &refs) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "weak_password",
            weakness.message(),
        ));
    }
    super::admin_auth::reject_breached(&state, &req.new_password).await?;
    let hash = password::hash(req.new_password).await?;

    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let Some(valid) = resets::find_valid(&mut *tx, &req.token, Kind::Password, true).await? else {
        return Err(invalid_token());
    };
    resets::mark_used(&mut tx, valid.id).await?;
    users::set_password(&mut *tx, valid.user_id, &hash).await?;
    users::cut_off_after_recovery(&mut tx, valid.user_id).await?;
    let notice = mail::notify::mail(
        &valid.email,
        &state.issuer,
        Event::PasswordChanged,
        locale_of(&state, valid.locale.as_deref()),
    );
    mail::enqueue(&mut *tx, &state.keys, state.config.smtp.as_ref(), &notice).await?;
    audit::record(
        &mut *tx,
        None,
        Some(valid.user_id),
        action::PASSWORD_RESET_COMPLETED,
        &[valid.user_id, valid.id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompleteMfaReset {
    token: String,
}

/// 多要素認証のリセットのリンクから、多要素認証を解除する。本人はパスワード（なければSSO）でログインし、設定し直す。
pub async fn complete_mfa_reset(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    JsonBody(req): JsonBody<CompleteMfaReset>,
) -> Result<StatusCode, ApiError> {
    check_origin(&headers, &state.public_origin)?;
    state.limit_login_attempts(ip).await?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let Some(valid) = resets::find_valid(&mut *tx, &req.token, Kind::Mfa, true).await? else {
        return Err(invalid_token());
    };
    resets::mark_used(&mut tx, valid.id).await?;
    mfa::disable(&mut tx, valid.user_id).await?;
    users::cut_off_after_recovery(&mut tx, valid.user_id).await?;
    let notice = mail::notify::mail(
        &valid.email,
        &state.issuer,
        Event::MfaDisabled,
        locale_of(&state, valid.locale.as_deref()),
    );
    mail::enqueue(&mut *tx, &state.keys, state.config.smtp.as_ref(), &notice).await?;
    audit::record(
        &mut *tx,
        None,
        Some(valid.user_id),
        action::MFA_RESET_COMPLETED,
        &[valid.user_id, valid.id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedReset {
    expires_at: String,
    /// "email": メールで本人に送った / "link": 応答のリンクを発行した人が本人に渡す（SMTPの設定がないとき）。
    delivery: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reset_url: Option<String>,
}

/// 管理者がリセットを発行する立場。
#[derive(Clone, Copy)]
enum Scope {
    /// サーバー管理者として、インスタンスの操作で。
    Instance,
    /// ワークスペースの管理者（またはその組織の管理者）として。
    Workspace(Uuid),
    /// 組織の管理者として（INV-ORG-06）。
    Organization(Uuid),
}

impl Scope {
    /// 発行の記録を残す: ワークスペースの監査ログ、組織の監査ログ（対象の先頭は組織。Q10）、インスタンスの記録のどれか。
    async fn record<'e>(
        self,
        executor: impl sqlx::PgExecutor<'e>,
        actor: Uuid,
        what: &str,
        target: Uuid,
        notify: bool,
    ) -> anyhow::Result<()> {
        match self {
            Scope::Instance => {
                audit::record_notify(executor, None, Some(actor), what, &[target], notify).await
            }
            Scope::Workspace(ws) => {
                audit::record_notify(executor, Some(ws), Some(actor), what, &[target], notify).await
            }
            Scope::Organization(org) => {
                audit::record_in_organization(
                    executor,
                    org,
                    Some(actor),
                    what,
                    &[org, target],
                    notify,
                    None,
                )
                .await
            }
        }
    }

    /// ワークスペースの操作のときのワークスペース。
    fn workspace(self) -> Option<Uuid> {
        match self {
            Scope::Workspace(ws) => Some(ws),
            Scope::Instance | Scope::Organization(_) => None,
        }
    }

    /// 組織の操作のときの組織。
    fn organization(self) -> Option<Uuid> {
        match self {
            Scope::Organization(org) => Some(org),
            Scope::Instance | Scope::Workspace(_) => None,
        }
    }

    /// メールの数を、どこの管理者のものとして数えるか（サーバー管理者の操作は数えない）。
    fn sender(self) -> Option<Sender> {
        match self {
            Scope::Instance => None,
            Scope::Workspace(ws) => Some(Sender::Workspace(ws)),
            Scope::Organization(org) => Some(Sender::Organization(org)),
        }
    }

    /// 発行する人が、対象の利用者を扱える立場か確かめる（存在を知らせないときは404）。
    async fn authorize(
        self,
        state: &AppState,
        current: &session::Current,
        target: Uuid,
    ) -> Result<(), ApiError> {
        match self {
            Scope::Instance => access::server_admin(current)?,
            Scope::Workspace(ws) => {
                access::workspace_admin(&state.pool, current, ws).await??;
                // 対象がこのワークスペースに所属していなければ、存在しないものと同じ（INV-TEN-04）
                if access::role_in(&state.pool, ws, target).await?.is_none() {
                    return Err(ApiError::not_found());
                }
            }
            Scope::Organization(org) => {
                access::organization_admin(&state.pool, current, org).await??;
                // 対象がこの組織に所属していなければ、存在しないものと同じ（INV-ORG-01）
                if !crate::organizations::is_member(&state.pool, org, target).await? {
                    return Err(ApiError::not_found());
                }
            }
        }
        Ok(())
    }
}

/// 管理者のリセットを受け付けたことを、操作した場所の監査ログに残す。
///
/// 範囲の外なので発行しなかったときも、発行したときとまったく同じ記録（種類・対象・通知・件数）にする。
/// ワークスペースや組織のログを読む管理者に、相手のほかの所属や立場を推測させない（11-permissions-and-audit.md）。
async fn record_accepted(
    tx: &mut sqlx::PgConnection,
    scope: Scope,
    actor: Uuid,
    target: Uuid,
    kind: Kind,
) -> anyhow::Result<()> {
    let what = match kind {
        Kind::Password => action::PASSWORD_RESET_ISSUED,
        Kind::Mfa => action::MFA_RESET_ISSUED,
    };
    // 対象が所属するワークスペース（ワークスペースの操作ではそこだけ、組織の操作ではその組織の中だけ）と、
    // そこで管理者か
    let member_of: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT workspace_id, role = 'admin' FROM yomi.memberships
         WHERE user_id = $1 AND ($2::uuid IS NULL OR workspace_id = $2)
           AND ($3::uuid IS NULL OR organization_id = $3)",
    )
    .bind(target)
    .bind(scope.workspace())
    .bind(scope.organization())
    .fetch_all(&mut *tx)
    .await?;
    // 管理者への通知（計画の15番）: 管理者のパスワードのリセット（多要素認証のリセットはいつでも知らせる。audit::NOTIFY）
    let notify = |is_admin: bool| kind == Kind::Password && is_admin;
    if scope.workspace().is_some() {
        let is_admin = member_of.iter().any(|(_, is_admin)| *is_admin);
        return scope
            .record(&mut *tx, actor, what, target, notify(is_admin))
            .await;
    }
    scope.record(&mut *tx, actor, what, target, false).await?;
    // インスタンス・組織の操作のときも、対象が所属するワークスペースの監査ログに残す（Q122、INV-AUD-05）
    for (ws, is_admin) in member_of {
        audit::record_notify(
            &mut *tx,
            Some(ws),
            Some(actor),
            what,
            &[target],
            notify(is_admin),
        )
        .await?;
    }
    Ok(())
}

/// 範囲の外の人へのリセットを発行せず、本人に知らせる。管理者への応答と、操作した場所の監査ログは、
/// 発行したときと同じ形にする。発行しなかったことは、サーバー管理者だけが読むインスタンスの監査ログに残す。
async fn decline_outside_scope(
    state: &AppState,
    current: &session::Current,
    scope: Scope,
    target: Uuid,
    kind: Kind,
    email: &str,
    locale: Option<&str>,
) -> Result<(StatusCode, Json<IssuedReset>), ApiError> {
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let expires_at: String = sqlx::query_scalar(
        r#"SELECT to_char((now() + make_interval(secs => $1)) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')"#,
    )
    .bind(f64::from(state.config.session.one_time_token_lifetime_seconds))
    .fetch_one(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    let notice = mail::reset_declined(email, &state.issuer, locale_of(state, locale));
    mail::enqueue(&mut *tx, &state.keys, state.config.smtp.as_ref(), &notice).await?;
    record_accepted(&mut tx, scope, current.user_id, target, kind).await?;
    let place = scope.workspace().or(scope.organization());
    let targets: Vec<Uuid> = std::iter::once(target).chain(place).collect();
    audit::record(
        &mut *tx,
        None,
        Some(current.user_id),
        action::RESET_DECLINED_OUTSIDE_SCOPE,
        &targets,
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok((
        StatusCode::CREATED,
        Json(IssuedReset {
            expires_at,
            delivery: "email",
            reset_url: None,
        }),
    ))
}

fn server_admin_target() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "server_admin_target",
        "Server administrators can only be recovered with the server CLI.",
    )
}

/// 管理者によるリセットの発行。
async fn issue_reset(
    state: &AppState,
    current: &session::Current,
    scope: Scope,
    target: Uuid,
    kind: Kind,
) -> Result<(StatusCode, Json<IssuedReset>), ApiError> {
    scope.authorize(state, current, target).await?;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    let by_server_admin = access::acts_as_server_admin(current);
    // SMTPがなければ、リンクは発行した人に渡る。リンクを受け取った人は対象の人になりすませるので、
    // もともとすべての権限を持つサーバー管理者だけが発行できる
    if state.config.smtp.is_none() && !by_server_admin {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "smtp_required",
            "Email delivery (SMTP) is not configured, so only server administrators can issue reset links.",
        ));
    }
    let row: Option<(String, bool, Option<String>, bool)> = sqlx::query_as(
        "SELECT email, is_server_admin, locale, password_hash IS NULL FROM yomi.users WHERE id = $1",
    )
    .bind(target)
    .fetch_optional(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    let Some((email, target_is_server_admin, locale, no_password)) = row else {
        return Err(ApiError::not_found());
    };
    // SSOだけでログインする人にパスワードを作らせると、IdPから外された後も入れてしまう。
    // IdPで回復してもらう。どうしても要るときはサーバー管理者が発行する。
    // 範囲を判定する前に断る（範囲の外の人への応答と違うと、ほかへの所属を推測できる）
    if kind == Kind::Password && no_password && !by_server_admin {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "sso_only_user",
            "This person signs in only with SSO. Recover access through the identity provider, or ask a server administrator.",
        ));
    }
    // 範囲の外の人にも知らせのメールが届くので、範囲を判定する前に数える（上限に達したかどうかで、範囲の内外を推測させない）
    if let Some(sender) = scope.sender() {
        account_mail::count(state, current, sender).await?;
    }
    // ワークスペース・組織の管理者には範囲がある（INV-AUTH-14、INV-ORG-06）。範囲の外（ほかのワークスペースや
    // ほかの組織にも所属する人、サーバー管理者）には発行しない。ただし、応答は発行したときと同じにする（他のワークスペースへの所属や、
    // サーバー管理者であることを推測させない。第三者の確認の R27）。ここに来るのは SMTP があるときだけなので、
    // 発行したときの応答も、いつもメールでの送付になる
    if !matches!(scope, Scope::Instance)
        && !by_server_admin
        && (target_is_server_admin
            || !access::reset_within_scope(&state.pool, current, target).await?)
    {
        return decline_outside_scope(
            state,
            current,
            scope,
            target,
            kind,
            &email,
            locale.as_deref(),
        )
        .await;
    }
    if target_is_server_admin {
        return Err(server_admin_target());
    }
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let issued = resets::issue(
        &mut tx,
        target,
        kind,
        Some(current.user_id),
        state.config.session.one_time_token_lifetime_seconds,
    )
    .await?;
    let link = resets::link(&state.config.public_url, kind, &issued.token);
    let message = mail::reset(
        &email,
        &state.issuer,
        kind,
        &link,
        &issued.expires_at,
        locale_of(state, locale.as_deref()),
    );
    let mailed = mail::enqueue(&mut *tx, &state.keys, state.config.smtp.as_ref(), &message).await?;
    record_accepted(&mut tx, scope, current.user_id, target, kind).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok((
        StatusCode::CREATED,
        Json(IssuedReset {
            expires_at: issued.expires_at,
            delivery: if mailed { "email" } else { "link" },
            reset_url: (!mailed).then_some(link),
        }),
    ))
}

pub async fn issue_password_reset_in_workspace(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, user)): Path<(String, String)>,
) -> Result<(StatusCode, Json<IssuedReset>), ApiError> {
    let (ws, user) = (parse_id(&ws)?, parse_id(&user)?);
    issue_reset(&state, &current, Scope::Workspace(ws), user, Kind::Password).await
}

pub async fn issue_mfa_reset_in_workspace(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, user)): Path<(String, String)>,
) -> Result<(StatusCode, Json<IssuedReset>), ApiError> {
    let (ws, user) = (parse_id(&ws)?, parse_id(&user)?);
    issue_reset(&state, &current, Scope::Workspace(ws), user, Kind::Mfa).await
}

pub async fn issue_password_reset(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(user): Path<String>,
) -> Result<(StatusCode, Json<IssuedReset>), ApiError> {
    issue_reset(
        &state,
        &current,
        Scope::Instance,
        parse_id(&user)?,
        Kind::Password,
    )
    .await
}

pub async fn issue_mfa_reset(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(user): Path<String>,
) -> Result<(StatusCode, Json<IssuedReset>), ApiError> {
    issue_reset(
        &state,
        &current,
        Scope::Instance,
        parse_id(&user)?,
        Kind::Mfa,
    )
    .await
}

pub async fn issue_password_reset_in_organization(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, user)): Path<(String, String)>,
) -> Result<(StatusCode, Json<IssuedReset>), ApiError> {
    let (org, user) = (parse_id(&org)?, parse_id(&user)?);
    issue_reset(
        &state,
        &current,
        Scope::Organization(org),
        user,
        Kind::Password,
    )
    .await
}

pub async fn issue_mfa_reset_in_organization(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, user)): Path<(String, String)>,
) -> Result<(StatusCode, Json<IssuedReset>), ApiError> {
    let (org, user) = (parse_id(&org)?, parse_id(&user)?);
    issue_reset(&state, &current, Scope::Organization(org), user, Kind::Mfa).await
}
