//! 組織のメディアの容量の上限（11-permissions-and-audit.md「組織の上限と予算」、2026-12-12 の持ち主の判断）。
//!
//! - メディアの記録はワークスペースのスキーマにあり、ほかのワークスペースの分は読めない。組織の合計は、共通のスキーマの控え
//!   （`yomi.workspace_media_usage`）を足して出す。
//! - 控えは、メディアの記録を変えるトランザクションの中で、記録から数え直して書く（差を足し引きしないので、ずれが残らない）。
//! - 数え方はワークスペースの上限と同じ（削除したものは、ファイルの削除を待っていても数えない）。

use anyhow::Result;
use sqlx::{PgExecutor, Postgres, Transaction};
use uuid::Uuid;

use super::store;
use crate::workspace_db::{self, WorkspaceDb};

/// ワークスペースの組織の容量に、あと `adding` バイト入るか（上限がなければ、いつも入る）。
pub async fn fits_organization(
    executor: impl PgExecutor<'_>,
    workspace_id: Uuid,
    adding: i64,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT o.media_bytes IS NULL OR o.media_bytes >= $2 + (
             SELECT COALESCE(sum(u.bytes), 0)
             FROM yomi.workspace_media_usage u JOIN yomi.workspaces s ON s.id = u.workspace_id
             WHERE s.organization_id = o.id)
         FROM yomi.workspaces w JOIN yomi.organizations o ON o.id = w.organization_id
         WHERE w.id = $1",
    )
    .bind(workspace_id)
    .bind(adding)
    .fetch_one(executor)
    .await?)
}

/// ワークスペースの組織の、容量の合計の上限（None は上限なし）。
pub async fn cap_of_workspace(
    executor: impl PgExecutor<'_>,
    workspace_id: Uuid,
) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT o.media_bytes FROM yomi.workspaces w
         JOIN yomi.organizations o ON o.id = w.organization_id WHERE w.id = $1",
    )
    .bind(workspace_id)
    .fetch_one(executor)
    .await?)
}

/// 組織の容量に `adding` バイトを加えてよいかを、記録するトランザクションの中で確かめる。組織のほかのアップロードの記録を、
/// このトランザクションの終わりまで待たせる（同時にアップロードしても上限を超えないため）。上限のない組織でも待たせるのは、
/// 上限を決めた瞬間に記録の途中だったアップロードを、数え漏らさないため。
pub async fn reserve_in_organization(
    tx: &mut Transaction<'_, Postgres>,
    db: &WorkspaceDb,
    adding: i64,
) -> Result<bool> {
    workspace_db::leave_role(tx).await?;
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('yomi:organization-media:' || organization_id::text, 0))
         FROM yomi.workspaces WHERE id = $1",
    )
    .bind(db.workspace_id)
    .execute(&mut **tx)
    .await?;
    // ロックを待った後の文で数える（待っている間に確定したアップロードを含めるため）
    let fits = fits_organization(&mut **tx, db.workspace_id, adding).await?;
    workspace_db::enter_role(tx, db).await?;
    Ok(fits)
}

/// ワークスペースの使っている容量を数え直して、控えに書く。メディアを記録した・削除の印を付けたトランザクションの中で、
/// その後に呼ぶ。控えの行を先に締めてから数えるので、同時の変更があっても、最後に確定した控えは記録と一致する。
pub async fn record(tx: &mut Transaction<'_, Postgres>, db: &WorkspaceDb) -> Result<()> {
    workspace_db::leave_role(tx).await?;
    sqlx::query(
        "INSERT INTO yomi.workspace_media_usage (workspace_id) VALUES ($1)
         ON CONFLICT (workspace_id) DO UPDATE SET bytes = yomi.workspace_media_usage.bytes",
    )
    .bind(db.workspace_id)
    .execute(&mut **tx)
    .await?;
    workspace_db::enter_role(tx, db).await?;
    let used = store::used_bytes(tx).await?;
    workspace_db::leave_role(tx).await?;
    sqlx::query("UPDATE yomi.workspace_media_usage SET bytes = $2 WHERE workspace_id = $1")
        .bind(db.workspace_id)
        .bind(used)
        .execute(&mut **tx)
        .await?;
    workspace_db::enter_role(tx, db).await
}

/// 組織の使っている容量の合計。
pub async fn of_organization(executor: impl PgExecutor<'_>, organization_id: Uuid) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(sum(u.bytes), 0)::bigint
         FROM yomi.workspace_media_usage u JOIN yomi.workspaces w ON w.id = u.workspace_id
         WHERE w.organization_id = $1",
    )
    .bind(organization_id)
    .fetch_one(executor)
    .await?)
}
