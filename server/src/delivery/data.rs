//! 配信APIのデータの読み取り（ワークスペースのロールに切り替えたトランザクションの中で呼ぶ）。
//!
//! - 返すのは**公開中の版だけ**。下書きは読まない（INV-PUB-01）。公開中かどうかは、読むたびに `entries.published_version_id`
//!   と照合する（保存済みの状態やキャッシュを信用しない。原則3、INV-PUB-02）。削除した記事は返さない。
//! - 参照フィールドは翻訳グループを指し、同じロケールの公開中の記事に解決する（INV-LOC-04）。
//! - 他のロケールへのリンクには、公開中の記事だけを含める（INV-LOC-03）。
//! - 公開URLは記事のいまのURL（`entries.url`）。依存先の変化で再計算されると、版を作らずに変わる（Q39）。
//! - 例外はプレビュー（`draft`）: プレビュー用トークンの対象の記事1件だけを、下書きから作る（INV-PRV-01）。

use std::collections::HashMap;

use anyhow::Result;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use super::list_filter::{ListQuery, Param};
use super::needs::Needs;
use crate::content::body::IMAGE;
use crate::content::entries;
use crate::content::publishing::{self, Scripts};
use crate::content::unpublish_schedule::not_ended;
use crate::schema::manifest::Manifest;

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;

/// 配信する記事（公開中の版）。
#[derive(Debug, Clone)]
pub struct Entry {
    pub id: Uuid,
    pub content_type: String,
    pub locale: String,
    pub group_id: Uuid,
    pub url: String,
    pub published_at: String,
    pub first_published_at: String,
    /// 公開中の版のフィールドのスナップショット。読むときに [`Needs`] で頼んだものだけが入る（`rendered` も同じ）。
    pub fields: Map<String, Value>,
    /// 公開中の版の本文の変換結果（フィールド名 → {markdown, html}）。HTMLは無害化する前のもの。
    pub rendered: Map<String, Value>,
    /// 記事の公開設定（読むたびのいまの値）: 外部AI向けの素材に含めるか、学習への利用を拒否するか（07-ai-delivery.md）。
    pub include_in_ai_materials: bool,
    pub opt_out_of_ai_training: bool,
    /// 公開中の版のID（署名を読むため）。プレビュー（下書きから作ったもの）は None。
    pub version_id: Option<Uuid>,
}

/// 公開版の署名（06-corrections-and-freshness.md「改ざんの検知」）。
#[derive(Debug, Clone)]
pub struct VersionSignature {
    pub key_id: Uuid,
    /// Ed25519 の署名（Base64）
    pub value: String,
    /// 署名した JSON の文字列そのもの
    pub content: String,
}

type Row = (
    Uuid,
    String,
    String,
    Uuid,
    Option<String>,
    String,
    String,
    Option<String>,
    Option<String>,
    bool,
    bool,
    Uuid,
);

/// 版の JSON の列のうち、頼まれたキーだけの JSON（`keys` は [`Needs`] の値を渡すパラメーター）。
/// 使わない列には触れない（大きい値は別の場所に圧縮して置かれ、触れるたびに読み出しと展開がかかる）。
///
/// `jsonb_object_agg` は使わない。大きい値を jsonb に組み立て直すので、すべてを読むより何十倍も遅い
/// （計測では、本文が約100KBの記事100件で約6.6秒。`json_object_agg` は約0.11秒、列の全体は約0.08秒）。
fn needed(column: &str, keys: &str) -> String {
    format!(
        "CASE WHEN {keys}::text[] IS NULL THEN {column}::text
              WHEN cardinality({keys}::text[]) = 0 THEN '{{}}'
              ELSE (SELECT COALESCE(json_object_agg(j.key, j.value)::text, '{{}}')
                    FROM jsonb_each(CASE WHEN jsonb_typeof({column}) = 'object' THEN {column} END) j
                    WHERE j.key = ANY({keys}::text[])) END"
    )
}

