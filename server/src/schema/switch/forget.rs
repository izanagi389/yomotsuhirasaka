//! テンプレートの切り替えで消した値を、公開した内容から作ったデータにも残さない（原則3）。
//!
//! 切り替えでは版の ID が変わらないので、版の ID で照合しているデータ（検索用のチャンク、回答キャッシュなど）は、
//! ここで明示的に無効にする。

use anyhow::Result;
use sqlx::PgConnection;
use uuid::Uuid;

use super::Plan;
use crate::content::restore;
use crate::workspace_db::WorkspaceDb;

/// 引き継がないコンテンツタイプの記事を削除し、版の中身と、本文から作ったデータも消す。
/// 下書きは表ごと消えるので、復元できる期間を過ぎた記事と同じ状態（`purged_at`）にして、復元の対象から外す。
/// 記事の行・URLの変更履歴・版の番号とURL・訂正の記録は残す（原則8）。前から削除してあった記事も含む。
pub(super) async fn purge_entries(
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
    // リンクの URL は本文の一部。どの記事にもなくなった URL の行は、見張りの次の回が消す（`link_check::store::begin_run`）
    sqlx::query(crate::sql!(
        "DELETE FROM {schema}.entry_links WHERE entry_id = ANY($1)"
    ))
    .bind(&entries)
    .execute(&mut *conn)
    .await?;
    restore::delete_derived(conn, schema, &entries).await
}

/// 値が消えるか、フィールドの名前が変わるコンテンツタイプの、検索用のチャンクと記事のベクトルを使えなくし、回答キャッシュと
/// 編集者向けの支援の結果を消す。名前だけが変わるときも含めるのは、検索の対象でなくなった値を、前のチャンクから出さないため
/// （INV-SRC-03）。コンテンツタイプの名前は切り替える前のもの。
pub(super) async fn invalidate_derived(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    plan: &Plan,
) -> Result<()> {
    let schema = &db.schema;
    let changed: Vec<&str> = plan
        .content_types
        .iter()
        .filter(|t| {
            t.to.is_none()
                || t.fields
                    .iter()
                    .any(|f| f.loses_values() || f.to.as_ref() != Some(&f.from))
        })
        .map(|t| t.from.as_str())
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    // 決め方の要約が空のチャンクは、どの検索にも出ず（`search::access`）、裏の処理が作り直す（`search::index`）。
    // 行を消すと、変わらない文の埋め込みまで一緒に消えて作り直しになり、LLM の費用がかかる
    sqlx::query(crate::sql!(
        "UPDATE {schema}.search_chunks SET fields_key = ''
         WHERE entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = ANY($1))"
    ))
    .bind(&changed)
    .execute(&mut *conn)
    .await?;
    // 関連記事の一覧は、ベクトルを作り直すときに一緒に作り直す（`search::related::refresh`）
    sqlx::query(crate::sql!(
        "DELETE FROM {schema}.search_entry_vectors
         WHERE entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = ANY($1))"
    ))
    .bind(&changed)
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
