//! サイトマップを作るための、公開中の記事の一覧（05-urls-and-redirects.md「サイトマップ」）。
//!
//! - 返すたびに、その時点の記事の状態と照合する（原則3、INV-PUB-07・08）。他のロケールへのリンクも同じ条件で照合する。
//! - 記事の ID の順に返し、続きは「前の回の最後の ID より後」で取る。途中で記事が公開・非公開になっても、残りの記事に
//!   抜けや重なりが出ない（件数で数えると、前の記事が減った分だけずれる）。
//! - テンプレートで `sitemap` を false にしたコンテンツタイプの記事は載せない。翻訳は同じコンテンツタイプなので、
//!   他のロケールへのリンクにも出ない。

use anyhow::Result;
use sqlx::PgConnection;
use uuid::Uuid;

use super::data::{self, Alternate};
use crate::schema::manifest::Manifest;

/// 一覧の1件。
#[derive(Debug, Clone)]
pub struct SitemapEntry {
    pub entry_id: Uuid,
    pub content_type: String,
    pub locale: String,
    pub url: String,
    /// 公開中の版を公開した日時（「訂正として公開」を含む。「確認済み」の記録では進まない）。
    pub last_modified: String,
    pub alternates: Vec<Alternate>,
}

/// 一覧の行: (記事のID, 翻訳グループのID, コンテンツタイプ, ロケール, URL, 最終更新日)
type Row = (Uuid, Uuid, String, String, String, String);

/// すべてのロケールの公開中の記事を、`after` の記事より後から `limit` 件まで。
pub async fn list(
    conn: &mut PgConnection,
    manifest: &Manifest,
    limit: i64,
    after: Option<Uuid>,
) -> Result<Vec<SitemapEntry>> {
    let types: Vec<&str> = manifest
        .content_types
        .iter()
        .filter(|ct| ct.sitemap)
        .map(|ct| ct.name.as_str())
        .collect();
    let rows: Vec<Row> = sqlx::query_as(crate::sql!(
        r#"SELECT e.id, e.translation_group_id, e.content_type, e.locale, e.url,
                  to_char(v.published_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
           FROM entries e
           JOIN versions v ON v.id = e.published_version_id
           WHERE e.content_type = ANY($1) AND e.id > $2 AND e.url IS NOT NULL AND {}
           ORDER BY e.id
           LIMIT $3"#,
        data::is_published()
    ))
    .bind(&types)
    // 「どの ID よりも前」の値。条件を省く書き方（`$2 IS NULL OR …`）にすると、索引の範囲で読めないことがある
    .bind(after.unwrap_or(Uuid::nil()))
    .bind(limit)
    .fetch_all(&mut *conn)
    .await?;
    let groups: Vec<Uuid> = rows.iter().map(|r| r.1).collect();
    let by_group = data::links_by_group(conn, &groups).await?;
    Ok(rows
        .into_iter()
        .map(
            |(entry_id, group, content_type, locale, url, last_modified)| SitemapEntry {
                entry_id,
                content_type,
                locale,
                url,
                last_modified,
                alternates: by_group
                    .get(&group)
                    .into_iter()
                    .flatten()
                    .filter(|a| a.id != entry_id)
                    .cloned()
                    .collect(),
            },
        )
        .collect())
}
