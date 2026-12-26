//! テンプレートの切り替えとデプロイで消した値を、公開した内容から作ったデータにも残さない（原則3）。
//!
//! どちらでも版の ID が変わらないので、版の ID で照合しているデータ（検索用のチャンク、回答キャッシュなど）は、
//! ここで明示的に無効にする。

use anyhow::Result;
use sqlx::PgConnection;
use uuid::Uuid;

use super::manifest::Manifest;
use crate::content::restore;
use crate::link_check::links;
use crate::workspace_db::WorkspaceDb;

/// リンクを確かめ直すときに、1回に読む版の数。
const LINK_BATCH: i64 = 200;

/// 版を書き換える前に、ワークスペースの公開と記事の操作を、トランザクションの終わりまで待たせる。
/// 署名の鍵は、先に [`crate::signing::ensure`] で作っておく。
pub(super) async fn lock_entries(conn: &mut PgConnection, workspace_id: Uuid) -> Result<()> {
    // 動いている公開（予約の時刻の公開を含む）が終わるのを待つ。ワークスペースの行より先に取る（公開と同じ順）
    crate::signing::block_publishing(conn, workspace_id).await?;
    // 記事は、ほかの操作（予約の取り消し、下書きの保存など）と同じく、予約と下書きの表より先にロックする
    let schema = WorkspaceDb::names_for(workspace_id).schema;
    sqlx::query(crate::sql!(
        "SELECT id FROM {schema}.entries ORDER BY id FOR UPDATE"
    ))
    .execute(conn)
    .await?;
    Ok(())
}

/// なくなるコンテンツタイプの予約を取り消し、記事を中身ごと消す（復元できない）。表を消す前に呼ぶ。
pub(super) async fn purge_type(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    content_type: &str,
) -> Result<()> {
    cancel_scheduled(conn, db, content_type).await?;
    purge_entries(conn, db, content_type).await
}

/// なくなるコンテンツタイプの記事の予約を取り消し、予約版の中身を消す（記事を削除したときと同じ）。
async fn cancel_scheduled(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    content_type: &str,
) -> Result<()> {
    let schema = &db.schema;
    sqlx::query(crate::sql!(
        "UPDATE {schema}.schedules s SET state = 'cancelled', reason = $2, prepared = NULL, closed_at = now()
         WHERE s.state = 'pending'
           AND s.entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = $1)"
    ))
    .bind(content_type)
    .bind(crate::content::scheduling::Reason::Deleted.as_str())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// 書き換えて値の変わった版の署名を消す。署名した内容（配信APIがそのまま返す）に、消した値や古い名前を残さないため。
/// 公開中の版には、裏の処理が新しい値で署名し直す（`signing_backfill`）。値の変わらない版の署名は残す。
/// コンテンツタイプの名前は変わる前のもの。
pub(super) async fn clear_outdated_signatures(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    content_type: &str,
) -> Result<()> {
    let schema = &db.schema;
    sqlx::query(crate::sql!(
        "UPDATE {schema}.versions v SET signing_key_id = NULL, signature = NULL, signed_content = NULL
         WHERE v.signed_content IS NOT NULL
           AND v.signed_content::jsonb -> 'fields' IS DISTINCT FROM v.fields
           AND v.entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = $1)"
    ))
    .bind(content_type)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// なくなるコンテンツタイプの記事を削除し、版の中身と、本文から作ったデータも消す。
/// 下書きは表ごと消えるので、復元できる期間を過ぎた記事と同じ状態（`purged_at`）にして、復元の対象から外す。
/// 記事の行・URLの変更履歴・版の番号とURL・訂正の記録は残す（原則8）。前から削除してあった記事も含む。
async fn purge_entries(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    content_type: &str,
) -> Result<()> {
    let schema = &db.schema;
    let entries: Vec<Uuid> = sqlx::query_scalar(crate::sql!(
        "UPDATE {schema}.entries
         SET published_version_id = NULL, deleted_at = COALESCE(deleted_at, now()), purged_at = now()
         WHERE content_type = $1 AND purged_at IS NULL RETURNING id"
    ))
    .bind(content_type)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query(crate::sql!(
        "UPDATE {schema}.versions
         SET fields = NULL, rendered = NULL, signing_key_id = NULL, signature = NULL, signed_content = NULL,
             erased_at = COALESCE(erased_at, now())
         WHERE entry_id = ANY($1)"
    ))
    .bind(&entries)
    .execute(&mut *conn)
    .await?;
    // リンクの URL は本文の一部。どの記事にもなくなった URL の行は、移行の終わりに消す（[`forget_lost_links`]）
    sqlx::query(crate::sql!(
        "DELETE FROM {schema}.entry_links WHERE entry_id = ANY($1)"
    ))
    .bind(&entries)
    .execute(&mut *conn)
    .await?;
    restore::delete_derived(conn, schema, &entries).await
}

