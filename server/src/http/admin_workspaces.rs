//! 管理API: ワークスペースと所属（Q76, Q101, Q121, Q122）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/workspaces | 自分の所属するワークスペース（サーバー管理者はすべて） | ログイン中の人 |
//! | POST | /api/admin/workspaces | ワークスペースの作成（`organizationId` の組織に。なければ既定の組織に） | サーバー管理者・その組織の管理者（多要素認証・再認証） |
//! | GET | /api/admin/workspaces/{ws} | ワークスペースの情報（自分のロールと重い権限を含む） | 所属者・サーバー管理者 |
//! | GET | /api/admin/workspaces/{ws}/members | 所属者の一覧 | 管理者・サーバー管理者（多要素認証）、閲覧の権限を与えられた所属者（Q190） |
//! | GET | /api/admin/workspaces/{ws}/members/{user} | 所属者の1人 | 同上 |
//! | PATCH | /api/admin/workspaces/{ws}/members/{user} | ロール・閲覧の権限・重い権限の付与（`grants`）の変更 | 管理者・サーバー管理者（多要素認証・再認証） |
//! | DELETE | /api/admin/workspaces/{ws}/members/{user} | 所属から外す | 同上・再認証 |
//! | GET | /api/admin/users | インスタンスの利用者の一覧 | サーバー管理者（多要素認証） |
//!
//! 所属していないワークスペースや、そのワークスペースに所属していない利用者は、存在しないものと同じ404にする（INV-TEN-04）。
//! 所属者を加えるのは招待の承諾だけ（Q121。`admin_invitations.rs`）。
//! 所属者の応答の `grants` は個人に付与した重い権限、`permissions` はロールの既定を含めて実際に持つ重い権限（Q76）。
//! 重い権限を付与できるのは管理者とサーバー管理者だけで、自分への付与もできる。変更はすべて監査ログに残す。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AppState;
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access::{self, Grants, Permission, Role};
use crate::audit::{self, action};
use crate::auth::session::Current;
use crate::invitations;
use crate::workspace_db;

const MAX_NAME_CHARS: usize = 100;
/// テンプレートを指定しないときの名前（テンプレートのデプロイは後の段階で追加する）。
pub const DEFAULT_TEMPLATE: &str = "default";

fn parse_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::not_found())
}

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInfo {
    id: Uuid,
    /// ワークスペースが属する組織。
    organization_id: Uuid,
    name: String,
    template: String,
    created_at: String,
    /// 自分のロール（所属していないサーバー管理者は null）。
    role: Option<String>,
    /// none: まだ適用していない、ok: 適用済み
    schema_state: String,
    /// 自分が持つ重い権限（1件の取得のときだけ。管理画面が操作を出し分ける。権限の照合は操作のたびにサーバーで行う）。
    #[serde(skip_serializing_if = "Option::is_none")]
    permissions: Option<Vec<&'static str>>,
    /// 編集の引き継ぎを誰ができるか（`anyone` か `permission`。1件の取得のときだけ）。
    #[serde(skip_serializing_if = "Option::is_none")]
    take_over_policy: Option<String>,
    /// プレビューを許すサイトのオリジン（1件の取得のときだけ）。
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_origins: Option<Vec<String>>,
    /// サイトのプレビュー用ルートのパス（1件の取得のときだけ）。
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_path: Option<String>,
    /// 「MCPでの下書き」が ON か（1件の取得のときだけ）。
    #[serde(skip_serializing_if = "Option::is_none")]
    mcp_drafts: Option<bool>,
    /// ワークスペースの紋（選んでいなければ null。管理画面が ID から決める）。
    crest: Option<super::admin_settings::Crest>,
}

type WorkspaceRow = (
    Uuid,
    Uuid,
    String,
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
);

