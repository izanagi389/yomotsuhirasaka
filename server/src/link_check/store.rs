//! ワークスペースのスキーマの、見張るリンクと結果の読み書き。ワークスペースのロールのトランザクションの中で呼ぶ。

use std::collections::BTreeMap;

use anyhow::Result;
use sqlx::PgConnection;
use uuid::Uuid;

use super::judge::{Failure, Memory, Status};
use super::links::Link;
use crate::content::unpublish_schedule::not_ended;

/// 1回に確かめる URL の数の上限（残りは次の回）。
const MAX_PER_RUN: i64 = 2_000;

/// 公開中の版（記事、版、コンテンツタイプ、フィールド）。
pub type Published = (Uuid, Uuid, String, String);

/// 見せてよい公開中の版があることの条件（`e` は entries、`v` は公開中の版）。
pub(super) fn visible() -> String {
    format!(
        "e.deleted_at IS NULL AND v.erased_at IS NULL AND {}",
        not_ended("e")
    )
}

/// 公開中の版を、記事の ID の順に `after` の次から `limit` 件。
/// リンクを書き終えるまで抹消・非公開と入れ違わないように、記事と版をロックする（抹消と同じ、記事・版・リンクの順）。
pub async fn published(
    conn: &mut PgConnection,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Published>> {
    let visible = visible();
    Ok(sqlx::query_as(crate::sql!(
        "SELECT e.id, v.id, e.content_type, v.fields::text
         FROM entries e JOIN versions v ON v.id = e.published_version_id
         WHERE {visible} AND v.fields IS NOT NULL AND ($1::uuid IS NULL OR e.id > $1)
         ORDER BY e.id LIMIT $2
         FOR NO KEY UPDATE OF e FOR SHARE OF v"
    ))
    .bind(after)
    .bind(limit)
    .fetch_all(conn)
    .await?)
}

/// 記事の、見せてよい公開中の版（版、コンテンツタイプ、フィールド）。ロックしない。
pub(super) async fn published_of(
    conn: &mut PgConnection,
    entry_id: Uuid,
) -> Result<Option<(Uuid, String, String)>> {
    let visible = visible();
    Ok(sqlx::query_as(crate::sql!(
        "SELECT v.id, e.content_type, v.fields::text
         FROM entries e JOIN versions v ON v.id = e.published_version_id
         WHERE {visible} AND v.fields IS NOT NULL AND e.id = $1"
    ))
    .bind(entry_id)
    .fetch_optional(conn)
    .await?)
}

/// 記事の公開中の版のリンクを書き直す（続けてあるリンクの「確認した」と「外した」は残す）。
/// 呼ぶ側が、先に記事の行をロックしておく（同じ記事の書き込みどうしが入れ違わないように）。
pub async fn replace_links(
    conn: &mut PgConnection,
    entries: &[(Uuid, Uuid, Vec<Link>)],
) -> Result<()> {
    let ids: Vec<Uuid> = entries.iter().map(|(entry, ..)| *entry).collect();
    let (mut link_entries, mut link_versions, mut hashes) = (Vec::new(), Vec::new(), Vec::new());
    let mut unique = BTreeMap::new();
    for (entry, version, links) in entries {
        for link in links {
            let hash = link.hash().to_vec();
            unique.insert(hash.clone(), link);
            link_entries.push(*entry);
            link_versions.push(*version);
            hashes.push(hash);
        }
    }
    // 既にある行も（値を変えずに）更新してロックし、同時の抹消に消されないようにする
    sqlx::query(
        "INSERT INTO link_checks (url_hash, url, host, status)
         SELECT h, u, o, CASE WHEN o IS NULL THEN 'notHttps' ELSE 'pending' END
         FROM UNNEST($1::bytea[], $2::text[], $3::text[]) AS t (h, u, o) ORDER BY h
         ON CONFLICT (url_hash) DO UPDATE SET url = EXCLUDED.url",
    )
    .bind(unique.keys().collect::<Vec<_>>())
    .bind(unique.values().map(|l| l.url.as_str()).collect::<Vec<_>>())
    .bind(
        unique
            .values()
            .map(|l| l.host.as_deref())
            .collect::<Vec<_>>(),
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM entry_links l WHERE entry_id = ANY ($1) AND NOT EXISTS (
             SELECT 1 FROM UNNEST($2::uuid[], $3::bytea[]) AS t (e, h)
             WHERE t.e = l.entry_id AND t.h = l.url_hash)",
    )
    .bind(&ids)
    .bind(&link_entries)
    .bind(&hashes)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO entry_links (entry_id, version_id, url_hash)
         SELECT * FROM UNNEST($1::uuid[], $2::uuid[], $3::bytea[])
         ON CONFLICT (entry_id, url_hash) DO UPDATE SET version_id = EXCLUDED.version_id",
    )
    .bind(&link_entries)
    .bind(&link_versions)
    .bind(&hashes)
    .execute(conn)
    .await?;
    Ok(())
}

