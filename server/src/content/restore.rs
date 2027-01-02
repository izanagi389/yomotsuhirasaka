//! 削除した記事の復元と、復元できる期間を過ぎた記事の中身の削除（03-content-and-editing.md「記事の削除と復元」、
//! 2026-12-11、INV-DEL-01〜03）。ワークスペースのロールに切り替えたトランザクションの中で呼ぶ。
//!
//! - 復元できるのは、削除から期間（`restore_settings.retention_days`。既定30日）のうちの記事だけ。
//! - 復元した記事は下書きに戻す（公開中だった版を自動で公開し直さない）。URLは公開し直すまで「消えた（410）」のまま
//!   （`entries.url_gone`。`content/redirects.rs`）。
//! - 同じスラッグ（またはURL）を別の記事が使っていたら、何も変えずに断る。
//! - 期間を過ぎた記事は、版の本文・下書き・検索用のチャンク・レビュー依頼・「確認済み」の記録などの中身を消す。記事の行（ID）・URLの変更履歴・版の番号と
//!   URL・訂正の記録は残す（原則8）。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::entries;
use crate::audit::action;
use crate::db::Ident;
use crate::schema::manifest::Manifest;
use crate::schema::migrate::table_name;
use crate::workspace_db;

/// 復元できる日数の範囲（DB の検査制約と同じ）。
pub const RETENTION_DAYS: std::ops::RangeInclusive<i32> = 1..=365;

/// 1回の掃除で中身を消す記事の数の上限（残りは次の回に回す。1回のトランザクションを短く保つため）。
const PURGE_BATCH: i64 = 100;

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;

/// 復元の設定（読むときと変えるときで同じ形）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    /// 削除から復元できる日数。
    pub retention_days: i32,
}

pub async fn settings(conn: &mut PgConnection) -> Result<Settings> {
    let retention_days: i32 = sqlx::query_scalar("SELECT retention_days FROM restore_settings")
        .fetch_one(&mut *conn)
        .await?;
    Ok(Settings { retention_days })
}

/// 設定を変える。範囲の外なら、何も変えずに Err。
pub async fn change_settings(
    conn: &mut PgConnection,
    change: &Settings,
) -> Result<Result<Settings, String>> {
    if !RETENTION_DAYS.contains(&change.retention_days) {
        return Ok(Err(format!(
            "retentionDays: must be between {} and {}",
            RETENTION_DAYS.start(),
            RETENTION_DAYS.end()
        )));
    }
    sqlx::query("UPDATE restore_settings SET retention_days = $1")
        .bind(change.retention_days)
        .execute(&mut *conn)
        .await?;
    Ok(Ok(settings(conn).await?))
}

/// 削除した記事の一覧の1件（復元できる期間のうちのもの）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Deleted {
    pub id: Uuid,
    pub content_type: String,
    pub locale: String,
    pub deleted_at: String,
    /// この時刻を過ぎると復元できなくなる。
    pub restorable_until: String,
    /// 1行の文字列とスラッグのフィールドだけ（記事の一覧と同じ）。
    pub fields: Map<String, Value>,
}

/// 復元できる期間のうちの、削除した記事（新しく削除した順）。コンテンツタイプがなくなった記事は含めない（復元できないため）。
pub async fn list(conn: &mut PgConnection, manifest: &Manifest) -> Result<Vec<Deleted>> {
    let rows: Vec<(Uuid, String, String, String, String)> = sqlx::query_as(crate::sql!(
        "SELECT id, content_type, locale,
                to_char(deleted_at AT TIME ZONE 'UTC', {RFC3339}),
                to_char((deleted_at + make_interval(days => s.retention_days)) AT TIME ZONE 'UTC', {RFC3339})
         FROM entries, restore_settings s
         WHERE deleted_at > now() - make_interval(days => s.retention_days) AND purged_at IS NULL
         ORDER BY deleted_at DESC, id"
    ))
    .fetch_all(&mut *conn)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for (id, content_type, locale, deleted_at, restorable_until) in rows {
        let Some(ct) = manifest.content_type(&content_type) else {
            continue;
        };
        let fields = entries::field_values(conn, ct, id, true).await?;
        out.push(Deleted {
            id,
            content_type,
            locale,
            deleted_at,
            restorable_until,
            fields,
        });
    }
    Ok(out)
}