/// 読む列（[`Row`] の順）。`first` は最初に公開した日時の式。$1 と $2 は [`Needs`] の `fields` と `rendered`。
fn columns(first: &str) -> String {
    let (fields, rendered) = (needed("v.fields", "$1"), needed("v.rendered", "$2"));
    format!(
        "e.id, e.content_type, e.locale, e.translation_group_id, e.url,
         to_char(v.published_at AT TIME ZONE 'UTC', {RFC3339}),
         to_char({first} AT TIME ZONE 'UTC', {RFC3339}),
         {fields}, {rendered}, e.include_in_ai_materials, e.opt_out_of_ai_training, v.id"
    )
}

/// 公開中で、公開の終了の日時を過ぎていないことの条件（記事 `e` と、結合した公開中の版 `v`）。
pub(super) fn is_published() -> String {
    format!(
        "e.deleted_at IS NULL AND v.fields IS NOT NULL AND {}",
        not_ended("e")
    )
}

/// 公開中の（公開の終了の日時を過ぎていない）記事（`e`）と公開中の版（`v`）、最初に公開した日時（`f.first`）の FROM と WHERE。
fn published(filter: &str) -> String {
    format!(
        "FROM entries e
         JOIN versions v ON v.id = e.published_version_id
         CROSS JOIN LATERAL (SELECT min(published_at) AS first FROM versions WHERE entry_id = e.id) f
         WHERE {} AND {filter}",
        is_published()
    )
}

/// 記事を読む文。$1 と $2 は [`Needs`] なので、`filter` と `tail` のパラメーターは $3 から。
fn select(filter: &str, tail: &str) -> String {
    format!("SELECT {} {} {tail}", columns("f.first"), published(filter))
}

fn entry(r: Row) -> Result<Option<Entry>> {
    let (
        id,
        content_type,
        locale,
        group_id,
        url,
        published_at,
        first_published_at,
        fields,
        rendered,
        include_in_ai_materials,
        opt_out_of_ai_training,
        version_id,
    ) = r;
    let Some(fields) = fields else {
        return Ok(None);
    };
    let object = |text: Option<String>| -> Result<Map<String, Value>> {
        Ok(
            match text
                .map(|t| serde_json::from_str::<Value>(&t))
                .transpose()?
            {
                Some(Value::Object(m)) => m,
                _ => Map::new(),
            },
        )
    };
    let fields = object(Some(fields))?;
    let rendered = object(rendered)?;
    Ok(Some(Entry {
        id,
        content_type,
        locale,
        group_id,
        url: url.unwrap_or_default(),
        published_at,
        first_published_at,
        fields,
        rendered,
        include_in_ai_materials,
        opt_out_of_ai_training,
        version_id: Some(version_id),
    }))
}

/// 版の署名。本文を抹消した版と、まだ署名していない版（切り替えの後の署名し直しを待つ版を含む）は None（抹消した版の署名は返さない）。
pub async fn signature(
    conn: &mut PgConnection,
    version_id: Uuid,
) -> Result<Option<VersionSignature>> {
    // 署名の3つの列は、公開のときにそろって入り、抹消のときと、テンプレートの切り替えで値が変わったときにそろって消える
    let row: Option<(Uuid, Vec<u8>, String)> = sqlx::query_as(
        "SELECT signing_key_id, signature, signed_content FROM versions
         WHERE id = $1 AND fields IS NOT NULL
           AND signing_key_id IS NOT NULL AND signature IS NOT NULL AND signed_content IS NOT NULL",
    )
    .bind(version_id)
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|(key_id, value, content)| VersionSignature {
        key_id,
        value: STANDARD.encode(value),
        content,
    }))
}

fn entries(rows: Vec<Row>) -> Result<Vec<Entry>> {
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        if let Some(e) = entry(r)? {
            out.push(e);
        }
    }
    Ok(out)
}

/// プレビューする記事の、DBから読んだ下書き。[`DraftEntry::render`] で配信の形にする。
///
/// 読むことと変換することを分けるのは、組み込みJSを待つ間、DBの接続を持ち続けないため（接続のプールは全体で共有する）。
pub struct DraftEntry {
    draft: entries::Draft,
    published_at: Option<String>,
    first_published_at: Option<String>,
    include_in_ai_materials: bool,
    opt_out_of_ai_training: bool,
}

