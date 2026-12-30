//! SSO必須の例外（13-security.md「OIDC/SSO」の「SSO必須」、INV-ORG-14・16、2026-12-28）。
//!
//! - 組織の接続先にアカウントのない人（外部の協力者など）を、期限を付けて1人ずつ指定する。
//! - 指定されただけでは届かない。CMS側のパスキーで確かめたセッションと、指定された後にそこから発行した個人トークンだけが届く。
//!   照合は `sso_required::closed_to` で、リクエストのたびに行う。
//! - 組織に招待するときにも指定できる（[`apply_invitation`]）。承諾して所属したときから例外になる。
//! - 指定・延長・取り消しは組織の監査ログに残し、組織の管理者に知らせる。

use anyhow::Result;
use serde::Serialize;
use serde_json::json;
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use crate::audit::{self, action};
use crate::auth::personal_tokens::{self, ExpiryError};
use crate::auth::session::{self, Current};

/// 指定のときに画面が示す、既定の期限（日）。
pub const DEFAULT_DAYS: i32 = 90;
/// 最長の期限（日）。延長でも、延長した時点からこの日数を超えられない。
pub const MAX_DAYS: i32 = 365;

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;

/// 期限内の例外。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exemption {
    pub user_id: Uuid,
    pub email: String,
    pub display_name: Option<String>,
    /// CMS側のパスキーを登録しているか（なければ、登録するまで届かない）。
    pub has_passkey: bool,
    pub designated_at: String,
    /// 最後に決めた人（指定・延長・短縮した人か、例外に指定して招待した人）。記録がなければ None。
    /// 所属者でないサーバー管理者のこともあるので、メールアドレスは返さない（INV-TEN-04 と同じ考え方）。
    pub designated_by: Option<Uuid>,
    pub expires_at: String,
}

type ExemptionRow = (
    Uuid,
    String,
    Option<String>,
    bool,
    String,
    Option<Uuid>,
    String,
);

/// 組織の、期限内の例外の一覧（期限の近い順）。
pub async fn list(executor: impl PgExecutor<'_>, organization: Uuid) -> Result<Vec<Exemption>> {
    let rows: Vec<ExemptionRow> = sqlx::query_as(crate::sql!(
        "SELECT e.user_id, u.email, u.display_name,
                EXISTS (SELECT 1 FROM yomi.passkeys pk WHERE pk.user_id = u.id),
                to_char(e.designated_at AT TIME ZONE 'UTC', {RFC3339}), e.designated_by,
                to_char(e.expires_at AT TIME ZONE 'UTC', {RFC3339})
         FROM yomi.sso_exemptions e JOIN yomi.users u ON u.id = e.user_id
         WHERE e.organization_id = $1 AND e.expires_at > now()
         ORDER BY e.expires_at, e.user_id"
    ))
    .bind(organization)
    .fetch_all(executor)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                user_id,
                email,
                display_name,
                has_passkey,
                designated_at,
                designated_by,
                expires_at,
            )| Exemption {
                user_id,
                email,
                display_name,
                has_passkey,
                designated_at,
                designated_by,
                expires_at,
            },
        )
        .collect())
}

/// 指定を断った理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// 自分自身は指定できない。組織を離れる管理者が、接続先のアカウントを止められた後も届くようにするのを防ぐ
    /// （2026-12-28、持ち主の判断）。
    Oneself,
    /// その組織の所属者ではない。
    NotMember,
    Expiry(ExpiryError),
    /// 操作する人のセッションが、操作の途中で失効した（組織から外されたときなど）。
    SessionEnded,
}

