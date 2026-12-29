//! 管理API: 招待（Q104, Q121, Q193）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | POST | /api/admin/workspaces/{ws}/invitations | 招待する | 管理者・サーバー管理者（多要素認証・再認証。SMTPがなければサーバー管理者だけ） |
//! | GET | /api/admin/workspaces/{ws}/invitations | 承諾待ちの招待の一覧 | 管理者・サーバー管理者（多要素認証） |
//! | DELETE | /api/admin/workspaces/{ws}/invitations/{id} | 招待を取り消す | 同上 |
//! | POST | /api/admin/invitations/accept | 新しい利用者として承諾する（パスワードを決める） | トークンを持つ人 |
//! | POST | /api/admin/me/invitations/accept | ログイン中の既存の利用者として承諾する | 招待の宛先の本人 |
//!
//! - 招待への応答は、相手が既存の利用者かどうかで変えない。
//! - SMTPを設定していれば、リンクはメールで送り、応答には含めない。設定していなければ、応答にリンクを一度だけ含める（Q193）。
//!   その場合に招待できるのはサーバー管理者だけ（Q194）。
//! - SSO必須の組織への招待は、例外に指定した招待を除き、ここでは承諾できない（INV-ORG-18。組織の入口で承諾する。`admin_oidc`）。
//! - 使えないトークン（存在しない・期限切れ・使用済み・取り消し済み・宛先が違う）は、すべて同じ応答にする。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::AppState;
use super::account_mail::{self, Sender};
use super::error::ApiError;
use super::extract::{AuthSession, ClientIp, JsonBody, check_origin, require_cookie_session};
use crate::access::{self, Role};
use crate::audit::{self, action};
use crate::auth::session::{self, Current};
use crate::auth::{password, users};
use crate::invitations::Held;
use crate::{invitations, mail, organization_oidc, organizations, sso_required};

fn parse_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::not_found())
}

pub(super) fn invalid_token() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_token",
        "The invitation link is invalid or has expired.",
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InviteRequest {
    email: String,
    role: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
/// 招待の応答。相手が既存の利用者かどうかで変わらないよう、送られた値（メールアドレス）も返さない（INV-TEN-04）。
pub struct InviteResponse {
    id: Uuid,
    role: String,
    expires_at: String,
    /// "email": メールで送った / "link": 応答のリンクを管理者が本人に渡す（SMTPの設定がないとき）。
    delivery: &'static str,
    /// SMTPの設定がないときだけ、ここで一度だけ渡す。
    #[serde(skip_serializing_if = "Option::is_none")]
    invite_url: Option<String>,
}

fn already_member() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "already_member",
        "This person is already a member of the workspace.",
    )
}

pub async fn invite(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
    JsonBody(req): JsonBody<InviteRequest>,
) -> Result<(StatusCode, Json<InviteResponse>), ApiError> {
    let ws = parse_id(&ws)?;
    access::workspace_admin(&state.pool, &current, ws).await??;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    // SMTPがないとリンクは招待した人の手に渡る。ワークスペースの管理者が自分で承諾を試すと、
    // 他のワークスペースの利用者の存在が分かってしまうので、サーバー管理者だけに許す（Q194、INV-TEN-04）
    if state.config.smtp.is_none() && !access::acts_as_server_admin(&current) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "smtp_required",
            "Invitations by workspace administrators require email (SMTP) to be configured. Ask a server administrator.",
        ));
    }
    let email = users::normalize_email(&req.email)
        .ok_or_else(|| ApiError::bad_request("`email` is not a valid email address."))?;
    let role: Role = req
        .role
        .parse()
        .map_err(|()| ApiError::bad_request("`role` must be admin, editor, author or viewer."))?;

    // 既に所属していれば知らせる（所属者は管理者が一覧で見られるので、新しい情報は漏れない）
    let member: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.memberships m JOIN yomi.users u ON u.id = m.user_id
                        WHERE m.workspace_id = $1 AND u.email = $2)",
    )
    .bind(ws)
    .bind(&email)
    .fetch_one(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    if member {
        return Err(already_member());
    }
    let (workspace_name, organization_id): (String, Uuid) =
        sqlx::query_as("SELECT name, organization_id FROM yomi.workspaces WHERE id = $1")
            .bind(ws)
            .fetch_one(&state.pool)
            .await
            .map_err(anyhow::Error::from)?;
    let target = invitations::Target {
        organization_id,
        workspace: Some((ws, role)),
    };
    let sent = send_invitation(
        &state,
        &current,
        target,
        &email,
        None,
        mail::InvitationPlace::Workspace(&workspace_name),
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(InviteResponse {
            id: sent.id,
            role: role.as_str().to_owned(),
            expires_at: sent.expires_at,
            delivery: sent.delivery,
            invite_url: sent.invite_url,
        }),
    ))
}

/// 作って送った招待。
pub struct Sent {
    pub id: Uuid,
    pub expires_at: String,
    pub delivery: &'static str,
    pub invite_url: Option<String>,
}