/// プレビューする記事の下書きを読む（記事がない・削除済み・スキーマにない種類なら None）。
pub async fn draft(
    conn: &mut PgConnection,
    manifest: &Manifest,
    entry_id: Uuid,
) -> Result<Option<DraftEntry>> {
    let Some(d) = entries::draft(conn, manifest, entry_id).await? else {
        return Ok(None);
    };
    if manifest.content_type(&d.content_type).is_none() {
        return Ok(None);
    }
    let (latest, first, include_in_ai_materials, opt_out_of_ai_training): (
        Option<String>,
        Option<String>,
        bool,
        bool,
    ) = sqlx::query_as(crate::sql!(
        "SELECT to_char(max(v.published_at) AT TIME ZONE 'UTC', {RFC3339}),
                to_char(min(v.published_at) AT TIME ZONE 'UTC', {RFC3339}),
                e.include_in_ai_materials, e.opt_out_of_ai_training
         FROM entries e LEFT JOIN versions v ON v.entry_id = e.id
         WHERE e.id = $1
         GROUP BY e.id"
    ))
    .bind(entry_id)
    .fetch_one(conn)
    .await?;
    Ok(Some(DraftEntry {
        draft: d,
        published_at: latest,
        first_published_at: first,
        include_in_ai_materials,
        opt_out_of_ai_training,
    }))
}

impl DraftEntry {
    /// 本文の変換結果とURLを下書きから今計算して、配信の形にする（計算に失敗したら、空・空文字にする）。
    /// 公開日時は、公開したことがあればその日時、なければ下書きの更新日時。
    ///
    /// 組み込みJSを動かすので、DBの接続を持ったまま呼ばない。
    pub async fn render(self, manifest: &Manifest, scripts: &Scripts<'_>) -> Entry {
        let d = self.draft;
        let (mut rendered, mut url) = (Map::new(), String::new());
        if let Some(ct) = manifest.content_type(&d.content_type) {
            if let Ok(Value::Object(m)) = publishing::render(scripts, manifest, ct, &d.fields).await
            {
                rendered = m;
            }
            if let Ok(Some((u, _))) =
                publishing::compute_url(scripts, ct, d.id, &d.locale, &d.fields).await
            {
                url = u;
            }
        }
        Entry {
            id: d.id,
            content_type: d.content_type,
            locale: d.locale,
            group_id: d.translation_group_id,
            url,
            published_at: self.published_at.unwrap_or_else(|| d.updated_at.clone()),
            first_published_at: self.first_published_at.unwrap_or(d.updated_at),
            fields: d.fields,
            rendered,
            include_in_ai_materials: self.include_in_ai_materials,
            opt_out_of_ai_training: self.opt_out_of_ai_training,
            version_id: None,
        }
    }
}

/// 公開URLで1件（いまのURL。公開中の記事のURLは重ならない）。
pub async fn by_url(conn: &mut PgConnection, url: &str, needs: &Needs) -> Result<Option<Entry>> {
    let row: Option<Row> = sqlx::query_as(crate::db::trusted(select("e.url = $3", "LIMIT 1")))
        .bind(&needs.fields)
        .bind(&needs.rendered)
        .bind(url)
        .fetch_optional(conn)
        .await?;
    Ok(match row {
        Some(r) => entry(r)?,
        None => None,
    })
}

/// IDで1件。
pub async fn by_id(
    conn: &mut PgConnection,
    content_type: &str,
    id: Uuid,
    needs: &Needs,
) -> Result<Option<Entry>> {
    let row: Option<Row> = sqlx::query_as(crate::db::trusted(select(
        "e.id = $3 AND e.content_type = $4",
        "",
    )))
    .bind(&needs.fields)
    .bind(&needs.rendered)
    .bind(id)
    .bind(content_type)
    .fetch_optional(conn)
    .await?;
    Ok(match row {
        Some(r) => entry(r)?,
        None => None,
    })
}

