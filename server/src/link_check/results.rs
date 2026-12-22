//! 記事ごとの見張りの結果と知らせ（「確認した」「対象から外す」）。ワークスペースのロールのトランザクションの中で呼ぶ。
//!
//! 結果は、使う瞬間に今の公開中の版のリンクと照合する（原則3）。直した版を公開したら、集め直しを待たずに知らせが消える。

use std::collections::HashMap;

use anyhow::{Context as _, Result};
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;

use super::links::{self, Link};
use super::store;
use crate::schema::manifest::Manifest;

/// 一時的な失敗が、これだけ続いたら知らせる。
const NOTIFY_TEMPORARY_AFTER: i32 = 3;

/// 記事のリンクの状態（`l` は `entry_links`、`c` は `link_checks`）。
const STATUS: &str = "CASE WHEN l.excluded THEN 'excluded'
     WHEN c.status = 'ok' AND c.content_changed_at > COALESCE(l.content_acknowledged_at, l.linked_at) THEN 'changed'
     ELSE c.status END";

/// 編集者に知らせるか（まだ「確認した」にしていない問題があるか）。
fn notified() -> String {
    format!(
        "CASE {STATUS} WHEN 'changed' THEN true
         WHEN 'broken' THEN l.acknowledged_at IS NULL OR l.acknowledged_at < c.status_since
         WHEN 'redirected' THEN l.acknowledged_at IS NULL OR l.acknowledged_at < c.status_since
         WHEN 'temporaryFailure' THEN c.failures >= {NOTIFY_TEMPORARY_AFTER}
             AND (l.acknowledged_at IS NULL OR l.acknowledged_at < c.status_since)
         ELSE false END"
    )
}

/// 今の問題の始まり（引用元の変化は見つけた時刻、ほかは今の状態になった時刻）。`confirm` で照らし合わせるので、丸めない。
fn since() -> String {
    format!(
        r#"to_char((CASE WHEN {STATUS} = 'changed' THEN c.content_changed_at ELSE c.status_since END)
                   AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#
    )
}

/// 記事のリンク1件の結果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkResult {
    pub url: String,
    pub status: String,
    /// 最後に確かめた時刻（まだなら null）。
    pub checked_at: Option<String>,
    /// 今の状態の始まり（「確認した」にそのまま送る）。
    pub since: Option<String>,
    /// まだ「確認した」にしていない問題がある。
    pub needs_attention: bool,
}

/// 知らせのあるリンク。
#[derive(Debug, Clone, Serialize)]
pub struct NoticedLink {
    pub url: String,
    pub status: String,
    pub since: String,
}

/// 知らせのある記事。
#[derive(Debug)]
pub struct Notice {
    pub entry_id: Uuid,
    /// いちばん古い問題の時刻。
    pub at: String,
    pub links: Vec<NoticedLink>,
}

/// 記事の、今の公開中の版と、そのリンク（公開中でなければ None）。
async fn current_links(
    conn: &mut PgConnection,
    manifest: &Manifest,
    entry_id: Uuid,
) -> Result<Option<(Uuid, Vec<Link>)>> {
    let Some((version, content_type, fields)) = store::published_of(conn, entry_id).await? else {
        return Ok(None);
    };
    let fields = serde_json::from_str(&fields).context("a published version is not JSON")?;
    let links = links::in_fields(
        manifest,
        &content_type,
        &fields,
        &links::OwnHosts::of(manifest),
    );
    Ok(Some((version, links)))
}

/// [`of_entry`] の行（URL、状態、知らせるか、状態の始まり、確かめた時刻）。
type ResultRow = (String, String, bool, Option<String>, Option<String>);