/// どの記事にもなくなった URL を消し、この回に確かめる URL に印を付ける。
/// 非公開にした記事のリンクは、公開し直したときに「外した」を引き継げるように残す（抹消したときに消す）。
pub async fn begin_run(conn: &mut PgConnection) -> Result<()> {
    let visible = visible();
    // 抹消と行のロックの順をそろえて、デッドロックを避ける
    sqlx::query("SELECT 1 FROM link_checks ORDER BY url_hash FOR UPDATE")
        .execute(&mut *conn)
        .await?;
    forget_unlinked(conn).await?;
    sqlx::query(crate::sql!(
        "UPDATE link_checks c SET due = true FROM (
             SELECT url_hash FROM link_checks k
             WHERE host IS NOT NULL AND EXISTS (
                 SELECT 1 FROM entry_links l JOIN entries e ON e.id = l.entry_id
                 JOIN versions v ON v.id = e.published_version_id
                 WHERE l.url_hash = k.url_hash AND NOT l.excluded AND {visible})
             ORDER BY checked_at NULLS FIRST, url_hash LIMIT $1) d
         WHERE c.url_hash = d.url_hash AND NOT c.due"
    ))
    .bind(MAX_PER_RUN)
    .execute(conn)
    .await?;
    Ok(())
}

/// どの記事にもなくなった URL を消す。
async fn forget_unlinked(conn: &mut PgConnection) -> Result<()> {
    let unlinked: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT url_hash FROM link_checks c
         WHERE NOT EXISTS (SELECT 1 FROM entry_links l WHERE l.url_hash = c.url_hash)
         ORDER BY url_hash FOR UPDATE",
    )
    .fetch_all(&mut *conn)
    .await?;
    // ロックを待っている間に別の記事のリンクが加わっていれば消さないように、新しい文で確かめ直す
    sqlx::query(
        "DELETE FROM link_checks c WHERE url_hash = ANY ($1)
         AND NOT EXISTS (SELECT 1 FROM entry_links l WHERE l.url_hash = c.url_hash)",
    )
    .bind(&unlinked)
    .execute(conn)
    .await?;
    Ok(())
}

/// 本文を消した記事（`version_id` があればその版だけ）のリンクを忘れる。URL は本文の一部なので、本文と一緒に消す（Q134）。
pub async fn forget_entry(
    conn: &mut PgConnection,
    entry_id: Uuid,
    version_id: Option<Uuid>,
) -> Result<()> {
    sqlx::query(
        "DELETE FROM entry_links WHERE entry_id = $1 AND ($2::uuid IS NULL OR version_id = $2)",
    )
    .bind(entry_id)
    .bind(version_id)
    .execute(&mut *conn)
    .await?;
    // 新しい版の収集で既に外れた URL も残さないように、消したリンクがなくても調べる
    forget_unlinked(conn).await
}

/// この回にまだ確かめていない URL を、ホストごとに1つずつ、最大 `limit` 件。
pub async fn due(conn: &mut PgConnection, limit: i64) -> Result<Vec<(Vec<u8>, String)>> {
    // 間隔の空いていないホストばかりが選ばれ続けないように、ホストを無作為に選ぶ
    Ok(sqlx::query_as(
        "SELECT url_hash, url FROM (
             SELECT DISTINCT ON (host) host, url_hash, url FROM link_checks WHERE due
             ORDER BY host, checked_at NULLS FIRST, url_hash) d
         ORDER BY random() LIMIT $1",
    )
    .bind(limit)
    .fetch_all(conn)
    .await?)
}