/// スラッグで1件（公開中の版のスラッグで探す）。
pub async fn by_slug(
    conn: &mut PgConnection,
    content_type: &str,
    slug_field: &str,
    slug: &str,
    locale: &str,
    needs: &Needs,
) -> Result<Option<Entry>> {
    let row: Option<Row> = sqlx::query_as(crate::db::trusted(select(
        "e.content_type = $3 AND e.locale = $4 AND v.fields ->> $5 = $6",
        "LIMIT 1",
    )))
    .bind(&needs.fields)
    .bind(&needs.rendered)
    .bind(content_type)
    .bind(locale)
    .bind(slug_field)
    .bind(slug)
    .fetch_optional(conn)
    .await?;
    Ok(match row {
        Some(r) => entry(r)?,
        None => None,
    })
}

/// 一覧の、取り出す範囲。
#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub limit: i64,
    pub offset: i64,
}

/// 一覧。絞り込みと並べ替え（`conditions`）は公開中の版の値に当てる（INV-FLD-03）。
/// 並べ替えの指定がなければ、最初の公開が新しい順。
pub async fn list(
    conn: &mut PgConnection,
    content_type: &str,
    locale: &str,
    conditions: &ListQuery,
    page: Page,
    needs: &Needs,
) -> Result<Vec<Entry>> {
    // $1〜$6 は下で渡す。絞り込みと並べ替えのパラメーターは $7 から
    let extra = conditions.sql(7);
    // ページの記事を軽い列だけで選んでから、その記事の本文などを読む。1段で書くと、LIMIT の前に
    // 該当する全記事の fields・rendered を文字列にしてしまい、記事が多いと遅い（計測では、記事10万件で約5秒かかった）。
    // 2段目は同じ版の行を読み直すので、並べ替えの式は同じものを使える（同じ文の中なのでスナップショットも同じ）。
    let order_by = |first: &str| format!("ORDER BY {}{first} DESC, e.id", extra.order);
    let picked = format!(
        "SELECT e.id, f.first {} {} LIMIT $5 OFFSET $6",
        published(&format!(
            "e.content_type = $3 AND e.locale = $4{}",
            extra.filter
        )),
        order_by("f.first"),
    );
    let sql = format!(
        "SELECT {} FROM ({picked}) p
         JOIN entries e ON e.id = p.id
         JOIN versions v ON v.id = e.published_version_id
         {}",
        columns("p.first"),
        order_by("p.first"),
    );
    let mut query = sqlx::query_as::<_, Row>(crate::db::trusted(sql))
        .bind(&needs.fields)
        .bind(&needs.rendered)
        .bind(content_type)
        .bind(locale)
        .bind(page.limit)
        .bind(page.offset);
    for p in extra.params {
        query = match p {
            Param::Text(v) => query.bind(v),
            Param::Bool(v) => query.bind(v),
            Param::Int(v) => query.bind(v),
            Param::Float(v) => query.bind(v),
            Param::Uuid(v) => query.bind(v),
        };
    }
    entries(query.fetch_all(conn).await?)
}

/// 他のロケールの記事へのリンク（`YomiAlternate`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alternate {
    pub id: Uuid,
    pub locale: String,
    pub url: String,
}

