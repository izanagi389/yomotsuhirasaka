//! 招待（Q104, Q121, Q193）。
//!
//! - 招待しても、本人が承諾するまで所属させない（INV-TEN-05）。
//! - トークンはランダムで一度だけ使え、短命。DBにはハッシュだけを保存する。
//! - リンクは設定の公開URLだけから作る（リクエストの Host ヘッダーは使わない）。
//! - 同じワークスペース（組織への招待なら同じ組織）の同じ宛先に招待し直すと、前の招待は使えなくなる。
//! - 招待には、ワークスペースへの招待（ロールを付ける）と、組織への招待（組織の所属だけ）がある。
//!   どちらも承諾すると組織に所属する（11-permissions-and-audit.md「組織」、Q7）。

use anyhow::Result;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::access::Role;
use crate::audit::{self, action};
use crate::auth::token;

/// 作った招待。`token` はこの場でだけ手に入る。
pub struct Created {
    pub id: Uuid,
    pub token: String,
    pub expires_at: String,
}

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;

/// 招待する先。
#[derive(Debug, Clone, Copy)]
pub struct Target {
    pub organization_id: Uuid,
    /// ワークスペースへの招待なら、そのワークスペースとロール。組織への招待なら None。
    pub workspace: Option<(Uuid, Role)>,
}

/// 招待を作る（同じ招待先・同じ宛先への前の招待は失効させる）。
pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    target: Target,
    email: &str,
    invited_by: Uuid,
    lifetime_seconds: u32,
) -> Result<Created> {
    let workspace_id = target.workspace.map(|(id, _)| id);
    sqlx::query(
        "UPDATE yomi.invitations SET revoked_at = now()
         WHERE organization_id = $1 AND workspace_id IS NOT DISTINCT FROM $2 AND email = $3
           AND accepted_at IS NULL AND revoked_at IS NULL",
    )
    .bind(target.organization_id)
    .bind(workspace_id)
    .bind(email)
    .execute(&mut **tx)
    .await?;
    let id = Uuid::new_v4();
    let token = token::generate();
    let expires_at: String = sqlx::query_scalar(crate::sql!(
        "INSERT INTO yomi.invitations (id, organization_id, workspace_id, email, role, token_hash, invited_by, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, now() + make_interval(secs => $8))
         RETURNING to_char(expires_at AT TIME ZONE 'UTC', {RFC3339})"
    ))
    .bind(id)
    .bind(target.organization_id)
    .bind(workspace_id)
    .bind(email)
    .bind(target.workspace.map(|(_, role)| role.as_str()))
    .bind(token::digest(&token))
    .bind(invited_by)
    .bind(f64::from(lifetime_seconds))
    .fetch_one(&mut **tx)
    .await?;
    Ok(Created {
        id,
        token,
        expires_at,
    })
}

/// 使える招待（未承諾・未失効・期限内）。
#[derive(Debug, Clone)]
pub struct Pending {
    pub id: Uuid,
    pub target: Target,
    pub email: String,
}

type PendingRow = (Uuid, Uuid, Option<Uuid>, String, Option<String>);

const PENDING_COLUMNS: &str = "id, organization_id, workspace_id, email, role";

fn pending((id, organization_id, workspace_id, email, role): PendingRow) -> Option<Pending> {
    let workspace = match (workspace_id, role) {
        (Some(ws), Some(role)) => Some((ws, role.parse().ok()?)),
        (None, None) => None,
        // DBの制約（invitations_role_with_workspace）で入らない
        _ => return None,
    };
    Some(Pending {
        id,
        target: Target {
            organization_id,
            workspace,
        },
        email,
    })
}