/// 送る直前の照合: この URL が今も、見せてよい公開中の版にあり、見張りの対象から外されていないか。なければ、この回では確かめない。
pub async fn still_linked(conn: &mut PgConnection, url_hash: &[u8]) -> Result<bool> {
    let visible = visible();
    let linked: bool = sqlx::query_scalar(crate::sql!(
        "SELECT EXISTS (
             SELECT 1 FROM entry_links l JOIN entries e ON e.id = l.entry_id
             JOIN versions v ON v.id = e.published_version_id
             WHERE l.url_hash = $1 AND l.version_id = v.id AND NOT l.excluded AND {visible})"
    ))
    .bind(url_hash)
    .fetch_one(&mut *conn)
    .await?;
    if !linked {
        skip(conn, url_hash).await?;
    }
    Ok(linked)
}

/// この回では確かめないことにする（次の回にまた選ばれる）。
pub async fn skip(conn: &mut PgConnection, url_hash: &[u8]) -> Result<()> {
    sqlx::query("UPDATE link_checks SET due = false WHERE url_hash = $1")
        .bind(url_hash)
        .execute(conn)
        .await?;
    Ok(())
}

/// [`memories`] の行（URL のハッシュ、続いた回数、失敗の種類、テキストのハッシュ）。
type MemoryRow = (Vec<u8>, i32, Option<String>, Option<Vec<u8>>);

/// 前の回までの覚え。`whole_host` なら、同じホストの、この回にまだ確かめていない URL の分も返す。
/// 確かめている間に消えていれば含まない。
pub async fn memories(
    conn: &mut PgConnection,
    url_hash: &[u8],
    whole_host: bool,
) -> Result<Vec<(Vec<u8>, Memory)>> {
    let rows: Vec<MemoryRow> = sqlx::query_as(
        "SELECT url_hash, failures, failure_kind, content_hash FROM link_checks
         WHERE url_hash = $1
            OR ($2 AND due AND host = (SELECT host FROM link_checks WHERE url_hash = $1))
         ORDER BY url_hash FOR UPDATE",
    )
    .bind(url_hash)
    .bind(whole_host)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(url_hash, failures, kind, hash)| {
            let failing = kind
                .as_deref()
                .and_then(Failure::parse)
                .map(|k| (k, failures));
            let content_hash = hash.and_then(|h| h.try_into().ok());
            (
                url_hash,
                Memory {
                    failing,
                    content_hash,
                    content_changed: false,
                },
            )
        })
        .collect())
}

/// 結果を書き、この回の印を外す。
pub async fn record(conn: &mut PgConnection, results: &[(Vec<u8>, Status, Memory)]) -> Result<()> {
    sqlx::query(
        "UPDATE link_checks c SET status = r.status, checked_at = clock_timestamp(), due = false,
             failures = r.failures, failure_kind = r.failure_kind,
             content_hash = r.content_hash,
             status_since = CASE WHEN c.status <> r.status THEN clock_timestamp() ELSE c.status_since END,
             content_changed_at = CASE WHEN r.content_changed THEN clock_timestamp() ELSE c.content_changed_at END
         FROM UNNEST($1::bytea[], $2::text[], $3::integer[], $4::text[], $5::bytea[], $6::boolean[])
              AS r (url_hash, status, failures, failure_kind, content_hash, content_changed)
         WHERE c.url_hash = r.url_hash",
    )
    .bind(results.iter().map(|(h, ..)| h).collect::<Vec<_>>())
    .bind(
        results
            .iter()
            .map(|(_, s, _)| s.as_str())
            .collect::<Vec<_>>(),
    )
    .bind(
        results
            .iter()
            .map(|(_, _, m)| m.failing.map_or(0, |(_, n)| n))
            .collect::<Vec<_>>(),
    )
    .bind(
        results
            .iter()
            .map(|(_, _, m)| m.failing.map(|(k, _)| k.as_str()))
            .collect::<Vec<_>>(),
    )
    .bind(
        results
            .iter()
            .map(|(_, _, m)| m.content_hash.map(|h| h.to_vec()))
            .collect::<Vec<_>>(),
    )
    .bind(
        results
            .iter()
            .map(|(_, _, m)| m.content_changed)
            .collect::<Vec<_>>(),
    )
    .execute(conn)
    .await?;
    Ok(())
}