fn workspace_info(
    (id, organization_id, name, template, created_at, role, schema_state, motif, color): WorkspaceRow,
) -> WorkspaceInfo {
    WorkspaceInfo {
        id,
        organization_id,
        name,
        template,
        created_at,
        role,
        schema_state,
        permissions: None,
        take_over_policy: None,
        preview_origins: None,
        preview_path: None,
        mcp_drafts: None,
        crest: motif
            .zip(color)
            .map(|(motif, color)| super::admin_settings::Crest { motif, color }),
    }
}

pub async fn list_workspaces(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
) -> Result<Json<Vec<WorkspaceInfo>>, ApiError> {
    let rows: Vec<WorkspaceRow> = sqlx::query_as(crate::sql!(
        "SELECT w.id, w.organization_id, w.name, w.template, to_char(w.created_at AT TIME ZONE 'UTC', {RFC3339}), m.role,
                w.schema_state, s.crest_motif, s.crest_color
         FROM yomi.workspaces w
         LEFT JOIN yomi.memberships m ON m.workspace_id = w.id AND m.user_id = $1
         LEFT JOIN yomi.workspace_settings s ON s.workspace_id = w.id
         WHERE (m.user_id IS NOT NULL OR $2)
           AND ($3::uuid[] IS NULL OR w.id = ANY ($3))
           AND ($4::uuid IS NULL OR w.organization_id = $4)
           AND w.organization_id <> ALL ($5)
         ORDER BY w.created_at, w.id"
    ))
    .bind(current.user_id)
    // サーバー管理者として全体を見るのは、Cookieのセッションで、多要素認証を満たしているときだけ。満たすまでは、エラーに
    // せずに自分の所属だけを返す（どの画面でも読む一覧なので、画面を止めないため）
    .bind(access::acts_as_server_admin(&current) && current.admin_mfa_satisfied())
    // 個人トークンなら、選んだワークスペースだけ
    .bind(current.grant.as_ref().map(|g| g.workspaces.clone()))
    // 組織の入口のセッションなら、その組織のものだけ（INV-ORG-12）
    .bind(current.entrance_organization_id)
    // SSO必須の組織のものは、その組織の入口からだけ（INV-ORG-14）
    .bind(&current.closed_organizations)
    .fetch_all(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    Ok(Json(rows.into_iter().map(workspace_info).collect()))
}

async fn fetch_workspace(
    state: &AppState,
    current: &Current,
    id: Uuid,
) -> Result<WorkspaceInfo, ApiError> {
    let row: WorkspaceRow = sqlx::query_as(crate::sql!(
        "SELECT w.id, w.organization_id, w.name, w.template, to_char(w.created_at AT TIME ZONE 'UTC', {RFC3339}), m.role,
                w.schema_state, s.crest_motif, s.crest_color
         FROM yomi.workspaces w
         LEFT JOIN yomi.memberships m ON m.workspace_id = w.id AND m.user_id = $2
         LEFT JOIN yomi.workspace_settings s ON s.workspace_id = w.id
         WHERE w.id = $1"
    ))
    .bind(id)
    .bind(current.user_id)
    .fetch_one(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    Ok(workspace_info(row))
}

pub async fn get_workspace(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<WorkspaceInfo>, ApiError> {
    let id = parse_id(&ws)?;
    // 組織の管理者も、ロールなしで設定を見られる（Q9）
    let access = access::administration(&state.pool, &current, id).await??;
    let mut info = fetch_workspace(&state, &current, id).await?;
    info.permissions = Some(access.heavy_permissions());
    info.take_over_policy =
        Some(super::admin_settings::take_over_policy_of(&state.pool, id).await?);
    info.preview_origins = Some(super::admin_settings::preview_origins_of(&state.pool, id).await?);
    info.preview_path = Some(super::admin_settings::preview_path_of(&state.pool, id).await?);
    info.mcp_drafts = Some(super::admin_settings::mcp_drafts_of(&state.pool, id).await?);
    Ok(Json(info))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteWorkspace {
    /// 確認のために入力するワークスペースの名前（今の名前と一致しなければ削除しない）。
    #[serde(default)]
    confirm_name: Option<String>,
}

/// ワークスペースの削除。サーバー管理者と、その組織の管理者だけで、名前の入力と再認証が要る（INV-TEN-07、INV-ORG-04）。すぐに完全に消す（INV-TEN-08、INV-DB-05）。
pub async fn delete_workspace(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
    JsonBody(req): JsonBody<DeleteWorkspace>,
) -> Result<StatusCode, ApiError> {
    super::extract::require_cookie_session(&current)?;
    let id = parse_id(&ws)?;
    let found: Option<(String, Uuid)> =
        sqlx::query_as("SELECT name, organization_id FROM yomi.workspaces WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await
            .map_err(anyhow::Error::from)?;
    let Some((name, organization_id)) = found else {
        return Err(ApiError::not_found());
    };
    // サーバー管理者か、その組織の管理者だけ（INV-TEN-07、INV-ORG-04）。ほかの組織のワークスペースは、存在しないものと同じ404。
    // ワークスペースの所属者は存在を知っているので、権限が足りないこと（403）を返す
    match access::organization_admin(&state.pool, &current, organization_id).await? {
        Ok(_) => {}
        Err(access::Denied::NotFound)
            if access::own_role_in(&state.pool, id, &current)
                .await?
                .is_some() =>
        {
            return Err(access::Denied::Forbidden.into());
        }
        Err(denied) => return Err(denied.into()),
    }
    if req.confirm_name.as_deref().map(str::trim) != Some(name.as_str()) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "confirm_name_mismatch",
            "Type the name of the workspace in `confirmName` to delete it.",
        ));
    }
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    if !destroy_workspace(&state, current.user_id, id, organization_id).await? {
        return Err(ApiError::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// ワークスペースを完全に消し、監査ログに残し、メディアのファイルを消す（INV-TEN-08、INV-DB-05）。なければ false。
/// 権限・名前の入力・再認証は、呼ぶ側が確かめる。
pub(super) async fn destroy_workspace(
    state: &AppState,
    actor: Uuid,
    id: Uuid,
    organization_id: Uuid,
) -> Result<bool, ApiError> {
    let deleted = crate::schema::deploy::with_deploy_lock(&state.migration, move |conn| {
        Box::pin(async move { workspace_db::destroy(conn, id).await })
    })
    .await?;
    if !deleted {
        return Ok(false);
    }
    // 監査ログはインスタンス全体の記録として残す（管理者に知らせる）。組織の監査ログに結び付けられるよう、組織のIDも残す
    audit::record_in_organization(
        &state.pool,
        organization_id,
        Some(actor),
        action::WORKSPACE_DELETED,
        &[id, organization_id],
        false,
        None,
    )
    .await?;
    crate::media::removal::remove_or_retry(
        &state.pool,
        &state.keys,
        &state.media_storage,
        id,
        None,
    )
    .await;
    Ok(true)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateWorkspace {
    name: String,
    template: Option<String>,
    /// 作る先の組織。なければ既定の組織。
    organization_id: Option<Uuid>,
}

fn valid_template(t: &str) -> bool {
    (1..=64).contains(&t.len())
        && t.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// ワークスペースの作成。サーバー管理者と、その組織の管理者だけ（INV-TEN-06、INV-ORG-03）。
/// スキーマとロールを、移行・ロールの作成用の接続で作る。
pub async fn create_workspace(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    JsonBody(req): JsonBody<CreateWorkspace>,
) -> Result<(StatusCode, Json<WorkspaceInfo>), ApiError> {
    let organization_id = match req.organization_id {
        Some(id) => id,
        None => access::default_organization(&state.pool, &current).await?,
    };
    // ほかの組織を指したときは、存在しない組織と同じ404（INV-ORG-01）
    access::organization_admin(&state.pool, &current, organization_id).await??;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    let name = req.name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request(format!(
            "`name` must be 1 to {MAX_NAME_CHARS} characters without control characters."
        )));
    }
    let template = req.template.as_deref().unwrap_or(DEFAULT_TEMPLATE);
    if !valid_template(template) {
        return Err(ApiError::bad_request(
            "`template` must be 1 to 64 characters of a-z, 0-9 and -.",
        ));
    }
    // ワークスペースが使えるのは、自分の組織のテンプレートだけ。組織にまだ1つもなければ作れない（2026-12-11）
    if crate::schema::deploy::list(&state.pool, organization_id)
        .await?
        .is_empty()
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "no_template",
            "The organization has no deployed template yet. Deploy a template to the organization first.",
        ));
    }
    let id = Uuid::new_v4();
    let db = match workspace_db::provision(
        &state.migration,
        &state.app_role,
        organization_id,
        id,
        name,
        template,
    )
    .await?
    {
        Ok(db) => db,
        Err(crate::organizations::Room::LimitReached) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "workspace_limit_reached",
                "The organization has reached its limit on the number of workspaces.",
            ));
        }
        // 削除を始めた組織（確かめた後に消された組織を含む）
        Err(_) => return Err(ApiError::not_found()),
    };
    {
        let mut conn = state
            .migration
            .acquire()
            .await
            .map_err(anyhow::Error::from)?;
        crate::search::ensure_vector_index(&mut conn, &db, &state.config).await?;
    }
    // 最初の埋め込みを作る前に、組織の埋め込みのモデルを使うことを記録する
    crate::workspace_llm::begin_with_organization_model(&state.pool, &state.config, &db).await?;
    // テンプレートがデプロイ済みなら、その最新の版を適用する
    crate::schema::deploy::apply_to_new_workspace(&state.migration, id, template, current.user_id)
        .await?;
    audit::record(
        &state.pool,
        Some(id),
        Some(current.user_id),
        action::WORKSPACE_CREATED,
        &[id],
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(fetch_workspace(&state, &current, id).await?),
    ))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberInfo {
    user_id: Uuid,
    email: String,
    role: String,
    can_view_members: bool,
    /// 個人に付与した重い権限。
    grants: Vec<&'static str>,
    /// 実際に持つ重い権限（ロールの既定と、個人への付与）。
    permissions: Vec<&'static str>,
    mfa_enabled: bool,
    joined_at: String,
}