/// 復元を断った理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// 削除した記事がない（削除していない記事を含む）。
    NotFound,
    /// 復元できる期間を過ぎた。
    Expired,
    /// 記事のコンテンツタイプが、いまのスキーマにない。
    ContentTypeMissing,
    /// 同じスラッグかURLを、別の記事が使っている。
    SlugTaken,
    /// 同じ翻訳のグループに、同じロケールの記事がある。
    TranslationExists,
}

/// 削除した記事を下書きとして戻す。断ったときは何も変えない。
pub async fn restore(
    conn: &mut PgConnection,
    manifest: &Manifest,
    entry_id: Uuid,
) -> Result<Result<(), Refused>> {
    // 記事をロックし、掃除・別の復元と入れ違わないようにする
    let row: Option<(String, String, Uuid, Option<String>, bool)> = sqlx::query_as(
        "SELECT content_type, locale, translation_group_id, url,
                purged_at IS NULL AND deleted_at > now() - make_interval(days => (SELECT retention_days FROM restore_settings))
         FROM entries WHERE id = $1 AND deleted_at IS NOT NULL FOR UPDATE",
    )
    .bind(entry_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((content_type, locale, group, url, within_period)) = row else {
        return Ok(Err(Refused::NotFound));
    };
    if !within_period {
        return Ok(Err(Refused::Expired));
    }
    let Some(ct) = manifest.content_type(&content_type) else {
        return Ok(Err(Refused::ContentTypeMissing));
    };
    if let Some(slug) = entries::draft_slug(conn, ct, entry_id).await?
        && entries::slug_taken(conn, ct, &locale, &slug, entry_id).await?
    {
        return Ok(Err(Refused::SlugTaken));
    }
    // スラッグのないURLでも、別の公開中の記事が同じURLを使っていれば断る（公開し直せないため）
    if let Some(url) = &url
        && super::publishing::url_taken(conn, url, entry_id).await?
    {
        return Ok(Err(Refused::SlugTaken));
    }
    let translated: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM entries
           WHERE translation_group_id = $1 AND locale = $2 AND deleted_at IS NULL)",
    )
    .bind(group)
    .bind(&locale)
    .fetch_one(&mut *conn)
    .await?;
    if translated {
        return Ok(Err(Refused::TranslationExists));
    }
    let restored = sqlx::query(
        "UPDATE entries SET deleted_at = NULL, url_gone = true, updated_at = now() WHERE id = $1",
    )
    .bind(entry_id)
    .execute(&mut *conn)
    .await;
    match restored {
        Ok(_) => Ok(Ok(())),
        // 同じロケールの翻訳が、確かめた後に同時に作られた（一意の索引が止める。トランザクションは呼び出し側が捨てる）
        Err(e)
            if e.as_database_error()
                .is_some_and(|d| d.constraint() == Some("entries_group_locale")) =>
        {
            Ok(Err(Refused::TranslationExists))
        }
        Err(e) => Err(e.into()),
    }
}

/// 復元できる期間を過ぎた記事の中身を、最大 [`PURGE_BATCH`] 件消す。消した記事の ID を返す。
/// コンテンツタイプがなくなった記事の下書きは、テンプレートの切り替えのときに表ごと消えている。
pub async fn purge_expired(
    conn: &mut PgConnection,
    schema: &Ident,
    manifest: &Manifest,
) -> Result<Vec<Uuid>> {
    let expired: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM entries
         WHERE purged_at IS NULL
           AND deleted_at <= now() - make_interval(days => (SELECT retention_days FROM restore_settings))
         ORDER BY deleted_at, id
         LIMIT $1
         FOR UPDATE SKIP LOCKED",
    )
    .bind(PURGE_BATCH)
    .fetch_all(&mut *conn)
    .await?;
    for id in &expired {
        purge(conn, schema, manifest, *id).await?;
    }
    Ok(expired)
}

