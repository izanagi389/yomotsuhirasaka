//! 組織（11-permissions-and-audit.md「組織」）。ワークスペースの上に置く層。
//!
//! すべてのワークスペースは、どれか1つの組織に属する。ワークスペースの所属は組織の所属を前提にし、
//! DBの外部キーで守る（移行 0045）。そのため、ワークスペースに所属させる前に [`add_member`] を呼ぶ。

use anyhow::{Context, Result};
use sqlx::PgExecutor;
use uuid::Uuid;

/// 既定の組織のID。移行で作り、消せない（インスタンスのIdPのJITで作った利用者の所属先。Q13）。
pub async fn default_id(executor: impl PgExecutor<'_>) -> Result<Uuid> {
    sqlx::query_scalar("SELECT id FROM yomi.organizations WHERE is_default")
        .fetch_optional(executor)
        .await?
        .context("the default organization is missing")
}

/// 利用者を組織の所属者にする。既に所属していれば何もしない。
pub async fn add_member(
    executor: impl PgExecutor<'_>,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO yomi.organization_members (organization_id, user_id) VALUES ($1, $2)
         ON CONFLICT DO NOTHING",
    )
    .bind(organization_id)
    .bind(user_id)
    .execute(executor)
    .await?;
    Ok(())
}

/// 既定の組織に管理者がまだいなければ、この利用者を所属者かつ管理者にする。付けたら true。
/// 最初のサーバー管理者を既定の組織の管理者にするために使う（11-permissions-and-audit.md「組織とワークスペース」）。
pub async fn adopt_first_default_admin(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: Uuid,
) -> Result<bool> {
    // 同時に2人を作っても、両方が「管理者がいない」と見て管理者が2人にならないよう、トランザクションの間ロックする
    // （普段用のロールは組織の行を更新できないので、行のロックではなく助言ロックにする）
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('yomi:organizations:first-admin', 0))",
    )
    .execute(&mut **tx)
    .await?;
    let organization_id = default_id(&mut **tx).await?;
    let has_admin: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.organization_admins WHERE organization_id = $1)",
    )
    .bind(organization_id)
    .fetch_one(&mut **tx)
    .await?;
    if has_admin {
        return Ok(false);
    }
    add_member(&mut **tx, organization_id, user_id).await?;
    sqlx::query("INSERT INTO yomi.organization_admins (organization_id, user_id) VALUES ($1, $2)")
        .bind(organization_id)
        .bind(user_id)
        .execute(&mut **tx)
        .await?;
    Ok(true)
}
