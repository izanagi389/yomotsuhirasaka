//! 管理API: 組織の管理者による、組織の所属者の扱い（11-permissions-and-audit.md「組織」、M5 手順6）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | PUT | /api/admin/organizations/{org}/workspaces/{ws}/members/me | 自分にワークスペースのロールを付ける | その組織の管理者（多要素認証・再認証） |
//! | DELETE | /api/admin/organizations/{org}/members/{user} | 組織から外す（組織のワークスペースの所属もすべて外す） | サーバー管理者・その組織の管理者（多要素認証・再認証） |
//!
//! - 組織の管理者は、自分にロールを付けない限り、ワークスペースの記事を読み書きできない。付けたことは、
//!   そのワークスペースの監査ログに残し、ワークスペースの管理者に知らせる（INV-ORG-05、Q8）。
//! - 組織の所属者へのリセットの発行は `admin_resets` にある（INV-ORG-06）。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use uuid::Uuid;

use super::AppState;
use super::admin_organizations::{parse_id, require_reauth};
use super::admin_workspaces::ensure_other_admin_remains;
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access::{self, Role};
use crate::audit::{self, action};
use crate::auth::{personal_tokens, session};
use crate::invitations;
use crate::organization_oidc;
use crate::organizations;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnRole {
    role: String,
}

/// 組織の管理者が、自分にその組織のワークスペースのロールを付ける（変える）。
/// 組織の管理者でなくなっても、付けたロールは通常の所属として残る（Q8）。
pub async fn assign_own_role(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, ws)): Path<(String, String)>,
    JsonBody(req): JsonBody<OwnRole>,
) -> Result<StatusCode, ApiError> {
    let (org, ws) = (parse_id(&org)?, parse_id(&ws)?);
    let found = access::organization_admin(&state.pool, &current, org).await??;
    // サーバー管理者でも、組織の管理者でなければ使えない（ワークスペースの所属は組織の所属が前提。Q1）
    if found.server_admin && !organizations::is_admin(&state.pool, org, current.user_id).await? {
        return Err(ApiError::not_found());
    }
    require_reauth(&current)?;
    let role: Role = req
        .role
        .parse()
        .map_err(|()| ApiError::bad_request("`role` must be admin, editor, author or viewer."))?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    // ほかの組織のワークスペースは、存在しないものと同じ（INV-ORG-01）
    if !organizations::owns_workspace(&mut *tx, org, ws).await? {
        return Err(ApiError::not_found());
    }
    if role != Role::Admin {
        ensure_other_admin_remains(&mut tx, ws, current.user_id).await?;
        invitations::revoke_issued_by(&mut *tx, ws, current.user_id).await?;
    }
    sqlx::query(
        "INSERT INTO yomi.memberships (workspace_id, organization_id, user_id, role) VALUES ($1, $2, $3, $4)
         ON CONFLICT (workspace_id, user_id) DO UPDATE SET role = EXCLUDED.role",
    )
    .bind(ws)
    .bind(org)
    .bind(current.user_id)
    .bind(role.as_str())
    .execute(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    audit::record_notify(
        &mut *tx,
        Some(ws),
        Some(current.user_id),
        action::MEMBER_ROLE_SELF_ASSIGNED,
        &[current.user_id],
        true,
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// 組織から外す。その組織のワークスペースの所属もすべて外し、それぞれのワークスペースの監査ログに残す（Q16）。
/// アカウントは残る。どこかのワークスペースの最後の管理者や、組織の最後の管理者なら外さない。
pub async fn remove_member(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((org, user)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (org, user) = (parse_id(&org)?, parse_id(&user)?);
    access::organization_admin(&state.pool, &current, org).await??;
    require_reauth(&current)?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    organization_oidc::pause_logins(&mut tx, org).await?;
    let workspaces: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT workspace_id, role FROM yomi.memberships WHERE organization_id = $1 AND user_id = $2
         ORDER BY workspace_id",
    )
    .bind(org)
    .bind(user)
    .fetch_all(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    // 最後の管理者でありうるのは、管理者のロールを持つワークスペースだけ
    for (ws, _) in workspaces
        .iter()
        .filter(|(_, role)| role == Role::Admin.as_str())
    {
        ensure_other_admin_remains(&mut tx, *ws, user).await?;
    }
    if organizations::is_last_admin(&mut tx, org, user).await? {
        return Err(super::admin_organizations::last_organization_admin());
    }
    // ワークスペースの所属と組織の管理者の行は、外部キーで一緒に消える
    let done = sqlx::query(
        "DELETE FROM yomi.organization_members WHERE organization_id = $1 AND user_id = $2",
    )
    .bind(org)
    .bind(user)
    .execute(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    if done.rows_affected() != 1 {
        return Err(ApiError::not_found());
    }
    invitations::revoke_involving_in_organization(&mut *tx, org, user).await?;
    session::revoke_entrance(&mut *tx, user, org).await?;
    personal_tokens::revoke_entrance(&mut *tx, user, org).await?;
    for (ws, _) in workspaces {
        audit::record(
            &mut *tx,
            Some(ws),
            Some(current.user_id),
            action::MEMBER_REMOVED,
            &[user],
        )
        .await?;
    }
    audit::record_in_organization(
        &mut *tx,
        org,
        Some(current.user_id),
        action::ORGANIZATION_MEMBER_REMOVED,
        &[org, user],
        false,
        None,
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}
