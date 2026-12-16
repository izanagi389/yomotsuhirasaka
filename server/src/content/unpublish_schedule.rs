//! 公開の終了の予約（03-content-and-editing.md「公開の終了の予約」、INV-PUB-07）。ワークスペースのロールのトランザクションの中で呼ぶ。
//!
//! - 記事ごとに1つ。公開中の記事か、公開を予約した記事に付けられる。公開の予約の時刻より後でなければならない。
//! - 日時を過ぎた記事を見せないことは、読むたびに [`not_ended`] で照合して守る（原則3）。ジョブは、後から非公開にするだけ。
//! - 公開中でも公開の予約の待ちでもなくなったら取り消す（[`cancel_if_idle`]）。忘れていた予約で、後から公開した記事が
//!   急に消えるのを防ぐ。

use anyhow::Result;
use sqlx::PgConnection;
use uuid::Uuid;

/// 予約できる日時の上限（いまから、秒。5年）。
pub const MAX_AHEAD_SECONDS: i64 = 5 * 366 * 24 * 60 * 60;

/// 公開の終了の日時を過ぎていないことの条件。`alias`（コードに書いた定数だけ）は entries の別名。
/// 公開中の記事を外に見せる・外へ渡す問い合わせには、公開中の版があることと合わせて、必ず付ける。
pub fn not_ended(alias: &'static str) -> String {
    format!("({alias}.unpublish_at IS NULL OR {alias}.unpublish_at > now())")
}

/// 予約できなかった理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    NotFound,
    /// 公開中でなく、公開の予約もない。
    NotPublished,
    /// 公開の予約の時刻と同じか、それより前。
    BeforePublish,
}

/// 記事の行をロックする（削除済みか、なければ false）。公開の予約と終了の予約を一緒に見て決める操作は、`schedules` に
/// 触れる前に呼ぶ。同時の操作が互いの変更を見落とさず、ロックの順（entries → schedules）もそろう。
pub async fn lock(conn: &mut PgConnection, entry_id: Uuid) -> Result<bool> {
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM entries WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(entry_id)
    .fetch_optional(conn)
    .await?;
    Ok(found.is_some())
}

/// 予約する（前の予約があれば置き換える）。日時の書き方と範囲は、呼び出し側で確かめておく。
///
/// 前の予約の日時を過ぎて、まだ非公開にしていない記事には予約できない（置き換えると、終わった記事がまた見える）。
/// ロックを待つ間に過ぎることもあるので、トランザクションの開始（`now()`）ではなく、いまの時刻と比べる。
pub async fn set(
    conn: &mut PgConnection,
    entry_id: Uuid,
    unpublish_at: &str,
) -> Result<Result<(), Refused>> {
    if !lock(conn, entry_id).await? {
        return Ok(Err(Refused::NotFound));
    }
    // 公開中か、終わっていないか、開いている公開の予約より後か（予約がなければ NULL）
    let (published, not_ended, after_publish): (bool, bool, Option<bool>) = sqlx::query_as(
        "SELECT e.published_version_id IS NOT NULL,
                e.unpublish_at IS NULL OR e.unpublish_at > clock_timestamp(),
                (SELECT s.publish_at < $2::timestamptz FROM schedules s
                 WHERE s.entry_id = e.id AND s.state = 'pending')
         FROM entries e WHERE e.id = $1",
    )
    .bind(entry_id)
    .bind(unpublish_at)
    .fetch_one(&mut *conn)
    .await?;
    if !not_ended || (!published && after_publish.is_none()) {
        return Ok(Err(Refused::NotPublished));
    }
    if after_publish == Some(false) {
        return Ok(Err(Refused::BeforePublish));
    }
    sqlx::query("UPDATE entries SET unpublish_at = $2::timestamptz WHERE id = $1")
        .bind(entry_id)
        .bind(unpublish_at)
        .execute(conn)
        .await?;
    Ok(Ok(()))
}

/// 予約を取り消す。予約がなければ false。日時を過ぎた予約は取り消せない（取り消すと、終わった記事がまた見える）。
pub async fn cancel(conn: &mut PgConnection, entry_id: Uuid) -> Result<bool> {
    if !lock(conn, entry_id).await? {
        return Ok(false);
    }
    let done = sqlx::query(
        "UPDATE entries SET unpublish_at = NULL WHERE id = $1 AND unpublish_at > clock_timestamp()",
    )
    .bind(entry_id)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 公開中でも公開の予約の待ちでもなくなった記事の予約を取り消す（非公開・削除・公開の予約の取り消しと失敗の後に、
/// 記事をロックしたまま呼ぶ）。まだ日時を過ぎていない予約を取り消したら true。
pub async fn cancel_if_idle(conn: &mut PgConnection, entry_id: Uuid) -> Result<bool> {
    let cancelled: Option<bool> = sqlx::query_scalar(
        "WITH idle AS (
           SELECT e.id, e.unpublish_at > now() AS open FROM entries e
           WHERE e.id = $1 AND e.unpublish_at IS NOT NULL AND e.published_version_id IS NULL
             AND NOT EXISTS (SELECT 1 FROM schedules s WHERE s.entry_id = e.id AND s.state = 'pending')
         )
         UPDATE entries SET unpublish_at = NULL FROM idle WHERE entries.id = idle.id RETURNING idle.open",
    )
    .bind(entry_id)
    .fetch_optional(conn)
    .await?;
    Ok(cancelled == Some(true))
}

/// 日時を過ぎた予約があれば、予約を消し、記事をロックしたまま true を返す。
pub async fn take_due(conn: &mut PgConnection, entry_id: Uuid) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE entries SET unpublish_at = NULL WHERE id = $1 AND deleted_at IS NULL AND unpublish_at <= now()",
    )
    .bind(entry_id)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 日時を過ぎた予約があるか（まだ非公開にしていない）。
pub async fn is_ended(conn: &mut PgConnection, entry_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM entries WHERE id = $1 AND deleted_at IS NULL AND unpublish_at <= now())",
    )
    .bind(entry_id)
    .fetch_one(conn)
    .await?)
}

/// 開いている公開の予約の時刻が、公開の終了の予約より前か（どちらかがなければ true）。公開の予約を作った後に確かめる。
pub async fn is_after_publish(conn: &mut PgConnection, entry_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM entries e JOIN schedules s ON s.entry_id = e.id AND s.state = 'pending'
                            WHERE e.id = $1 AND e.unpublish_at <= s.publish_at)",
    )
    .bind(entry_id)
    .fetch_one(conn)
    .await?)
}