/// 1件の記事の中身を消す。記事の行・URLの変更履歴・版の番号とURL・訂正の記録は残す。
async fn purge(
    conn: &mut PgConnection,
    schema: &Ident,
    manifest: &Manifest,
    entry_id: Uuid,
) -> Result<()> {
    // 版の本文（抹消と同じ。版の番号・URL・アンカーID・訂正の記録は残す）
    super::erase::scrub_versions(conn, entry_id, None).await?;
    // 下書き（entry_id はどの表でも主キーなので、すべてのコンテンツタイプの表から消す。種類の名前が変わっても取り残さない）
    for ct in &manifest.content_types {
        let table = table_name(&ct.name)?;
        sqlx::query(crate::sql!("DELETE FROM {table} WHERE entry_id = $1"))
            .bind(entry_id)
            .execute(&mut *conn)
            .await?;
    }
    delete_derived(conn, schema, &[entry_id]).await?;
    sqlx::query("UPDATE entries SET purged_at = now() WHERE id = $1")
        .bind(entry_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// 記事の本文から作ったもの・本文を含みうるものを消す。テンプレートの切り替え（`schema::switch`）は、ワークスペースの
/// スキーマに切り替えずに呼ぶので、スキーマの名前を付ける。
pub(crate) async fn delete_derived(
    conn: &mut PgConnection,
    schema: &Ident,
    entries: &[Uuid],
) -> Result<()> {
    for statement in [
        crate::sql!("DELETE FROM {schema}.search_chunks WHERE entry_id = ANY($1)"),
        crate::sql!("DELETE FROM {schema}.search_entry_vectors WHERE entry_id = ANY($1)"),
        crate::sql!("DELETE FROM {schema}.related_entries WHERE entry_id = ANY($1)"),
        crate::sql!("DELETE FROM {schema}.related_settings WHERE entry_id = ANY($1)"),
        crate::sql!("DELETE FROM {schema}.url_dependencies WHERE entry_id = ANY($1)"),
        crate::sql!("DELETE FROM {schema}.preview_tokens WHERE entry_id = ANY($1)"),
        crate::sql!("DELETE FROM {schema}.edit_locks WHERE entry_id = ANY($1)"),
        crate::sql!("DELETE FROM {schema}.assist_conflicts WHERE entry_id = ANY($1)"),
        // 差し戻しのコメントと「確認済み」のメモは、本文を引用しうる。誰がいつ行ったかは、保存期間のあいだ監査ログに残る
        crate::sql!("DELETE FROM {schema}.review_requests WHERE entry_id = ANY($1)"),
        crate::sql!("DELETE FROM {schema}.verifications WHERE entry_id = ANY($1)"),
        // 記事ごとの支援の結果（対象のIDの先頭が記事のID。`assist::tasks`）
        crate::sql!(
            "DELETE FROM {schema}.assist_tasks
             WHERE kind <> 'outline' AND split_part(subject, ':', 1) = ANY($1::text[])"
        ),
    ] {
        sqlx::query(statement)
            .bind(entries)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// 復元できる期間を過ぎた記事の中身を、すべてのワークスペースで消す（常駐の処理から呼ぶ）。消した記事は監査ログに残す。
/// スキーマが使える状態でないワークスペース（移行待ちなど）は、次の回に回す。
pub async fn sweep(pool: &PgPool) -> Result<u64> {
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM yomi.workspaces ORDER BY created_at")
        .fetch_all(pool)
        .await?;
    let mut purged = 0;
    for ws in ids {
        let (Some(db), Some(applied)) = (
            workspace_db::lookup(pool, ws).await?,
            super::applied_schema(pool, ws).await?,
        ) else {
            continue;
        };
        let mut tx = workspace_db::begin(pool, &db).await?;
        let purged_ids = purge_expired(&mut tx, &db.schema, &applied.manifest).await?;
        for id in &purged_ids {
            workspace_db::audit(&mut tx, &db, Some(ws), None, action::ENTRY_PURGED, &[*id]).await?;
        }
        tx.commit().await?;
        purged += purged_ids.len() as u64;
    }
    Ok(purged)
}
