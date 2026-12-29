//! 管理API: 組織（11-permissions-and-audit.md「組織」、M5 手順6）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/organizations | 組織の一覧（サーバー管理者はすべて、組織の管理者は自分が管理する組織） | ログイン中の人 |
//! | POST | /api/admin/organizations | 組織の作成 | サーバー管理者（多要素認証・再認証） |
//! | GET | /api/admin/organizations/{org} | 組織の情報 | サーバー管理者・その組織の管理者（多要素認証） |
//! | PATCH | /api/admin/organizations/{org} | 名前・slug・上限・LLMの上書きの許可の変更（上限は `admin_organization_caps`、組織の LLM の設定は `admin_organization_llm`） | サーバー管理者（多要素認証・再認証） |
//! | DELETE | /api/admin/organizations/{org} | 組織の削除（組織のワークスペースもすべて消す） | サーバー管理者（多要素認証・再認証・名前の入力） |
//! | GET | /api/admin/organizations/{org}/workspaces | 組織のワークスペースの一覧 | サーバー管理者・その組織の管理者（多要素認証） |
//! | GET | /api/admin/organizations/{org}/members | 組織の所属者の一覧 | 同上 |
//! | GET, POST | /api/admin/organizations/{org}/invitations | 組織への招待の一覧・招待 | 同上（招待は再認証。SMTPがなければサーバー管理者だけ） |
//! | DELETE | /api/admin/organizations/{org}/invitations/{id} | 組織への招待の取り消し | 同上 |
//! | PUT, DELETE | /api/admin/organizations/{org}/admins/{user} | 組織の管理者の付与・取り上げ | 同上（再認証） |
//! | GET | /api/admin/me/organizations | 自分が所属する組織（管理者かどうかと、組織のIdPが使えるかを含む） | ログイン中の人 |
//! | GET | /api/admin/users/{user}/organizations | 利用者が所属している組織のID | サーバー管理者（多要素認証） |
//!
//! - その組織の管理者でなければ、存在しない組織と同じ404にする（ほかの組織の存在を知らせない。INV-ORG-01、Q2）。
//! - 組織の作成と削除は、サーバー管理者だけ（INV-ORG-02）。既定の組織は消せない。
//! - 組織の操作は監査ログに残す。対象のIDの先頭は組織のID（組織の監査ログに結び付けるため）。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AppState;
use super::admin_organization_caps::{Caps, CapsChange};
use super::admin_sso_exemptions::rejection;
use super::admin_sso_required::require_entrance_admin;
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody, require_cookie_session};
use crate::access;
use crate::audit::{self, action};
use crate::auth::session::Current;
use crate::auth::users;
use crate::{invitations, organization_llm, organizations, sso_exemptions};

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;

pub(super) fn parse_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::not_found())
}

