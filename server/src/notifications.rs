//! 管理者への通知の一覧と「確認した」の記録（13-security.md「管理者への通知」、計画の15番）。
//! 通知は、知らせる印（`audit_log.notify`）の付いた監査ログの記録。直近7日の分を、まだ確認していない人に見せる。
//!
//! 範囲（`audit::Scope`）ごとに見せるもの:
//! - ワークスペース: そのワークスペースの記録
//! - 組織: その組織の単位の記録（組織の操作と、組織の所属者に関する急増。ワークスペースの記録は含めない）。
//!   ほかの組織やインスタンス全体の事象は含めない（INV-ORG-09）
//! - インスタンス: ワークスペースに属さない記録（サーバー管理者だけ。INV-AUD-08）。組織の単位の記録も含める
//!   （サーバー管理者はすべての組織を見られる。インスタンスの監査ログと同じ範囲）

use anyhow::Result;
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit::{self, Entry, Scope};

/// 見せる期間（日）。
pub const DAYS: i32 = 7;
/// 1回に見せる件数の上限。
const LIMIT: i64 = 100;

/// 範囲の条件（$1 が範囲のID。インスタンスでは NULL）。範囲ごとに固定の文にする。
fn in_scope(scope: Scope) -> (&'static str, Option<Uuid>) {
    match scope {
        Scope::Workspace(id) => ("a.workspace_id = $1", Some(id)),
        Scope::Organization(id) => (
            "a.organization_id = $1 AND a.workspace_id IS NULL",
            Some(id),
        ),
        Scope::Instance => ("a.workspace_id IS NULL AND $1::uuid IS NULL", None),
    }
}

/// まだ確認していない通知（古い順）。
pub async fn unread(pool: &PgPool, scope: Scope, user: Uuid) -> Result<Vec<Entry>> {
    let (condition, id) = in_scope(scope);
    let rows: Vec<audit::Row> = sqlx::query_as(crate::sql!(
        "SELECT {}
         FROM yomi.audit_log a
         WHERE a.notify AND {condition}
           AND a.created_at > now() - make_interval(days => $2)
           AND NOT EXISTS (SELECT 1 FROM yomi.notification_reads r WHERE r.user_id = $3 AND r.audit_id = a.id)
         ORDER BY a.created_at, a.id
         LIMIT $4",
        audit::COLUMNS
    ))
    .bind(id)
    .bind(DAYS)
    .bind(user)
    .bind(LIMIT)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(audit::entry).collect())
}

/// 確認したことを記録する（その範囲の通知でなければ false）。
pub async fn mark_read(pool: &PgPool, scope: Scope, user: Uuid, audit_id: Uuid) -> Result<bool> {
    let (condition, id) = in_scope(scope);
    let ok: bool = sqlx::query_scalar(crate::sql!(
        "SELECT EXISTS (SELECT 1 FROM yomi.audit_log a WHERE {condition} AND a.id = $2 AND a.notify)"
    ))
    .bind(id)
    .bind(audit_id)
    .fetch_one(pool)
    .await?;
    if !ok {
        return Ok(false);
    }
    sqlx::query("INSERT INTO yomi.notification_reads (user_id, audit_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(user)
        .bind(audit_id)
        .execute(pool)
        .await?;
    Ok(true)
}

/// 見せる期間を十分に過ぎた「確認した」の記録を消す。
pub async fn sweep(pool: &PgPool) -> Result<()> {
    sqlx::query(
        "DELETE FROM yomi.notification_reads WHERE read_at < now() - make_interval(days => $1)",
    )
    .bind(DAYS * 2)
    .execute(pool)
    .await?;
    Ok(())
}