/// トークンから、使える招待を引く。`lock` なら行をロックする（承諾のトランザクションの中で使う）。
pub async fn find_valid<'e>(
    executor: impl PgExecutor<'e>,
    presented: &str,
    lock: bool,
) -> Result<Option<Pending>> {
    let suffix = if lock { "FOR UPDATE" } else { "" };
    let row: Option<PendingRow> = sqlx::query_as(crate::sql!(
        "SELECT {PENDING_COLUMNS} FROM yomi.invitations
         WHERE token_hash = $1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > now()
         {suffix}"
    ))
    .bind(token::digest(presented))
    .fetch_optional(executor)
    .await?;
    Ok(row.and_then(pending))
}

/// IDから、使える招待を引いてロックする（SSOでの承諾。トークンは始めたときに確かめてある）。
pub async fn find_valid_by_id_for_update(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Option<Pending>> {
    let row: Option<PendingRow> = sqlx::query_as(crate::sql!(
        "SELECT {PENDING_COLUMNS} FROM yomi.invitations
         WHERE id = $1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > now()
         FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.and_then(pending))
}

/// 承諾を記録し、所属させる。既に所属していれば、ロールは変えない。監査ログにも残す。
/// ワークスペースへの招待でも、その組織に所属させる（Q7。所属の外部キーが組織の所属を求める）。
pub async fn accept(
    tx: &mut Transaction<'_, Postgres>,
    invitation: &Pending,
    user_id: Uuid,
) -> Result<()> {
    sqlx::query("UPDATE yomi.invitations SET accepted_at = now() WHERE id = $1")
        .bind(invitation.id)
        .execute(&mut **tx)
        .await?;
    let organization_id = invitation.target.organization_id;
    crate::organizations::add_member(&mut **tx, organization_id, user_id).await?;
    match invitation.target.workspace {
        Some((workspace_id, role)) => {
            sqlx::query(
                "INSERT INTO yomi.memberships (workspace_id, organization_id, user_id, role) VALUES ($1, $2, $3, $4)
                 ON CONFLICT (workspace_id, user_id) DO NOTHING",
            )
            .bind(workspace_id)
            .bind(organization_id)
            .bind(user_id)
            .bind(role.as_str())
            .execute(&mut **tx)
            .await?;
            audit::record(
                &mut **tx,
                Some(workspace_id),
                Some(user_id),
                action::MEMBER_JOINED,
                &[user_id, invitation.id],
            )
            .await?;
        }
        None => {
            audit::record_in_organization(
                &mut **tx,
                organization_id,
                Some(user_id),
                action::ORGANIZATION_MEMBER_JOINED,
                &[organization_id, user_id, invitation.id],
                false,
                None,
            )
            .await?;
        }
    }
    Ok(())
}

/// 一覧に出す、承諾待ちの招待。
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: Uuid,
    pub email: String,
    pub role: String,
    pub created_at: String,
    pub expires_at: String,
}

pub async fn list_pending(pool: &PgPool, workspace_id: Uuid) -> Result<Vec<Summary>> {
    let rows: Vec<(Uuid, String, String, String, String)> = sqlx::query_as(crate::sql!(
        "SELECT id, email, role,
                to_char(created_at AT TIME ZONE 'UTC', {RFC3339}),
                to_char(expires_at AT TIME ZONE 'UTC', {RFC3339})
         FROM yomi.invitations
         WHERE workspace_id = $1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > now()
         ORDER BY created_at"
    ))
    .bind(workspace_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, email, role, created_at, expires_at)| Summary {
            id,
            email,
            role,
            created_at,
            expires_at,
        })
        .collect())
}

/// 組織への招待（ワークスペースを決めないもの）のうち、承諾待ちのもの。`role` は空文字。
pub async fn list_pending_for_organization(
    pool: &PgPool,
    organization_id: Uuid,
) -> Result<Vec<Summary>> {
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(crate::sql!(
        "SELECT id, email,
                to_char(created_at AT TIME ZONE 'UTC', {RFC3339}),
                to_char(expires_at AT TIME ZONE 'UTC', {RFC3339})
         FROM yomi.invitations
         WHERE organization_id = $1 AND workspace_id IS NULL
           AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > now()
         ORDER BY created_at"
    ))
    .bind(organization_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, email, created_at, expires_at)| Summary {
            id,
            email,
            role: String::new(),
            created_at,
            expires_at,
        })
        .collect())
}