/// 例外に指定する。期限内の指定があれば、期限と決めた人だけを変える（延長と短縮）。`expires_at` は RFC 3339 の時刻。
pub async fn set(
    pool: &PgPool,
    organization: Uuid,
    user: Uuid,
    expires_at: &str,
    actor: &Current,
) -> Result<Result<(), Rejected>> {
    if user == actor.user_id {
        return Ok(Err(Rejected::Oneself));
    }
    let mut tx = pool.begin().await?;
    if let Err(e) = personal_tokens::check_expiry(&mut *tx, expires_at, MAX_DAYS).await? {
        return Ok(Err(Rejected::Expiry(e)));
    }
    // 所属しているかは外部キーで確かめる（組織から外す操作と同時でも、外れた人の指定を残さない）
    let written = sqlx::query(
        "INSERT INTO yomi.sso_exemptions AS e (organization_id, user_id, designated_at, expires_at, designated_by)
         VALUES ($1, $2, clock_timestamp(), $3::timestamptz, $4)
         ON CONFLICT (organization_id, user_id) DO UPDATE SET
             designated_by = EXCLUDED.designated_by,
             expires_at = EXCLUDED.expires_at,
             designated_at = CASE WHEN e.expires_at > clock_timestamp() THEN e.designated_at
                                  ELSE EXCLUDED.designated_at END",
    )
    .bind(organization)
    .bind(user)
    .bind(expires_at)
    .bind(actor.user_id)
    .execute(&mut *tx)
    .await;
    match written {
        Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => {
            return Ok(Err(Rejected::NotMember));
        }
        written => written?,
    };
    audit::record_in_organization(
        &mut *tx,
        organization,
        Some(actor.user_id),
        action::SSO_EXEMPTION_SET,
        &[organization, user],
        true,
        Some(&json!({ "expiresAt": expires_at })),
    )
    .await?;
    if !session::lock_active(&mut *tx, actor.id).await? {
        return Ok(Err(Rejected::SessionEnded));
    }
    tx.commit().await?;
    Ok(Ok(()))
}

/// 例外に指定する招待を出してよいかを確かめる（自分宛ではないことと、期限）。
pub async fn check_invitation(
    executor: impl PgExecutor<'_>,
    email: &str,
    expires_at: &str,
    actor: &Current,
) -> Result<Result<(), Rejected>> {
    if email == actor.email {
        return Ok(Err(Rejected::Oneself));
    }
    Ok(
        personal_tokens::check_expiry(executor, expires_at, MAX_DAYS)
            .await?
            .map_err(Rejected::Expiry),
    )
}

/// 例外に指定した招待を承諾して所属した人を、招待で決めた期限までの例外にする。指定した人は、招待した人として残す。
pub async fn apply_invitation(conn: &mut PgConnection, invitation: Uuid, user: Uuid) -> Result<()> {
    let (organization, invited_by, expires_at): (Uuid, Option<Uuid>, String) =
        sqlx::query_as(crate::sql!(
            "WITH designated AS (
                 INSERT INTO yomi.sso_exemptions (organization_id, user_id, designated_at, expires_at, designated_by)
                 SELECT organization_id, $2, clock_timestamp(), sso_exempt_until, invited_by
                 FROM yomi.invitations WHERE id = $1
                 RETURNING organization_id, expires_at, designated_by
             )
             SELECT organization_id, designated_by, to_char(expires_at AT TIME ZONE 'UTC', {RFC3339})
             FROM designated"
        ))
        .bind(invitation)
        .bind(user)
        .fetch_one(&mut *conn)
        .await?;
    audit::record_in_organization(
        conn,
        organization,
        invited_by,
        action::SSO_EXEMPTION_SET,
        &[organization, user, invitation],
        true,
        Some(&json!({ "expiresAt": expires_at })),
    )
    .await
}

/// 指定を取り消す。期限内の指定がなければ false。
pub async fn remove(pool: &PgPool, organization: Uuid, user: Uuid, actor: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let done = sqlx::query(
        "DELETE FROM yomi.sso_exemptions
         WHERE organization_id = $1 AND user_id = $2 AND expires_at > now()",
    )
    .bind(organization)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() != 1 {
        return Ok(false);
    }
    audit::record_in_organization(
        &mut *tx,
        organization,
        Some(actor),
        action::SSO_EXEMPTION_REMOVED,
        &[organization, user],
        true,
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}