/// 記事の、今の公開中の版にあるリンクの結果。まだ集めていないリンクは、確かめを待っているものとして返す。
pub async fn of_entry(
    conn: &mut PgConnection,
    manifest: &Manifest,
    entry_id: Uuid,
) -> Result<Vec<LinkResult>> {
    let Some((_, links)) = current_links(conn, manifest, entry_id).await? else {
        return Ok(Vec::new());
    };
    let (notified, since) = (notified(), since());
    let known: Vec<ResultRow> = sqlx::query_as(crate::sql!(
        r#"SELECT c.url, {STATUS}, {notified}, {since},
                  to_char(c.checked_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
           FROM entry_links l JOIN link_checks c ON c.url_hash = l.url_hash WHERE l.entry_id = $1"#
    ))
    .bind(entry_id)
    .fetch_all(conn)
    .await?;
    let mut known: HashMap<String, LinkResult> = known
        .into_iter()
        .map(|(url, status, needs_attention, since, checked_at)| {
            let result = LinkResult {
                url: url.clone(),
                status,
                checked_at,
                since,
                needs_attention,
            };
            (url, result)
        })
        .collect();
    Ok(links
        .into_iter()
        .map(|link| {
            known.remove(&link.url).unwrap_or_else(|| LinkResult {
                status: if link.host.is_some() {
                    "pending"
                } else {
                    "notHttps"
                }
                .to_owned(),
                url: link.url,
                checked_at: None,
                since: None,
                needs_attention: false,
            })
        })
        .collect())
}

/// 知らせのある記事の一覧（「やること」）。公開のときにリンクを書き直すので、今の公開中の版のリンクだけを見る。
pub async fn notices(conn: &mut PgConnection) -> Result<Vec<Notice>> {
    let (visible, notified, since) = (store::visible(), notified(), since());
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(crate::sql!(
        "SELECT l.entry_id, c.url, {STATUS}, {since}
         FROM entry_links l JOIN link_checks c ON c.url_hash = l.url_hash
         JOIN entries e ON e.id = l.entry_id JOIN versions v ON v.id = e.published_version_id
         WHERE {visible} AND l.version_id = v.id AND {notified}
         ORDER BY l.entry_id, c.url"
    ))
    .fetch_all(conn)
    .await?;
    let mut out: Vec<Notice> = Vec::new();
    for (entry_id, url, status, since) in rows {
        let link = NoticedLink { url, status, since };
        match out.last_mut().filter(|n| n.entry_id == entry_id) {
            Some(notice) => {
                if link.since < notice.at {
                    notice.at.clone_from(&link.since);
                }
                notice.links.push(link);
            }
            None => out.push(Notice {
                entry_id,
                at: link.since.clone(),
                links: vec![link],
            }),
        }
    }
    Ok(out)
}

/// 記事があるか。公開・抹消・リンクの集め直しと入れ違わないように、記事をロックする（どれも記事が先、リンクが後）。
async fn lock_entry(conn: &mut PgConnection, entry_id: Uuid) -> Result<bool> {
    let found: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM entries WHERE id = $1 AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(entry_id)
    .fetch_optional(conn)
    .await?;
    Ok(found.is_some())
}

/// 「確認した」の結果。
#[derive(Debug, PartialEq, Eq)]
pub enum Confirmed {
    Done,
    NoEntry,
    /// 見ていた状態と違う（その間に確かめ直した、ほかの人が確認したなど）。
    Outdated,
}

/// 記事のリンクの知らせを「確認した」にする。`seen` と `seen_since` は、その人が見ていた状態と、その始まり。
pub async fn confirm(
    conn: &mut PgConnection,
    entry_id: Uuid,
    url: &str,
    seen: &str,
    seen_since: &str,
) -> Result<Confirmed> {
    if !lock_entry(conn, entry_id).await? {
        return Ok(Confirmed::NoEntry);
    }
    let hash = links::hash(url);
    // 書いている途中の結果を見ないまま確認済みにしないように、結果の行をロックしてから見る
    sqlx::query("SELECT 1 FROM link_checks WHERE url_hash = $1 FOR SHARE")
        .bind(&hash[..])
        .execute(&mut *conn)
        .await?;
    let (notified, since) = (notified(), since());
    let done = sqlx::query(crate::sql!(
        "UPDATE entry_links l SET
             acknowledged_at = CASE WHEN $3 = 'changed' THEN l.acknowledged_at ELSE clock_timestamp() END,
             content_acknowledged_at = CASE WHEN $3 = 'changed' THEN clock_timestamp() ELSE l.content_acknowledged_at END
         FROM link_checks c
         WHERE l.entry_id = $1 AND l.url_hash = $2 AND c.url_hash = l.url_hash
           AND {STATUS} = $3 AND {since} = $4 AND {notified}"
    ))
    .bind(entry_id)
    .bind(&hash[..])
    .bind(seen)
    .bind(seen_since)
    .execute(conn)
    .await?;
    Ok(if done.rows_affected() > 0 {
        Confirmed::Done
    } else {
        Confirmed::Outdated
    })
}

/// 記事のリンクを見張りの対象から外す・戻す。今の公開中の版にないリンクなら None、変わらなければ false。
pub async fn set_excluded(
    conn: &mut PgConnection,
    manifest: &Manifest,
    entry_id: Uuid,
    url: &str,
    excluded: bool,
) -> Result<Option<bool>> {
    if !lock_entry(conn, entry_id).await? {
        return Ok(None);
    }
    let Some((version, current)) = current_links(conn, manifest, entry_id).await? else {
        return Ok(None);
    };
    if !current.iter().any(|l| l.url == url) {
        return Ok(None);
    }
    // まだ集めていないリンクも外せるように、先にこの記事のリンクを書く
    store::replace_links(conn, &[(entry_id, version, current)]).await?;
    let changed = sqlx::query(
        "UPDATE entry_links SET excluded = $3
         WHERE entry_id = $1 AND url_hash = $2 AND excluded <> $3",
    )
    .bind(entry_id)
    .bind(&links::hash(url)[..])
    .bind(excluded)
    .execute(conn)
    .await?;
    Ok(Some(changed.rows_affected() > 0))
}