/// ワークスペースの管理者のロールを持つか。持っていれば、トランザクションが終わるまで変えさせない。
async fn holds_admin_role(
    tx: &mut sqlx::PgConnection,
    workspace: Uuid,
    user: Uuid,
) -> anyhow::Result<bool> {
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT user_id FROM yomi.memberships
         WHERE workspace_id = $1 AND user_id = $2 AND role = 'admin' FOR SHARE",
    )
    .bind(workspace)
    .bind(user)
    .fetch_optional(tx)
    .await?;
    Ok(found.is_some())
}

/// 招待を作るトランザクションの中で、招待する人が今も招待先の管理者（かサーバー管理者）であることを確かめる。
/// ワークスペースへの招待なら、そのワークスペースの管理者か、組織の管理者。
/// 管理者から外す・所属から外す操作は、ここと同じ行かロックを取ってから、その人が出した招待を失効させるので、招待が残らない。
async fn ensure_still_admin(
    tx: &mut sqlx::PgConnection,
    current: &Current,
    target: invitations::Target,
) -> Result<(), ApiError> {
    // 所属の行、組織の管理者のロックの順に取る（組織から外す操作と同じ順）
    if let Some((ws, _)) = target.workspace
        && holds_admin_role(&mut *tx, ws, current.user_id).await?
    {
        return Ok(());
    }
    let organization = target.organization_id;
    organizations::lock_admins(&mut *tx, organization).await?;
    if access::acts_as_server_admin(current)
        || organizations::is_admin(tx, organization, current.user_id).await?
    {
        Ok(())
    } else {
        Err(ApiError::not_found())
    }
}

/// 招待を作り、監査ログに残し、メールを積む（SMTPがなければリンクを返す）。`place` はメールに書く招待先。
/// `sso_exempt_until` は、承諾した人をSSO必須の例外にする期限（組織への招待だけ。指定してよい人かと期限は、呼び出す側で確かめておく）。
pub async fn send_invitation(
    state: &AppState,
    current: &Current,
    target: invitations::Target,
    email: &str,
    sso_exempt_until: Option<&str>,
    place: mail::InvitationPlace<'_>,
) -> Result<Sent, ApiError> {
    let sender = match target.workspace {
        Some((ws, _)) => Sender::Workspace(ws),
        None => Sender::Organization(target.organization_id),
    };
    account_mail::count(state, current, sender).await?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    ensure_still_admin(&mut tx, current, target).await?;
    let created = invitations::create(
        &mut tx,
        target,
        email,
        sso_exempt_until,
        current.user_id,
        state.config.session.one_time_token_lifetime_seconds,
    )
    .await?;
    match target.workspace {
        Some((ws, _)) => {
            audit::record(
                &mut *tx,
                Some(ws),
                Some(current.user_id),
                action::MEMBER_INVITED,
                &[created.id],
            )
            .await?;
        }
        None => {
            audit::record_in_organization(
                &mut *tx,
                target.organization_id,
                Some(current.user_id),
                action::ORGANIZATION_MEMBER_INVITED,
                &[target.organization_id, created.id],
                // 例外の指定は、承諾を待たずに組織の管理者に知らせる
                sso_exempt_until.is_some(),
                sso_exempt_until
                    .map(|until| json!({ "ssoExemptUntil": until }))
                    .as_ref(),
            )
            .await?;
        }
    }
    let entrance = organization_oidc::connected_slug(&mut *tx, target.organization_id).await?;
    let link = invitations::link(
        &state.config.public_url,
        &created.token,
        entrance.as_deref(),
    );
    // 宛先が既存の利用者で言語を設定していればその言語、なければインスタンスの既定の言語（Q198）。
    // メールの言語は招待した人には見えないので、相手が既存の利用者かどうかは漏れない
    let recipient_locale: Option<String> =
        sqlx::query_scalar("SELECT locale FROM yomi.users WHERE email = $1")
            .bind(email)
            .fetch_optional(&mut *tx)
            .await
            .map_err(anyhow::Error::from)?
            .flatten();
    let locale = recipient_locale
        .and_then(|l| l.parse().ok())
        .unwrap_or(state.config.default_locale);
    let message = mail::invitation(
        email,
        &state.issuer,
        place,
        &link,
        &created.expires_at,
        locale,
    );
    let mailed = mail::enqueue(&mut *tx, &state.keys, state.config.smtp.as_ref(), &message).await?;
    // 操作の途中で、招待する人のセッションが失効していたら（止められたときや、乗っ取りから復旧したときなど）、招待を残さない
    if !session::lock_active(&mut *tx, current.id).await? {
        return Err(ApiError::unauthenticated());
    }
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Sent {
        id: created.id,
        expires_at: created.expires_at,
        delivery: if mailed { "email" } else { "link" },
        invite_url: (!mailed).then_some(link),
    })
}

