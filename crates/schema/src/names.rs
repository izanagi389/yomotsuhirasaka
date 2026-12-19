//! 配信APIのGraphQLの名前（02-schema-and-delivery-api.md）。
//!
//! コンテンツタイプ `blog_post` から、次の名前を機械的に決める。
//! - 型: `BlogPost`
//! - 1件: `blogPost(id, locale)`、スラッグで1件: `blogPostBySlug(slug, locale)`、一覧: `blogPostList(locale, limit, offset, where, orderBy)`
//! - 一覧の絞り込みと並べ替えの入力の型: `BlogPostWhere`・`BlogPostOrderBy`（M5）
//!
//! 記事の型には、CMSが決めるフィールド（`id`・`locale`・`url`・`publishedAt`・`firstPublishedAt`・`translationGroupId`・
//! `alternates`・`corrections`・`deletedAnchors`・`lastVerifiedAt`・`reviewDueAt`・`reviewExpired`・
//! `aiMarkdown`・`readingTime`・`aiTrainingOptOut`）を置く。テンプレートのフィールドは名前をそのまま使う（英小文字・数字・アンダースコア）。
//! 名前がぶつかるテンプレートは、デプロイの時点で止める（原則10）。

use std::collections::BTreeSet;

use crate::manifest::Manifest;

/// CMSが使う型の名前。
pub const QUERY_TYPE: &str = "Query";
pub const JSON_SCALAR: &str = "YomiJSON";
pub const ALTERNATE_TYPE: &str = "YomiAlternate";
/// 画像のフィールドの型（M5）。
pub const IMAGE_TYPE: &str = "YomiImage";
/// 画像の変換の形式（13-security.md「画像の変換」）。
pub const IMAGE_FORMAT_TYPE: &str = "YomiImageFormat";
pub const REDIRECT_TYPE: &str = "YomiRedirect";
/// CMSが置くルートのフィールド（リダイレクト一覧）。コンテンツタイプから決まる名前とぶつけない。
pub const REDIRECTS_FIELD: &str = "redirects";
pub const CORRECTION_TYPE: &str = "YomiCorrection";
pub const DELETED_ANCHOR_TYPE: &str = "YomiDeletedAnchor";
pub const CORRECTION_FEED_ITEM_TYPE: &str = "YomiCorrectionFeedItem";
/// CMSが置くルートのフィールド（訂正フィード）。記事の型の訂正履歴のフィールドも同じ名前。
pub const CORRECTIONS_FIELD: &str = "corrections";

/// CMSが置くルートのフィールド（AI向けの目録と、学習への利用を拒否した記事のURL。07-ai-delivery.md）。
pub const AI_CATALOG_FIELD: &str = "aiCatalog";
pub const AI_TRAINING_OPT_OUTS_FIELD: &str = "aiTrainingOptOuts";
/// 公開URLで記事のMarkdown版を返すルートのフィールド（連携部品が `<記事のURL>.md` を返すため）。
pub const AI_MARKDOWN_BY_URL_FIELD: &str = "aiMarkdownByUrl";
/// サイトマップを作るための、公開中の記事の一覧（M5、05-urls-and-redirects.md「サイトマップ」）。
pub const SITEMAP_FIELD: &str = "sitemap";
pub const SITEMAP_ENTRY_TYPE: &str = "YomiSitemapEntry";
/// 公開版の署名の公開鍵の一覧（M5、06-corrections-and-freshness.md「改ざんの検知」）。
pub const SIGNING_KEYS_FIELD: &str = "signingKeys";
pub const SIGNING_KEY_TYPE: &str = "YomiSigningKey";
/// 記事の型のCMSのフィールド（公開版の署名。M5）と、その型。
pub const VERSION_SIGNATURE_FIELD: &str = "versionSignature";
pub const VERSION_SIGNATURE_TYPE: &str = "YomiVersionSignature";
/// サイト内検索（M3、08-search-and-related.md）。
pub const SEARCH_FIELD: &str = "search";
pub const SEARCH_RESULT_TYPE: &str = "YomiSearchResult";
pub const SEARCH_HIT_TYPE: &str = "YomiSearchHit";
pub const SEARCH_AVAILABILITY_TYPE: &str = "YomiSearchAvailability";
pub const SEARCH_MODE_TYPE: &str = "YomiSearchMode";
pub const SEARCH_MATCH_TYPE: &str = "YomiSearchMatch";
/// 回答API（M4、09-qa-chatbot.md）。まとめて返す Query のフィールドと、判定先行のストリーミングの Subscription のフィールド。
pub const ANSWER_FIELD: &str = "answer";
pub const ANSWER_STREAM_FIELD: &str = "answerStream";
/// 回答のフィールドの、訪問者の識別子の引数（訪問者ごとの回数制限。13-security.md「チャットボットへの悪用」）。
pub const VISITOR_ID_ARG: &str = "visitorId";
/// フィールドの引数の名前。スキーマの形とリゾルバーで同じものを使う（名前を変えたときに、片方だけ古い名前を読むことがないように）。
pub const ID_ARG: &str = "id";
pub const SLUG_ARG: &str = "slug";
pub const LOCALE_ARG: &str = "locale";
pub const LIMIT_ARG: &str = "limit";
pub const OFFSET_ARG: &str = "offset";
pub const AFTER_ARG: &str = "after";
pub const FIRST_ARG: &str = "first";
pub const URL_ARG: &str = "url";
pub const TEXT_ARG: &str = "text";
pub const MODE_ARG: &str = "mode";
/// 画像の URL の、変換の幅と形式の引数。
pub const WIDTH_ARG: &str = "width";
pub const FORMAT_ARG: &str = "format";
pub const QUESTION_ARG: &str = "question";
pub const SUBSCRIPTION_TYPE: &str = "Subscription";
pub const ANSWER_TYPE: &str = "YomiAnswer";
pub const ANSWER_STATUS_TYPE: &str = "YomiAnswerStatus";
pub const ANSWER_SOURCE_TYPE: &str = "YomiAnswerSource";
pub const ANSWER_EVENT_TYPE: &str = "YomiAnswerEvent";
pub const ANSWER_VERDICT_TYPE: &str = "YomiAnswerVerdict";
pub const ANSWER_DELTA_TYPE: &str = "YomiAnswerDelta";
pub const ANSWER_FINAL_TYPE: &str = "YomiAnswerFinal";
/// 記事の型のCMSのフィールド（関連記事。M3）。テンプレートのフィールド名（英小文字・数字・_）とはぶつからない。
pub const RELATED_ENTRIES_FIELD: &str = "relatedEntries";
pub const RELATED_ENTRY_TYPE: &str = "YomiRelatedEntry";
pub const AI_CATALOG_ITEM_TYPE: &str = "YomiAiCatalogItem";
/// 記事の型のCMSのフィールド（AI向けのMarkdown版）。本文のフィールド `ai` の `aiMarkdown` とぶつかる。
pub const AI_MARKDOWN_FIELD: &str = "aiMarkdown";