/// 値の変わるコンテンツタイプ（`changed`。変わる前の名前）の、検索用のチャンクと記事のベクトルを使えなくし、回答キャッシュと
/// 編集者向けの支援の結果を消す。
pub(super) async fn invalidate_derived(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    changed: &[&str],
) -> Result<()> {
    let schema = &db.schema;
    if changed.is_empty() {
        return Ok(());
    }
    // 決め方の要約が空のチャンクは、どの検索にも出ず（`search::access`）、裏の処理が作り直す（`search::index`）。
    // 行を消すと、変わらない文の埋め込みまで一緒に消えて作り直しになり、LLM の費用がかかる
    sqlx::query(crate::sql!(
        "UPDATE {schema}.search_chunks SET fields_key = ''
         WHERE entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = ANY($1))"
    ))
    .bind(changed)
    .execute(&mut *conn)
    .await?;
    // 関連記事の一覧は、ベクトルを作り直すときに一緒に作り直す（`search::related::refresh`）
    sqlx::query(crate::sql!(
        "DELETE FROM {schema}.search_entry_vectors
         WHERE entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = ANY($1))"
    ))
    .bind(changed)
    .execute(&mut *conn)
    .await?;
    for statement in [
        crate::sql!("DELETE FROM {schema}.answer_cache"),
        crate::sql!("DELETE FROM {schema}.assist_conflicts"),
        // 構成案は質問ログから作るので、記事の値を含まない（`assist::tasks`）
        crate::sql!("DELETE FROM {schema}.assist_tasks WHERE kind <> 'outline'"),
    ] {
        sqlx::query(statement).execute(&mut *conn).await?;
    }
    Ok(())
}

/// 値を消した後の本文にもうないリンク（URL は本文の一部）を忘れる。残るリンクの「確認した」と「外した」は残す。
/// 移行の後に、新しいマニフェストとコンテンツタイプの名前（`changed`）で呼ぶ。
/// 記事をロックしておくこと（[`lock_entries`]）。公開とリンクの収集は記事をロックしてから書くので、入れ違わない。
pub(super) async fn forget_lost_links(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    manifest: &Manifest,
    changed: &[&str],
) -> Result<()> {
    if changed.is_empty() {
        return Ok(());
    }
    let schema = &db.schema;
    let own = links::OwnHosts::of(manifest);
    let mut after = Uuid::nil();
    loop {
        let rows: Vec<(Uuid, String, String)> = sqlx::query_as(crate::sql!(
            "SELECT v.id, e.content_type, v.fields::text
             FROM {schema}.versions v JOIN {schema}.entries e ON e.id = v.entry_id
             WHERE v.id > $1 AND v.fields IS NOT NULL AND e.content_type = ANY($2)
               AND EXISTS (SELECT 1 FROM {schema}.entry_links l WHERE l.version_id = v.id)
             ORDER BY v.id LIMIT $3"
        ))
        .bind(after)
        .bind(changed)
        .bind(LINK_BATCH)
        .fetch_all(&mut *conn)
        .await?;
        let Some(last) = rows.last().map(|(id, ..)| *id) else {
            break;
        };
        after = last;
        let versions: Vec<Uuid> = rows.iter().map(|(id, ..)| *id).collect();
        let (mut kept_versions, mut kept_hashes) = (Vec::new(), Vec::new());
        for (version, content_type, raw) in &rows {
            let fields = serde_json::from_str(raw)?;
            for link in links::in_fields(manifest, content_type, &fields, &own) {
                kept_versions.push(*version);
                kept_hashes.push(link.hash().to_vec());
            }
        }
        sqlx::query(crate::sql!(
            "DELETE FROM {schema}.entry_links l WHERE l.version_id = ANY($1) AND NOT EXISTS (
                 SELECT 1 FROM unnest($2::uuid[], $3::bytea[]) AS k(version, hash)
                 WHERE k.version = l.version_id AND k.hash = l.url_hash)"
        ))
        .bind(&versions)
        .bind(&kept_versions)
        .bind(&kept_hashes)
        .execute(&mut *conn)
        .await?;
    }
    // どの記事にもなくなった URL。見張りを止めていても残らないように、次の回を待たずに消す
    sqlx::query(crate::sql!(
        "DELETE FROM {schema}.link_checks c
         WHERE NOT EXISTS (SELECT 1 FROM {schema}.entry_links l WHERE l.url_hash = c.url_hash)"
    ))
    .execute(conn)
    .await?;
    Ok(())
}