/// 翻訳グループごとの、公開中の記事へのリンク（ロケールの順）。
pub async fn links_by_group(
    conn: &mut PgConnection,
    groups: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Alternate>>> {
    let rows: Vec<(Uuid, Uuid, String, String)> = sqlx::query_as(crate::sql!(
        "SELECT e.translation_group_id, e.id, e.locale, e.url
         FROM entries e
         JOIN versions v ON v.id = e.published_version_id
         WHERE e.translation_group_id = ANY($1) AND e.url IS NOT NULL AND {}
         ORDER BY e.locale",
        is_published()
    ))
    .bind(groups)
    .fetch_all(conn)
    .await?;
    let mut out: HashMap<Uuid, Vec<Alternate>> = HashMap::new();
    for (group, id, locale, url) in rows {
        out.entry(group)
            .or_default()
            .push(Alternate { id, locale, url });
    }
    Ok(out)
}

/// 同じ翻訳グループの、他のロケールの公開中の記事へのリンク。
pub async fn alternates(
    conn: &mut PgConnection,
    group_id: Uuid,
    except: Uuid,
) -> Result<Vec<Alternate>> {
    let mut links = links_by_group(conn, &[group_id])
        .await?
        .remove(&group_id)
        .unwrap_or_default();
    links.retain(|a| a.id != except);
    Ok(links)
}

/// 翻訳グループの一覧を、指定のロケール・コンテンツタイプの公開中の記事に解決する（順番は保つ。ないものは除く）。
pub async fn resolve_groups(
    conn: &mut PgConnection,
    content_type: &str,
    locale: &str,
    groups: &[Uuid],
    needs: &Needs,
) -> Result<Vec<Entry>> {
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<Row> = sqlx::query_as(crate::db::trusted(select(
        "e.translation_group_id = ANY($3) AND e.content_type = $4 AND e.locale = $5",
        "",
    )))
    .bind(&needs.fields)
    .bind(&needs.rendered)
    .bind(groups)
    .bind(content_type)
    .bind(locale)
    .fetch_all(conn)
    .await?;
    let by_group: HashMap<Uuid, Entry> = entries(rows)?
        .into_iter()
        .map(|e| (e.group_id, e))
        .collect();
    Ok(groups
        .iter()
        .filter_map(|g| by_group.get(g).cloned())
        .collect())
}

/// 記事のIDで、公開中の記事を読む（並びは渡した順。公開中でない・削除済みの記事は含めない）。
pub async fn by_ids(conn: &mut PgConnection, ids: &[Uuid], needs: &Needs) -> Result<Vec<Entry>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<Row> = sqlx::query_as(crate::db::trusted(select("e.id = ANY($3)", "")))
        .bind(&needs.fields)
        .bind(&needs.rendered)
        .bind(ids)
        .fetch_all(conn)
        .await?;
    let by_id: HashMap<Uuid, Entry> = entries(rows)?.into_iter().map(|e| (e.id, e)).collect();
    Ok(ids.iter().filter_map(|id| by_id.get(id).cloned()).collect())
}

/// 変換した本文の画像の参照先（`yomi-media:<ID>`）を、その時点のメディアのURLに置き換える。
/// 削除されたメディアの参照先は空にする（原則3、INV-PUB-06）。
///
/// `srcset_widths` を渡したとき（HTML）は、変換器が出した `<img src="yomi-media:<ID>"` に、変換の幅の一覧のうち元の幅を
/// 超えない幅の WebP を `srcset` として足し、`sizes` を元の幅にする（02「本文のHTML」）。GIF は WebP にすると動かなく
/// なるので足さない。
pub async fn resolve_media_refs(
    conn: &mut PgConnection,
    media_base: &str,
    workspace_id: Uuid,
    text: &str,
    srcset_widths: Option<&[u32]>,
) -> Result<String> {
    const SCHEME: &str = "yomi-media:";
    if !text.contains(SCHEME) {
        return Ok(text.to_owned());
    }
    let mut ids = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find(SCHEME) {
        let after = &rest[i + SCHEME.len()..];
        if let Some(id) = after.get(..36).and_then(|s| Uuid::parse_str(s).ok()) {
            ids.push(id);
        }
        rest = after;
    }
    let rows: Vec<(Uuid, String, i32)> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT id, file, width FROM media WHERE id = ANY($1) AND deleted_at IS NULL",
        )
        .bind(&ids)
        .fetch_all(conn)
        .await?
    };
    let found: HashMap<Uuid, (String, i32)> = rows
        .into_iter()
        .map(|(id, file, width)| (id, (file, width)))
        .collect();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(SCHEME) {
        out.push_str(&rest[..i]);
        let after = &rest[i + SCHEME.len()..];
        match after.get(..36).and_then(|s| Uuid::parse_str(s).ok()) {
            Some(id) => {
                if let Some((file, width)) = found.get(&id) {
                    let url = crate::media::store::url_of(media_base, workspace_id, file);
                    out.push_str(&url);
                    if let Some(widths) = srcset_widths
                        && out.ends_with(&format!("<img src=\"{url}"))
                        && after[36..].starts_with('"')
                        && file.rsplit_once('.').map(|(_, ext)| ext)
                            != Some(crate::media::process::Format::Gif.extension())
                    {
                        out.push_str(&srcset_attributes(&url, widths, *width));
                    }
                }
                rest = &after[36..];
            }
            // 正しいIDの続かない参照先は、参照先として扱わない（接頭辞だけを落とす）
            None => rest = after,
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// `src` の値の続きに書く `srcset` と `sizes`（閉じる引用符は元の HTML のものを使う）。足すものがなければ空。
fn srcset_attributes(url: &str, widths: &[u32], original_width: i32) -> String {
    let within = crate::media::store::widths_within(widths, original_width);
    if within.is_empty() {
        return String::new();
    }
    let candidates: Vec<String> = within
        .iter()
        .map(|w| {
            let variant = crate::media::store::variant_url(url, *w, true);
            format!("{} {w}w", variant.replace('&', "&amp;"))
        })
        .collect();
    format!(
        "\" srcset=\"{}\" sizes=\"(max-width: {original_width}px) 100vw, {original_width}px",
        candidates.join(", ")
    )
}

/// 画像のフィールドの、配信する値。
#[derive(Debug, Clone)]
pub struct DeliveredImage {
    pub url: String,
    pub width: i32,
    pub height: i32,
    pub alt: Option<String>,
    pub decorative: bool,
}

/// 画像のフィールドの値を、配信する値にする。メディアが削除されていれば None（配信のたびに確かめる。INV-IMG-02）。
pub async fn image(
    conn: &mut PgConnection,
    media_base: &str,
    workspace_id: Uuid,
    value: &Value,
) -> Result<Option<DeliveredImage>> {
    let Some(id) = crate::content::fields::image_media_id(value) else {
        return Ok(None);
    };
    let row: Option<(String, i32, i32)> = sqlx::query_as(
        "SELECT file, width, height FROM media WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|(file, width, height)| DeliveredImage {
        url: crate::media::store::url_of(media_base, workspace_id, &file),
        width,
        height,
        alt: value.get("alt").and_then(Value::as_str).map(str::to_owned),
        decorative: value.get("decorative") == Some(&Value::Bool(true)),
    }))
}