/// 記事の型のCMSのフィールドのうち、テンプレートのフィールド名（英小文字・数字・_）とぶつかりうるもの。
/// `versionSignature` は大文字を含むのでぶつからないが、予約名として決めたもの（06-corrections-and-freshness.md「改ざんの検知」）。
pub const RESERVED_FIELDS: [&str; 6] = [
    "id",
    "locale",
    "url",
    "alternates",
    CORRECTIONS_FIELD,
    VERSION_SIGNATURE_FIELD,
];

/// GraphQLの組み込みの型と、CMSが使う型の名前。
const RESERVED_TYPES: [&str; 10] = [
    QUERY_TYPE,
    "Mutation",
    "Subscription",
    "String",
    "Int",
    "Float",
    "Boolean",
    "ID",
    JSON_SCALAR,
    ALTERNATE_TYPE,
];

fn parts(name: &str) -> impl Iterator<Item = &str> {
    name.split('_').filter(|p| !p.is_empty())
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
        None => String::new(),
    }
}

/// 型の名前（`blog_post` → `BlogPost`）。
pub fn type_name(content_type: &str) -> String {
    parts(content_type).map(capitalize).collect()
}

/// 1件を返すフィールドの名前（`blog_post` → `blogPost`）。
pub fn single(content_type: &str) -> String {
    let mut it = parts(content_type);
    let first = it.next().unwrap_or_default().to_owned();
    first + &it.map(capitalize).collect::<String>()
}

/// グループのフィールドの各件の型の名前（`post` の `faq` → `PostFaqItem`）。
pub fn group_item_type(content_type: &str, field: &str) -> String {
    format!(
        "{}{}Item",
        type_name(content_type),
        parts(field).map(capitalize).collect::<String>()
    )
}

pub fn by_slug(content_type: &str) -> String {
    format!("{}BySlug", single(content_type))
}

pub fn list(content_type: &str) -> String {
    format!("{}List", single(content_type))
}

/// 一覧の絞り込みの入力の型の名前（`blog_post` → `BlogPostWhere`。M5）。
pub fn where_type(content_type: &str) -> String {
    format!("{}Where", type_name(content_type))
}

/// 一覧の並べ替えの入力の型の名前（`blog_post` → `BlogPostOrderBy`。M5）。
pub fn order_by_type(content_type: &str) -> String {
    format!("{}OrderBy", type_name(content_type))
}

