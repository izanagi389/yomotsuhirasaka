//! 検索・質問応答・関連記事に共通のアクセス制御の層（08-search-and-related.md「共通の層（Q22）」）。
//!
//! 「見せてよいもの」の判定を2か所に持たないため、検索用データ（チャンク）を使う処理は、すべてここの条件を通す。
//! 判定は、保存済みのデータを信用せず、使うたびに今の状態と照合する（原則3）。
//! - 記事が削除されておらず、そのチャンクの版が今も公開中で、記事ごとのスイッチ（チャットボットに使う）が ON（INV-SRC-01）。
//!   予約公開の版は、公開時刻に公開中の版になるまで、ここを通らない（INV-SRC-02）。
//! - チャンクを作ったときの「検索の対象のフィールド」が、今のスキーマのものと同じ（テンプレートで対象を外した直後も、
//!   古いチャンクを使わない。INV-SRC-03）。
//! - ロケールが一致する。
//! - ワークスペースのスキーマの中だけを読む（ワークスペースのロールとスキーマに切り替えたトランザクションで実行する。INV-SRC-04）。

use serde::Serialize;
use sha2::{Digest as _, Sha256};

use crate::content::unpublish_schedule::not_ended;
use crate::schema::manifest::{FieldType, Manifest};

/// コンテンツタイプごとの、検索の対象のフィールド（テンプレートの順。richtext か）と、パンくずに使うタイトルのフィールド。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub fields: Vec<(String, bool)>,
    /// タイトルのフィールド（検索の対象のときだけ。INV-SRC-03）。
    pub title: Option<String>,
    /// グループと、その中の検索の対象のフィールド（テンプレートの順。Q11）。
    /// グループがなければ書き出さない（それまでの決め方の要約を変えないため）。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<(String, Vec<String>)>,
}

/// 検索の対象のフィールドのあるコンテンツタイプと、その決め方。
pub fn plans(manifest: &Manifest) -> Vec<(String, Plan)> {
    manifest
        .content_types
        .iter()
        .filter_map(|ct| {
            let fields: Vec<(String, bool)> = ct
                .fields
                .iter()
                .filter(|f| f.searchable)
                .map(|f| (f.name.clone(), f.kind == FieldType::Richtext))
                .collect();
            let groups: Vec<(String, Vec<String>)> = ct
                .fields
                .iter()
                .filter(|f| f.kind == FieldType::Group)
                .filter_map(|g| {
                    let inner: Vec<String> = g
                        .fields
                        .iter()
                        .filter(|f| f.searchable)
                        .map(|f| f.name.clone())
                        .collect();
                    (!inner.is_empty()).then(|| (g.name.clone(), inner))
                })
                .collect();
            if fields.is_empty() && groups.is_empty() {
                return None;
            }
            let title = ct
                .title_field
                .clone()
                .filter(|t| ct.fields.iter().any(|f| &f.name == t && f.searchable));
            Some((
                ct.name.clone(),
                Plan {
                    fields,
                    title,
                    groups,
                },
            ))
        })
        .collect()
}

/// 決め方の要約（チャンクに残し、使うときに今の決め方と照合する）。
pub fn fields_key(plan: &Plan) -> String {
    let json = serde_json::to_string(plan).expect("plan serializes");
    Sha256::digest(json.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 今のスキーマの（コンテンツタイプ, 決め方の要約）の並び。SQL の `$types`・`$keys` に渡す。
pub fn current_keys(manifest: &Manifest) -> (Vec<String>, Vec<String>) {
    plans(manifest)
        .into_iter()
        .map(|(ct, plan)| {
            let key = fields_key(&plan);
            (ct, key)
        })
        .unzip()
}

/// 検索の結果を渡す相手。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    /// 利用者のサイト（配信APIの `search` と、質問応答）。
    Site,
    /// 外部のAI（MCP）。AI向けの素材になる記事だけを渡す（07-ai-delivery.md「MCP」、INV-MCP-01）。
    AiMaterials,
}

impl Audience {
    /// 相手に渡してよいコンテンツタイプだけの、今のスキーマの並び（[`current_keys`]）。
    pub fn keys(self, manifest: &Manifest) -> (Vec<String>, Vec<String>) {
        let (types, keys) = current_keys(manifest);
        types
            .into_iter()
            .zip(keys)
            .filter(|(name, _)| match self {
                Self::Site => true,
                Self::AiMaterials => manifest
                    .content_type(name)
                    .is_some_and(|ct| ct.ai_markdown.is_some()),
            })
            .unzip()
    }

    /// [`visible`] に加える、記事 `e` の条件。
    pub fn condition(self) -> &'static str {
        match self {
            Self::Site => "true",
            Self::AiMaterials => "e.include_in_ai_materials",
        }
    }
}