/// 組織への招待を取り消す。その組織の、承諾待ちの組織への招待でなければ false。
pub async fn revoke_for_organization(
    executor: impl sqlx::PgExecutor<'_>,
    organization_id: Uuid,
    id: Uuid,
) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE yomi.invitations SET revoked_at = now()
         WHERE id = $1 AND organization_id = $2 AND workspace_id IS NULL
           AND accepted_at IS NULL AND revoked_at IS NULL",
    )
    .bind(id)
    .bind(organization_id)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 招待を取り消す。そのワークスペースの、承諾待ちの招待でなければ false。
pub async fn revoke(
    executor: impl sqlx::PgExecutor<'_>,
    workspace_id: Uuid,
    id: Uuid,
) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE yomi.invitations SET revoked_at = now()
         WHERE id = $1 AND workspace_id = $2 AND accepted_at IS NULL AND revoked_at IS NULL",
    )
    .bind(id)
    .bind(workspace_id)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// ある人が出した、ワークスペースの未使用の招待を失効させる（管理者でなくなったとき）。
pub async fn revoke_issued_by<'e>(
    executor: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.invitations SET revoked_at = now()
         WHERE workspace_id = $1 AND invited_by = $2 AND accepted_at IS NULL AND revoked_at IS NULL",
    )
    .bind(workspace_id)
    .bind(user_id)
    .execute(executor)
    .await?;
    Ok(())
}

/// ある人が出した招待と、その人宛の招待を失効させる（所属から外したとき。戻って来られないように）。
pub async fn revoke_involving<'e>(
    executor: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.invitations SET revoked_at = now()
         WHERE workspace_id = $1 AND accepted_at IS NULL AND revoked_at IS NULL
           AND (invited_by = $2 OR email = (SELECT email FROM yomi.users WHERE id = $2))",
    )
    .bind(workspace_id)
    .bind(user_id)
    .execute(executor)
    .await?;
    Ok(())
}

/// 組織の中で、ある人が出した招待と、その人宛の招待をすべて失効させる（組織から外したとき）。
pub async fn revoke_involving_in_organization<'e>(
    executor: impl PgExecutor<'e>,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.invitations SET revoked_at = now()
         WHERE organization_id = $1 AND accepted_at IS NULL AND revoked_at IS NULL
           AND (invited_by = $2 OR email = (SELECT email FROM yomi.users WHERE id = $2))",
    )
    .bind(organization_id)
    .bind(user_id)
    .execute(executor)
    .await?;
    Ok(())
}

/// 招待のリンク。トークンはURLのフラグメントに入れ、サーバーやプロキシのアクセスログに残りにくくする。
/// 組織に接続先（IdP）があれば、その組織の短い名前も渡す。画面が、組織の入口で承諾するボタンを出すため（2026-12-16）。
pub fn link(public_url: &str, token: &str, organization_slug: Option<&str>) -> String {
    // 短い名前は a-z・0-9・ハイフンだけなので、そのままつなげられる（`organizations::valid_slug`）
    let organization = organization_slug
        .map(|slug| format!("&org={slug}"))
        .unwrap_or_default();
    format!(
        "{}/admin/invitations/accept#token={token}{organization}",
        public_url.trim_end_matches('/')
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_use_the_public_url() {
        assert_eq!(
            link("https://yomi.example.com/", "abc", None),
            "https://yomi.example.com/admin/invitations/accept#token=abc"
        );
        assert_eq!(
            link("https://yomi.example.com", "abc", Some("x-org")),
            "https://yomi.example.com/admin/invitations/accept#token=abc&org=x-org"
        );
    }
}