type MemberRow = (Uuid, String, String, Vec<String>, bool, String);

fn member_info((user_id, email, role, grants, mfa_enabled, joined_at): MemberRow) -> MemberInfo {
    let grants = Grants::from_names(&grants);
    let parsed: Option<Role> = role.parse().ok();
    let heavy = |held: &dyn Fn(Permission) -> bool| -> Vec<&'static str> {
        Permission::ALL
            .into_iter()
            .filter(|p| p.is_heavy() && held(*p))
            .map(Permission::as_str)
            .collect()
    };
    MemberInfo {
        user_id,
        email,
        can_view_members: grants.contains(Permission::ViewMembers),
        grants: heavy(&|p| grants.contains(p)),
        permissions: heavy(&|p| grants.contains(p) || parsed.is_some_and(|r| p.role_default(r))),
        role,
        mfa_enabled,
        joined_at,
    }
}

fn member_sql(filter: &str) -> sqlx::AssertSqlSafe<String> {
    crate::sql!(
        "SELECT u.id, u.email, m.role, m.grants, {mfa},
                to_char(m.created_at AT TIME ZONE 'UTC', {RFC3339})
         FROM yomi.memberships m JOIN yomi.users u ON u.id = m.user_id
         WHERE m.workspace_id = $1 {filter}
         ORDER BY m.created_at, u.id",
        mfa = crate::auth::mfa::MFA_ENABLED_U
    )
}