pub(super) fn require_reauth(current: &Current) -> Result<(), ApiError> {
    if current.reauth_fresh {
        Ok(())
    } else {
        Err(ApiError::reauth_required())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationInfo {
    id: Uuid,
    slug: String,
    name: String,
    is_default: bool,
    caps: Caps,
    /// サーバー管理者が、LLM の接続設定の上書きを組織に許しているか。
    llm_override: bool,
    workspace_count: i64,
    created_at: String,
}

type OrganizationRow = (
    Uuid,
    String,
    String,
    bool,
    Option<i32>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    bool,
    i64,
    String,
);

fn organization_info(
    (
        id,
        slug,
        name,
        is_default,
        workspaces,
        answer,
        assist,
        embedding,
        media_bytes,
        llm_override,
        workspace_count,
        created_at,
    ): OrganizationRow,
) -> OrganizationInfo {
    OrganizationInfo {
        id,
        slug,
        name,
        is_default,
        caps: Caps::from((workspaces, answer, assist, embedding, media_bytes)),
        llm_override,
        workspace_count,
        created_at,
    }
}

const ORGANIZATION_COLUMNS: &str = "o.id, o.slug, o.name, o.is_default,
    o.max_workspaces, o.answer_tokens_per_month, o.assist_tokens_per_month, o.embedding_tokens_per_month, o.media_bytes,
    o.llm_override,
    (SELECT count(*) FROM yomi.workspaces w WHERE w.organization_id = o.id),
    to_char(o.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')";

async fn fetch_organization(state: &AppState, id: Uuid) -> Result<OrganizationInfo, ApiError> {
    let row: Option<OrganizationRow> = sqlx::query_as(crate::sql!(
        "SELECT {ORGANIZATION_COLUMNS} FROM yomi.organizations o
         WHERE o.id = $1 AND o.deleting_at IS NULL"
    ))
    .bind(id)
    .fetch_optional(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    row.map(organization_info).ok_or_else(ApiError::not_found)
}

pub async fn list_organizations(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
) -> Result<Json<Vec<OrganizationInfo>>, ApiError> {
    require_cookie_session(&current)?;
    let server_admin = access::acts_as_server_admin(&current);
    if server_admin && !current.admin_mfa_satisfied() {
        return Err(access::Denied::MfaRequired.into());
    }
    let rows: Vec<OrganizationRow> = sqlx::query_as(crate::sql!(
        "SELECT {ORGANIZATION_COLUMNS} FROM yomi.organizations o
         WHERE o.deleting_at IS NULL
           AND ($2 OR EXISTS (SELECT 1 FROM yomi.organization_admins a
                              WHERE a.organization_id = o.id AND a.user_id = $1))
           AND ($3::uuid IS NULL OR o.id = $3)
           AND o.id <> ALL ($4)
         ORDER BY o.is_default DESC, o.created_at, o.id"
    ))
    .bind(current.user_id)
    .bind(server_admin)
    // 組織の入口のセッションなら、その組織だけ（INV-ORG-12）
    .bind(current.entrance_organization_id)
    // SSO必須の組織は、その組織の入口からだけ（INV-ORG-14）
    .bind(&current.closed_organizations)
    .fetch_all(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    Ok(Json(rows.into_iter().map(organization_info).collect()))
}

fn check_slug(slug: &str) -> Result<(), ApiError> {
    if organizations::valid_slug(slug) {
        Ok(())
    } else {
        Err(ApiError::bad_request(
            "`slug` must be 1 to 64 characters of a-z, 0-9 and -, not starting or ending with -.",
        ))
    }
}

fn check_name(name: &str) -> Result<(), ApiError> {
    if organizations::valid_name(name) {
        Ok(())
    } else {
        Err(ApiError::bad_request(format!(
            "`name` must be 1 to {} characters without control characters.",
            organizations::MAX_NAME_CHARS
        )))
    }
}

fn slug_taken() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "slug_taken",
        "Another organization already uses this slug.",
    )
}

/// 一意の制約（slug の重複）に当たったか。
fn is_unique_violation(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .is_some_and(|c| c == "23505")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateOrganization {
    slug: String,
    name: String,
    caps: Option<CapsChange>,
}

/// 組織の作成。サーバー管理者だけ（INV-ORG-02）。
pub async fn create_organization(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    JsonBody(req): JsonBody<CreateOrganization>,
) -> Result<(StatusCode, Json<OrganizationInfo>), ApiError> {
    access::server_admin(&current)?;
    require_reauth(&current)?;
    let name = req.name.trim();
    check_slug(&req.slug)?;
    check_name(name)?;
    let caps = req.caps.unwrap_or_default();
    caps.check()?;
    let id = Uuid::new_v4();
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let inserted =
        sqlx::query("INSERT INTO yomi.organizations (id, slug, name) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(&req.slug)
            .bind(name)
            .execute(&mut *tx)
            .await;
    match inserted {
        Ok(_) => {}
        Err(e) if is_unique_violation(&e) => return Err(slug_taken()),
        Err(e) => return Err(anyhow::Error::from(e).into()),
    }
    caps.apply(&mut tx, id).await?;
    audit::record_in_organization(
        &mut *tx,
        id,
        Some(current.user_id),
        action::ORGANIZATION_CREATED,
        &[id],
        false,
        None,
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok((
        StatusCode::CREATED,
        Json(fetch_organization(&state, id).await?),
    ))
}

pub async fn get_organization(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<OrganizationInfo>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    Ok(Json(fetch_organization(&state, org).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateOrganization {
    slug: Option<String>,
    name: Option<String>,
    caps: Option<CapsChange>,
    /// LLM の接続設定の上書きを組織に許すか。やめたら、組織の設定をキーごと消す。
    llm_override: Option<bool>,
}

/// 名前・slug・上限・LLMの上書きの許可の変更。サーバー管理者だけ（slug を変えると、古い slug の入口は使えなくなる。Q12）。
pub async fn update_organization(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
    JsonBody(req): JsonBody<UpdateOrganization>,
) -> Result<Json<OrganizationInfo>, ApiError> {
    access::server_admin(&current)?;
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    require_reauth(&current)?;
    let name = req.name.as_deref().map(str::trim);
    if let Some(slug) = &req.slug {
        check_slug(slug)?;
    }
    if let Some(name) = name {
        check_name(name)?;
    }
    let caps = req.caps.unwrap_or_default();
    caps.check()?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let updated = sqlx::query(
        "UPDATE yomi.organizations
         SET slug = coalesce($2, slug), name = coalesce($3, name), llm_override = coalesce($4, llm_override)
         WHERE id = $1 AND deleting_at IS NULL",
    )
    .bind(org)
    .bind(req.slug.as_deref())
    .bind(name)
    .bind(req.llm_override)
    .execute(&mut *tx)
    .await;
    match updated {
        Ok(done) if done.rows_affected() == 1 => {}
        Ok(_) => return Err(ApiError::not_found()),
        Err(e) if is_unique_violation(&e) => return Err(slug_taken()),
        Err(e) => return Err(anyhow::Error::from(e).into()),
    }
    if req.llm_override == Some(false) {
        organization_llm::remove_in(&mut tx, org, current.user_id).await?;
    }
    let mut fields: Vec<&str> = [
        (req.slug.is_some(), "slug"),
        (name.is_some(), "name"),
        (req.llm_override.is_some(), "llmOverride"),
    ]
    .into_iter()
    .filter_map(|(changed, field)| changed.then_some(field))
    .collect();
    fields.extend(caps.apply(&mut tx, org).await?);
    audit::record_in_organization(
        &mut *tx,
        org,
        Some(current.user_id),
        action::ORGANIZATION_UPDATED,
        &[org],
        false,
        Some(&serde_json::json!({ "fields": fields })),
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(fetch_organization(&state, org).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteOrganization {
    /// 確認のために入力する組織の名前（今の名前と一致しなければ削除しない）。
    #[serde(default)]
    confirm_name: Option<String>,
}

/// 組織の削除。サーバー管理者だけで、名前の入力と再認証が要る（INV-ORG-02、Q15）。
/// 先に削除を始めた印を付けて新しいワークスペースを作らせないようにし、組織のワークスペースをすべて消してから、組織を消す。
/// 途中で失敗しても、もう一度呼べば続きから消す。
pub async fn delete_organization(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
    JsonBody(req): JsonBody<DeleteOrganization>,
) -> Result<StatusCode, ApiError> {
    require_cookie_session(&current)?;
    access::server_admin(&current)?;
    let org = parse_id(&org)?;
    let found: Option<(String, bool)> =
        sqlx::query_as("SELECT name, is_default FROM yomi.organizations WHERE id = $1")
            .bind(org)
            .fetch_optional(&state.pool)
            .await
            .map_err(anyhow::Error::from)?;
    let Some((name, is_default)) = found else {
        return Err(ApiError::not_found());
    };
    if is_default {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "default_organization",
            "The default organization cannot be deleted.",
        ));
    }
    if req.confirm_name.as_deref().map(str::trim) != Some(name.as_str()) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "confirm_name_mismatch",
            "Type the name of the organization in `confirmName` to delete it.",
        ));
    }
    require_reauth(&current)?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    if !organizations::begin_deletion(&mut tx, org).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await.map_err(anyhow::Error::from)?;
    for ws in organizations::workspace_ids(&state.pool, org).await? {
        super::admin_workspaces::destroy_workspace(&state, current.user_id, ws, org).await?;
    }
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    // 所属・管理者・招待は外部キーの ON DELETE CASCADE で消える
    sqlx::query("DELETE FROM yomi.organizations WHERE id = $1")
        .bind(org)
        .execute(&mut *tx)
        .await
        .map_err(anyhow::Error::from)?;
    audit::record_in_organization(
        &mut *tx,
        org,
        Some(current.user_id),
        action::ORGANIZATION_DELETED,
        &[org],
        false,
        None,
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationWorkspace {
    id: Uuid,
    name: String,
    template: String,
    created_at: String,
}

pub async fn list_workspaces(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<Vec<OrganizationWorkspace>>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(crate::sql!(
        "SELECT id, name, template, to_char(created_at AT TIME ZONE 'UTC', {RFC3339})
         FROM yomi.workspaces WHERE organization_id = $1 ORDER BY created_at, id"
    ))
    .bind(org)
    .fetch_all(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, name, template, created_at)| OrganizationWorkspace {
                id,
                name,
                template,
                created_at,
            })
            .collect(),
    ))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationMember {
    user_id: Uuid,
    email: String,
    display_name: Option<String>,
    /// 組織の管理者か。
    admin: bool,
    joined_at: String,
}

pub async fn list_members(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<Vec<OrganizationMember>>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    let rows: Vec<(Uuid, String, Option<String>, bool, String)> = sqlx::query_as(crate::sql!(
        "SELECT u.id, u.email, u.display_name,
                EXISTS (SELECT 1 FROM yomi.organization_admins a
                        WHERE a.organization_id = m.organization_id AND a.user_id = u.id),
                to_char(m.created_at AT TIME ZONE 'UTC', {RFC3339})
         FROM yomi.organization_members m JOIN yomi.users u ON u.id = m.user_id
         WHERE m.organization_id = $1
         ORDER BY m.created_at, u.id"
    ))
    .bind(org)
    .fetch_all(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    Ok(Json(
        rows.into_iter()
            .map(
                |(user_id, email, display_name, admin, joined_at)| OrganizationMember {
                    user_id,
                    email,
                    display_name,
                    admin,
                    joined_at,
                },
            )
            .collect(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InviteToOrganization {
    email: String,
    /// 承諾した人をSSO必須の例外にする期限（RFC 3339）。省略すれば例外にしない。
    #[serde(default)]
    sso_exempt_until: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
/// 組織への招待の応答。相手が既存の利用者かどうかで変わらない（INV-TEN-04）。
pub struct OrganizationInvitation {
    id: Uuid,
    expires_at: String,
    /// "email": メールで送った / "link": 応答のリンクを管理者が本人に渡す（SMTPの設定がないとき）。
    delivery: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    invite_url: Option<String>,
}

/// 組織に招待する（組織の所属だけ。ワークスペースのロールは付けない）。ワークスペースへの招待と同じ規則に従う。
/// SSO必須の例外にする招待は、例外の指定（`admin_sso_exemptions`）と同じ人だけが、同じ期限の範囲で出せる。
pub async fn invite(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
    JsonBody(req): JsonBody<InviteToOrganization>,
) -> Result<(StatusCode, Json<OrganizationInvitation>), ApiError> {
    let org = parse_id(&org)?;
    let found = access::organization_admin(&state.pool, &current, org).await??;
    require_reauth(&current)?;
    if req.sso_exempt_until.is_some() {
        require_entrance_admin(&current, org, found.server_admin)?;
    }
    // SMTPがないとリンクは招待した人の手に渡り、承諾を試すと他の組織の利用者の存在が分かるので、サーバー管理者だけ（Q194）
    if state.config.smtp.is_none() && !access::acts_as_server_admin(&current) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "smtp_required",
            "Invitations by organization administrators require email (SMTP) to be configured. Ask a server administrator.",
        ));
    }
    let email = users::normalize_email(&req.email)
        .ok_or_else(|| ApiError::bad_request("`email` is not a valid email address."))?;
    if let Some(until) = &req.sso_exempt_until {
        sso_exemptions::check_invitation(&state.pool, &email, until, &current)
            .await?
            .map_err(|r| rejection(r, "ssoExemptUntil"))?;
    }
    // 既に所属していれば知らせる（所属者は組織の管理者が一覧で見られるので、新しい情報は漏れない）
    let (name, member): (String, bool) = sqlx::query_as(
        "SELECT o.name, EXISTS (SELECT 1 FROM yomi.organization_members m JOIN yomi.users u ON u.id = m.user_id
                                WHERE m.organization_id = o.id AND u.email = $2)
         FROM yomi.organizations o WHERE o.id = $1",
    )
    .bind(org)
    .bind(&email)
    .fetch_one(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    if member {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "already_member",
            "This person is already a member of the organization.",
        ));
    }
    let target = invitations::Target {
        organization_id: org,
        workspace: None,
    };
    let sent = super::admin_invitations::send_invitation(
        &state,
        &current,
        target,
        &email,
        req.sso_exempt_until.as_deref(),
        crate::mail::InvitationPlace::Organization(&name),
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(OrganizationInvitation {
            id: sent.id,
            expires_at: sent.expires_at,
            delivery: sent.delivery,
            invite_url: sent.invite_url,
        }),
    ))
}

pub async fn list_invitations(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<Vec<invitations::Summary>>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    Ok(Json(
        invitations::list_pending_for_organization(&state.pool, org).await?,
    ))
}

pub async fn revoke_invitation(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (org, id) = (parse_id(&org)?, parse_id(&id)?);
    access::organization_admin(&state.pool, &current, org).await??;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    if !invitations::revoke_for_organization(&mut *tx, org, id).await? {
        return Err(ApiError::not_found());
    }
    audit::record_in_organization(
        &mut *tx,
        org,
        Some(current.user_id),
        action::ORGANIZATION_INVITATION_REVOKED,
        &[org, id],
        false,
        None,
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 組織の管理者にする。サーバー管理者と、その組織のほかの管理者が行える。対象は組織の所属者でなければならない。
pub async fn grant_admin(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, user)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (org, user) = (parse_id(&org)?, parse_id(&user)?);
    access::organization_admin(&state.pool, &current, org).await??;
    require_reauth(&current)?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    if !organizations::grant_admin(&mut *tx, org, user).await? {
        // 所属者でない（存在を知らせない）か、既に管理者
        if organizations::is_admin(&mut *tx, org, user).await? {
            return Ok(StatusCode::NO_CONTENT);
        }
        return Err(ApiError::not_found());
    }
    audit::record_in_organization(
        &mut *tx,
        org,
        Some(current.user_id),
        action::ORGANIZATION_ADMIN_GRANTED,
        &[org, user],
        true,
        None,
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 組織の最後の管理者は外せない（組織から外す場合も同じ）。
pub(super) fn last_organization_admin() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "last_organization_admin",
        "An organization must keep at least one administrator. Make someone else an administrator first.",
    )
}

/// 組織の管理者から外す。サーバー管理者と、その組織の管理者が行える。最後の1人は外せない。
pub async fn revoke_admin(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, user)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (org, user) = (parse_id(&org)?, parse_id(&user)?);
    access::organization_admin(&state.pool, &current, org).await??;
    require_reauth(&current)?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    if organizations::is_last_admin(&mut tx, org, user).await? {
        return Err(last_organization_admin());
    }
    if !organizations::revoke_admin(&mut *tx, org, user).await? {
        return Err(ApiError::not_found());
    }
    invitations::revoke_issued_for_organization(&mut *tx, org, user).await?;
    audit::record_in_organization(
        &mut *tx,
        org,
        Some(current.user_id),
        action::ORGANIZATION_ADMIN_REVOKED,
        &[org, user],
        false,
        None,
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 本人が所属する組織。サーバー管理者でも、所属していない組織は返さない（すべての一覧は [`list_organizations`]）。
/// 組織の入口のセッションでは、その組織だけ（INV-ORG-12）。
pub async fn my_organizations(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
) -> Result<Json<Vec<organizations::Own>>, ApiError> {
    require_cookie_session(&current)?;
    Ok(Json(
        organizations::own(
            &state.pool,
            current.user_id,
            current.entrance_organization_id,
            &current.closed_organizations,
        )
        .await?,
    ))
}

/// 利用者が所属している組織のID（サーバー管理者だけ）。
pub async fn user_organizations(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(user): Path<String>,
) -> Result<Json<Vec<Uuid>>, ApiError> {
    access::server_admin(&current)?;
    let user = parse_id(&user)?;
    Ok(Json(organizations::of_user(&state.pool, user).await?))
}