/// 本文の画像に、配信のURLと大きさ（`src`・`width`・`height`）を足す。削除されたメディアの画像は本文から除く。
pub async fn with_media(
    conn: &mut PgConnection,
    media_base: &str,
    workspace_id: Uuid,
    mut doc: Value,
) -> Result<Value> {
    fn walk(v: &mut Value, found: &HashMap<Uuid, (String, i32, i32)>, base: &str, ws: Uuid) {
        if let Some(children) = v.get_mut("content").and_then(Value::as_array_mut) {
            children.retain(|c| {
                if c.get("type").and_then(Value::as_str) != Some(IMAGE) {
                    return true;
                }
                c.get("attrs")
                    .and_then(|a| a.get("mediaId"))
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .is_some_and(|id| found.contains_key(&id))
            });
            for c in children.iter_mut() {
                if c.get("type").and_then(Value::as_str) == Some(IMAGE) {
                    let id = c["attrs"]["mediaId"]
                        .as_str()
                        .and_then(|s| Uuid::parse_str(s).ok());
                    if let (Some(id), Some(attrs)) =
                        (id, c.get_mut("attrs").and_then(Value::as_object_mut))
                        && let Some((file, w, h)) = found.get(&id)
                    {
                        attrs.insert(
                            "src".into(),
                            Value::String(crate::media::store::url_of(base, ws, file)),
                        );
                        attrs.insert("width".into(), Value::from(*w));
                        attrs.insert("height".into(), Value::from(*h));
                    }
                }
                walk(c, found, base, ws);
            }
        }
    }
    let ids = crate::content::body::media_ids(&doc);
    if ids.is_empty() {
        return Ok(doc);
    }
    let rows: Vec<(Uuid, String, i32, i32)> = sqlx::query_as(
        "SELECT id, file, width, height FROM media WHERE id = ANY($1) AND deleted_at IS NULL",
    )
    .bind(&ids)
    .fetch_all(conn)
    .await?;
    let found: HashMap<Uuid, (String, i32, i32)> = rows
        .into_iter()
        .map(|(id, f, w, h)| (id, (f, w, h)))
        .collect();
    walk(&mut doc, &found, media_base, workspace_id);
    Ok(doc)
}