pub async fn list_members(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<Vec<MemberInfo>>, ApiError> {
    let id = parse_id(&ws)?;
    access::member_list_viewer(&state.pool, &current, id).await??;
    let rows: Vec<MemberRow> = sqlx::query_as(member_sql(""))
        .bind(id)
        .fetch_all(&state.pool)
        .await
        .map_err(anyhow::Error::from)?;
    Ok(Json(rows.into_iter().map(member_info).collect()))
}

async fn fetch_member(state: &AppState, ws: Uuid, user: Uuid) -> Result<MemberInfo, ApiError> {
    let row: Option<MemberRow> = sqlx::query_as(member_sql("AND m.user_id = $2"))
        .bind(ws)
        .bind(user)
        .fetch_optional(&state.pool)
        .await
        .map_err(anyhow::Error::from)?;
    // 所属していない利用者は、存在しない利用者と区別しない（INV-TEN-04）
    row.map(member_info).ok_or_else(ApiError::not_found)
}

pub async fn get_member(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, user)): Path<(String, String)>,
) -> Result<Json<MemberInfo>, ApiError> {
    let (ws, user) = (parse_id(&ws)?, parse_id(&user)?);
    access::member_list_viewer(&state.pool, &current, ws).await??;
    Ok(Json(fetch_member(&state, ws, user).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeMember {
    role: Option<String>,
    /// 所属者の一覧の閲覧の権限（Q190）。
    can_view_members: Option<bool>,
    /// 個人に付与する重い権限（送ったものに置き換える。Q76）。
    grants: Option<Vec<String>>,
}

fn last_admin() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "last_admin",
        "A workspace must keep at least one administrator.",
    )
}

/// 管理者を外す変更なら、他に管理者が残ることを確かめる（同時の変更に備えて、管理者の行をロックする）。
pub(super) async fn ensure_other_admin_remains(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ws: Uuid,
    user: Uuid,
) -> Result<(), ApiError> {
    let admins: Vec<Uuid> = sqlx::query_scalar(
        "SELECT user_id FROM yomi.memberships WHERE workspace_id = $1 AND role = 'admin' FOR UPDATE",
    )
    .bind(ws)
    .fetch_all(&mut **tx)
    .await
    .map_err(anyhow::Error::from)?;
    if admins.contains(&user) && admins.len() == 1 {
        return Err(last_admin());
    }
    Ok(())
}

/// ロールの変更（重い操作: 管理者・多要素認証・再認証。監査ログに記録）。
pub async fn change_member_role(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, user)): Path<(String, String)>,
    JsonBody(req): JsonBody<ChangeMember>,
) -> Result<Json<MemberInfo>, ApiError> {
    let (ws, user) = (parse_id(&ws)?, parse_id(&user)?);
    access::workspace_admin(&state.pool, &current, ws).await??;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    if req.role.is_none() && req.can_view_members.is_none() && req.grants.is_none() {
        return Err(ApiError::bad_request(
            "Send `role`, `canViewMembers`, `grants` or some of them.",
        ));
    }
    let heavy: Option<Vec<Permission>> = req
        .grants
        .as_ref()
        .map(|names| {
            names
                .iter()
                .map(|n| Permission::parse(n).filter(|p| p.is_heavy()))
                .collect::<Option<Vec<_>>>()
        })
        .map(|v| {
            v.ok_or_else(|| {
                ApiError::bad_request(
                    "`grants` must list viewQuestionLog, manageLlm, policySwitches, corrections, takeOverEditing or switchTemplate.",
                )
            })
        })
        .transpose()?;
    let role: Option<Role> = req
        .role
        .as_deref()
        .map(str::parse)
        .transpose()
        .map_err(|()| ApiError::bad_request("`role` must be admin, editor, author or viewer."))?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    if role.is_some_and(|r| r != Role::Admin) {
        ensure_other_admin_remains(&mut tx, ws, user).await?;
    }
    let current_grants: Option<Vec<String>> = sqlx::query_scalar(
        "SELECT grants FROM yomi.memberships WHERE workspace_id = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(ws)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    let Some(current_grants) = current_grants else {
        return Err(ApiError::not_found());
    };
    let before = Grants::from_names(&current_grants);
    let mut after = before;
    if let Some(on) = req.can_view_members {
        after = after.with(Permission::ViewMembers, on);
    }
    if let Some(heavy) = &heavy {
        for p in Permission::ALL.into_iter().filter(|p| p.is_heavy()) {
            after = after.with(p, heavy.contains(&p));
        }
    }
    // 「テンプレートの切り替え」の付与と取り消しは、サーバー管理者だけ（INV-SCH-09）
    if Permission::ALL
        .into_iter()
        .filter(|p| p.server_admin_grants_only())
        .any(|p| after.contains(p) != before.contains(p))
        && !access::acts_as_server_admin(&current)
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "server_admin_grant_only",
            "Only a server administrator can grant or remove the permission to switch templates.",
        ));
    }
    sqlx::query(
        "UPDATE yomi.memberships SET role = coalesce($3, role), grants = $4
         WHERE workspace_id = $1 AND user_id = $2",
    )
    .bind(ws)
    .bind(user)
    .bind(role.map(Role::as_str))
    .bind(after.names())
    .execute(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    // 管理者でなくなったら、その人が出した招待も使えなくする
    if role.is_some_and(|r| r != Role::Admin) {
        invitations::revoke_issued_by(&mut *tx, ws, user).await?;
    }
    // 管理者への通知（計画の15番）: 管理者のロールへの変更と、重い権限の付与
    let granted_heavy = Permission::ALL
        .into_iter()
        .any(|p| p.is_heavy() && after.contains(p) && !before.contains(p));
    for (changed, what, notify) in [
        (
            role.is_some(),
            action::MEMBER_ROLE_CHANGED,
            role == Some(Role::Admin),
        ),
        (
            req.can_view_members.is_some() || req.grants.is_some(),
            action::MEMBER_PERMISSION_CHANGED,
            granted_heavy,
        ),
    ] {
        if changed {
            audit::record_notify(
                &mut *tx,
                Some(ws),
                Some(current.user_id),
                what,
                &[user],
                notify,
            )
            .await?;
        }
    }
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(fetch_member(&state, ws, user).await?))
}