/// 見せてよいチャンクの条件。`c` は `search_chunks`、`e` は `entries`。
/// 引数: `{types}`・`{keys}` に今のスキーマの並び（[`current_keys`]）、`{locale}` にロケールのパラメーターの番号を入れて使う。
/// キーワード検索はこれだけを使い、ベクトル検索は [`visible_embedded`] を使う。
pub fn visible(types: usize, keys: usize, locale: usize) -> String {
    format!(
        "e.id = c.entry_id
         AND e.deleted_at IS NULL
         AND e.published_version_id = c.version_id
         AND e.use_for_chatbot
         AND e.locale = ${locale} AND c.locale = ${locale}
         AND (e.content_type, c.fields_key) IN (SELECT * FROM unnest(${types}::text[], ${keys}::text[]))
         AND EXISTS (SELECT 1 FROM versions v WHERE v.id = c.version_id AND v.erased_at IS NULL)
         AND {}",
        not_ended("e")
    )
}

/// [`visible`] に加えて、チャンクのテキストの、今の埋め込みのモデルと次元数（`{model}`・`{dims}` のパラメーターの番号）の
/// 埋め込み。`x` は `search_embeddings`。
pub fn visible_embedded(
    types: usize,
    keys: usize,
    locale: usize,
    model: usize,
    dims: usize,
) -> String {
    format!(
        "{}
         AND x.content_hash = c.content_hash AND x.model = ${model} AND x.dimensions = ${dims}",
        visible(types, keys, locale)
    )
}

/// 検索用データから選んだ記事（関連記事の候補など）を見せてよいかの、記事の条件。`e` は entries。
/// 削除されておらず、公開中の版があって本文が抹消されておらず、公開の終了の日時を過ぎておらず、記事ごとのスイッチ（チャットボットに使う）が ON で、
/// ロケールが `{locale}` のパラメーターと同じ（[`visible`] の記事の側と同じ照合。INV-REL-01）。
pub fn visible_entry(locale: usize) -> String {
    visible_entry_as("e", locale)
}

/// [`visible_entry`] を、別名 `alias`（コードに書いた定数だけ）の entries に当てる。
fn visible_entry_as(alias: &'static str, locale: usize) -> String {
    format!(
        "{alias}.deleted_at IS NULL
         AND {alias}.use_for_chatbot
         AND {alias}.locale = ${locale}
         AND EXISTS (SELECT 1 FROM versions v WHERE v.id = {alias}.published_version_id AND v.erased_at IS NULL)
         AND {}",
        not_ended(alias)
    )
}

/// 既定のロケールへのフォールバックの条件（09-qa-chatbot.md）。`{locale}` のパラメーターが NULL なら、いつも真。
/// そうでなければ、記事 `e` の翻訳グループに、そのロケールの見せてよい記事（[`visible_entry`] と同じ照合）がないときだけ真。
/// 翻訳があれば、そちらの言語の断片を使う（翻訳の埋め込みがまだでも、元の言語に戻さない）。
pub fn untranslated(locale: usize) -> String {
    format!(
        "(${locale}::text IS NULL OR NOT EXISTS (
           SELECT 1 FROM entries t
           WHERE t.translation_group_id = e.translation_group_id AND t.id <> e.id AND {}))",
        visible_entry_as("t", locale)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_change_when_searchable_fields_change() {
        let a = Plan {
            fields: vec![("body".into(), true)],
            title: None,
            groups: Vec::new(),
        };
        // グループのない決め方の要約は、グループを入れる前と同じ（チャンクを作り直さない）
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            r#"{"fields":[["body",true]],"title":null}"#
        );
        let mut b = a.clone();
        assert_eq!(fields_key(&a), fields_key(&b));
        b.fields.push(("subtitle".into(), false));
        assert_ne!(fields_key(&a), fields_key(&b));
        let mut c = a.clone();
        c.title = Some("title".into());
        assert_ne!(fields_key(&a), fields_key(&c));
        let mut d = a.clone();
        d.groups.push(("faq".into(), vec!["question".into()]));
        assert_ne!(fields_key(&a), fields_key(&d));
    }

    #[test]
    fn visible_uses_only_numbered_parameters() {
        let sql = visible_embedded(1, 2, 3, 4, 5);
        assert!(sql.contains("$1::text[]") && sql.contains("$2::text[]"));
        assert!(
            sql.contains("e.locale = $3")
                && sql.contains("x.model = $4")
                && sql.contains("x.dimensions = $5")
        );
        assert!(sql.contains("e.published_version_id = c.version_id"));
        assert!(sql.contains("e.use_for_chatbot"));
        assert!(sql.contains(&not_ended("e")));
        assert!(sql.contains("x.content_hash = c.content_hash"));
        // キーワード検索の条件は、モデルによらない（同じ照合を含む）
        let text = visible(1, 2, 3);
        assert!(sql.starts_with(&text));
        assert!(!text.contains("x."));
    }

    #[test]
    fn untranslated_checks_the_same_way_as_visible_entry() {
        let sql = untranslated(8);
        assert!(sql.starts_with("($8::text IS NULL OR NOT EXISTS"));
        assert!(sql.contains("t.translation_group_id = e.translation_group_id"));
        assert!(sql.contains(&visible_entry(8).replace("e.", "t.")));
    }
}