pub async fn list(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<Vec<invitations::Summary>>, ApiError> {
    let ws = parse_id(&ws)?;
    access::workspace_admin(&state.pool, &current, ws).await??;
    Ok(Json(invitations::list_pending(&state.pool, ws).await?))
}

pub async fn revoke(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (ws, id) = (parse_id(&ws)?, parse_id(&id)?);
    access::workspace_admin(&state.pool, &current, ws).await??;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    if !invitations::revoke(&mut *tx, ws, id).await? {
        return Err(ApiError::not_found());
    }
    audit::record(
        &mut *tx,
        Some(ws),
        Some(current.user_id),
        action::INVITATION_REVOKED,
        &[id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcceptAsNew {
    token: String,
    new_password: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Accepted {
    user_id: Uuid,
    organization_id: Uuid,
    /// ワークスペースへの招待なら、そのワークスペースと自分のロール。組織への招待なら null。
    workspace_id: Option<Uuid>,
    role: Option<String>,
}

fn account_exists() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "account_exists",
        "An account with this email already exists. Sign in and accept the invitation.",
    )
}

/// 新しい利用者として承諾する。パスワードの規則に合わないときは、トークンを使わずに断る（直してやり直せる）。
pub async fn accept_as_new(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    JsonBody(req): JsonBody<AcceptAsNew>,
) -> Result<(StatusCode, Json<Accepted>), ApiError> {
    check_origin(&headers, &state.public_origin)?;
    state.limit_login_attempts(ip).await?;
    // パスワードのハッシュ（重い計算）の前に、トークンを確かめる
    let Some(preview) = invitations::find_valid(&state.pool, &req.token).await? else {
        return Err(invalid_token());
    };
    if !preview.sso_exempt
        && sso_required::is_required(&state.pool, preview.target.organization_id).await?
    {
        return Err(ApiError::organization_sso_required());
    }
    if users::find_for_login(&state.pool, &preview.email)
        .await?
        .is_some()
    {
        return Err(account_exists());
    }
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
    // 同時の承諾に備えて、ロックしてから確かめ直す
    let Some(Held {
        invitation,
        needs_entrance,
    }) = invitations::hold(&mut tx, preview.id).await?
    else {
        return Err(invalid_token());
    };
    if needs_entrance {
        return Err(ApiError::organization_sso_required());
    }
    let user_id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO yomi.users (id, email, password_hash, password_changed_at)
         VALUES ($1, $2, $3, now())
         ON CONFLICT (email) DO NOTHING",
    )
    .bind(user_id)
    .bind(&invitation.email)
    .bind(&hash)
    .execute(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    if inserted.rows_affected() != 1 {
        return Err(account_exists());
    }
    invitations::accept(&mut tx, &invitation, user_id).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    let target = invitation.target;
    Ok((
        StatusCode::CREATED,
        Json(Accepted {
            user_id,
            organization_id: target.organization_id,
            workspace_id: target.workspace.map(|(ws, _)| ws),
            role: target.workspace.map(|(_, role)| role.as_str().to_owned()),
        }),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcceptAsMember {
    token: String,
}

/// ログイン中の既存の利用者として承諾する。招待の宛先が本人でなければ、使えないトークンと同じ応答にする。
pub async fn accept_as_member(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    JsonBody(req): JsonBody<AcceptAsMember>,
) -> Result<Json<Accepted>, ApiError> {
    require_cookie_session(&current)?;
    let Some(found) = invitations::find_valid(&state.pool, &req.token).await? else {
        return Err(invalid_token());
    };
    if found.email != current.email {
        return Err(invalid_token());
    }
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let Some(Held {
        invitation,
        needs_entrance,
    }) = invitations::hold(&mut tx, found.id).await?
    else {
        return Err(invalid_token());
    };
    // SSO必須の組織の招待は、その組織の入口で承諾する（INV-ORG-18）。入口のセッション、パスキーで確かめた例外の人、
    // サーバー管理者は、組織に届くので承諾できる。必須かどうかをロックした後に読み直す
    if needs_entrance
        && sso_required::closed_to(
            &mut *tx,
            current.credential(),
            current.entrance_organization_id,
            current.is_server_admin,
        )
        .await?
        .contains(&invitation.target.organization_id)
    {
        return Err(ApiError::organization_sso_required());
    }
    // 組織の入口のセッションでは、ほかの組織の招待を承諾できない（INV-ORG-12）。SSO必須かどうかは上で確かめたので、
    // 例外の招待を断らないよう、入口だけを見る（`Current::reaches_organization` は、SSO必須の組織も届かないとする）
    if current
        .entrance_organization_id
        .is_some_and(|entrance| entrance != invitation.target.organization_id)
    {
        return Err(ApiError::organization_session_restricted());
    }
    invitations::accept(&mut tx, &invitation, current.user_id).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    let target = invitation.target;
    let role = match target.workspace {
        Some((ws, invited_role)) => Some(
            access::own_role_in(&state.pool, ws, &current)
                .await?
                .unwrap_or(invited_role)
                .as_str()
                .to_owned(),
        ),
        None => None,
    };
    Ok(Json(Accepted {
        user_id: current.user_id,
        organization_id: target.organization_id,
        workspace_id: target.workspace.map(|(ws, _)| ws),
        role,
    }))
}