/// 名前のぶつかりを調べる（マニフェストの検査から呼ぶ）。
pub fn problems(m: &Manifest) -> Vec<String> {
    let mut problems = Vec::new();
    let mut types = BTreeSet::new();
    let mut roots = BTreeSet::from([
        REDIRECTS_FIELD.to_owned(),
        CORRECTIONS_FIELD.to_owned(),
        AI_CATALOG_FIELD.to_owned(),
        AI_TRAINING_OPT_OUTS_FIELD.to_owned(),
        AI_MARKDOWN_BY_URL_FIELD.to_owned(),
        SITEMAP_FIELD.to_owned(),
        SIGNING_KEYS_FIELD.to_owned(),
        SEARCH_FIELD.to_owned(),
        ANSWER_FIELD.to_owned(),
    ]);
    for (i, ct) in m.content_types.iter().enumerate() {
        let t = type_name(&ct.name);
        if RESERVED_TYPES.contains(&t.as_str()) || t.starts_with("Yomi") || !types.insert(t) {
            problems.push(format!(
                "contentTypes[{i}].name: the GraphQL type name derived from it is reserved or used by another content type"
            ));
        }
        for root in [single(&ct.name), by_slug(&ct.name), list(&ct.name)] {
            if !roots.insert(root) {
                problems.push(format!(
                    "contentTypes[{i}].name: a GraphQL query name derived from it is used by another content type"
                ));
            }
        }
        for (j, f) in ct.fields.iter().enumerate() {
            if f.kind == crate::manifest::FieldType::Group {
                let t = group_item_type(&ct.name, &f.name);
                if RESERVED_TYPES.contains(&t.as_str()) || !types.insert(t) {
                    problems.push(format!(
                        "contentTypes[{i}].fields[{j}].name: the GraphQL type name of its items is used by another type"
                    ));
                }
            }
            // 本文のフィールドは `<名前>Html`・`<名前>Markdown` も置く
            if f.kind == crate::manifest::FieldType::Richtext
                && format!("{}Markdown", f.name) == AI_MARKDOWN_FIELD
            {
                problems.push(format!(
                    "contentTypes[{i}].fields[{j}].name: `{}Markdown` is reserved for the field the CMS provides",
                    f.name
                ));
            }
            if RESERVED_FIELDS.contains(&f.name.as_str()) {
                problems.push(format!(
                    "contentTypes[{i}].fields[{j}].name: `{}` is reserved for the field the CMS provides",
                    f.name
                ));
            }
        }
    }
    // 一覧の絞り込みと並べ替えの入力の型（`<型>Where`・`<型>OrderBy`）は、ほかのコンテンツタイプの型とぶつけない
    // （グループの各件の型は `Item` で終わるので、ぶつからない）
    for (i, ct) in m.content_types.iter().enumerate() {
        if types.contains(&where_type(&ct.name)) || types.contains(&order_by_type(&ct.name)) {
            problems.push(format!(
                "contentTypes[{i}].name: the GraphQL input type names for filtering and sorting its list are used by another content type"
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(type_name("post"), "Post");
        assert_eq!(type_name("blog_post_2"), "BlogPost2");
        assert_eq!(single("blog_post"), "blogPost");
        assert_eq!(by_slug("post"), "postBySlug");
        assert_eq!(list("blog_post"), "blogPostList");
        assert_eq!(where_type("blog_post"), "BlogPostWhere");
        assert_eq!(order_by_type("blog_post"), "BlogPostOrderBy");
        assert_eq!(
            group_item_type("blog_post", "faq_items"),
            "BlogPostFaqItemsItem"
        );
    }

    #[test]
    fn collisions_are_reported() {
        let mut m = crate::testing::sample();
        assert!(problems(&m).is_empty());
        let mut other = m.content_types[0].clone();
        other.name = "post_list".into();
        m.content_types.push(other.clone());
        assert!(!problems(&m).is_empty(), "postList collides");
        m.content_types.pop();
        other.name = "redirects".into();
        m.content_types.push(other.clone());
        assert!(!problems(&m).is_empty(), "redirects is reserved");
        m.content_types.pop();
        other.name = "corrections".into();
        m.content_types.push(other.clone());
        assert!(!problems(&m).is_empty(), "corrections is reserved");
        m.content_types.pop();
        other.name = "ai_catalog".into();
        m.content_types.push(other.clone());
        assert!(!problems(&m).is_empty(), "aiCatalog is reserved");
        m.content_types.pop();
        other.name = "query".into();
        m.content_types.push(other.clone());
        assert!(!problems(&m).is_empty(), "Query is reserved");
        m.content_types.pop();
        // 一覧の絞り込みと並べ替えの入力の型の名前が、ほかのコンテンツタイプの型の名前とぶつかる
        for name in ["post_where", "post_order_by"] {
            other.name = name.into();
            m.content_types.push(other.clone());
            assert!(!problems(&m).is_empty(), "{name} collides");
            m.content_types.pop();
        }
        // グループの各件の型の名前が、ほかのコンテンツタイプの型の名前とぶつかる
        let mut faq = m.content_types[0].clone();
        faq.name = "post_faq_item".into();
        m.content_types.push(faq);
        m.content_types[0].fields.push(
            serde_json::from_value(serde_json::json!(
                {"name": "faq", "type": "group", "fields": [{"name": "q", "type": "text"}]}
            ))
            .unwrap(),
        );
        assert!(!problems(&m).is_empty(), "PostFaqItem collides");
        m.content_types.pop();
        m.content_types[0].fields.pop();
        m.content_types[0].fields[0].name = "url".into();
        assert!(!problems(&m).is_empty(), "url is reserved");
    }
}