/// 所属から外す（重い操作: 管理者・多要素認証・再認証。監査ログに記録）。
pub async fn remove_member(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, user)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (ws, user) = (parse_id(&ws)?, parse_id(&user)?);
    access::workspace_admin(&state.pool, &current, ws).await??;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    ensure_other_admin_remains(&mut tx, ws, user).await?;
    let done = sqlx::query("DELETE FROM yomi.memberships WHERE workspace_id = $1 AND user_id = $2")
        .bind(ws)
        .bind(user)
        .execute(&mut *tx)
        .await
        .map_err(anyhow::Error::from)?;
    if done.rows_affected() != 1 {
        return Err(ApiError::not_found());
    }
    invitations::revoke_involving(&mut *tx, ws, user).await?;
    audit::record(
        &mut *tx,
        Some(ws),
        Some(current.user_id),
        action::MEMBER_REMOVED,
        &[user],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserInfo {
    id: Uuid,
    email: String,
    is_server_admin: bool,
    disabled: bool,
    mfa_enabled: bool,
}

/// インスタンスの利用者の一覧（サーバー管理者だけ）。
pub async fn list_users(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
) -> Result<Json<Vec<UserInfo>>, ApiError> {
    access::server_admin(&current)?;
    let rows: Vec<(Uuid, String, bool, bool, bool)> = sqlx::query_as(crate::sql!(
        "SELECT id, email, is_server_admin, disabled, {}
         FROM yomi.users ORDER BY email",
        crate::auth::mfa::MFA_ENABLED
    ))
    .fetch_all(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    Ok(Json(
        rows.into_iter()
            .map(
                |(id, email, is_server_admin, disabled, mfa_enabled)| UserInfo {
                    id,
                    email,
                    is_server_admin,
                    disabled,
                    mfa_enabled,
                },
            )
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates() {
        assert!(valid_template("default"));
        assert!(valid_template("my-blog-2"));
        for bad in ["", "Blog", "a_b", "a b", &"a".repeat(65)] {
            assert!(!valid_template(bad), "{bad:?}");
        }
    }
}
