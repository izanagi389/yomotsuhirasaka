//! 記事のどの値をDBから読むか。
//!
//! 版のフィールドの値（`versions.fields`）と本文の変換結果（`versions.rendered`）は大きいので、クエリが選んだフィールドの
//! 分だけを読む（選んでいなければ、その列に触れない）。一覧や参照では、件数の分だけ効く。
//!
//! ここが知らない名前のフィールドが選ばれたら、すべて読む。記事の型にフィールドを足してここに足し忘れても、
//! 遅くなるだけで、値が欠けることはない。

use crate::schema::manifest::{ContentType, FieldType, Manifest};

/// 版の値を使わない、CMSが決めるフィールド。リゾルバーが `Entry` の `fields` か `rendered` を使うように変えたら、
/// ここから外す（外し忘れると、値が欠ける）。
const WITHOUT_VERSION_VALUES: [&str; 16] = [
    "__typename",
    "id",
    "locale",
    "url",
    "publishedAt",
    "firstPublishedAt",
    "translationGroupId",
    "alternates",
    "relatedEntries",
    "corrections",
    "deletedAnchors",
    "lastVerifiedAt",
    "reviewDueAt",
    "reviewExpired",
    "aiTrainingOptOut",
    "versionSignature",
];

/// 読む値。`None` はすべて、空はなし（SQL のパラメーターにそのまま渡す）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Needs {
    /// `versions.fields` のキー。
    pub fields: Option<Vec<String>>,
    /// `versions.rendered` のキー。
    pub rendered: Option<Vec<String>>,
}

impl Needs {
    /// すべての値。
    pub const ALL: Self = Self {
        fields: None,
        rendered: None,
    };

    /// 版の値は読まない（IDやURLなど、記事の行の値だけを使う）。
    pub const NOTHING: Self = Self {
        fields: Some(Vec::new()),
        rendered: Some(Vec::new()),
    };

    /// 見出し（記事の見出しと、AI向けの素材の見出し）だけ。どのコンテンツタイプの記事が混ざっていてもよい。
    pub fn titles(manifest: &Manifest) -> Self {
        let mut titles = Vec::new();
        for ct in &manifest.content_types {
            let for_ai = ct.ai_markdown.as_ref().map(|ai| &ai.title);
            for title in ct.title_field.iter().chain(for_ai) {
                add(&mut titles, title);
            }
        }
        Self {
            fields: Some(titles),
            rendered: Some(Vec::new()),
        }
    }

    /// 記事の型 `ct` で選んだフィールドの名前（別名ではなく元の名前）から決める。
    pub fn of<'a>(ct: &ContentType, selected: impl IntoIterator<Item = &'a str>) -> Self {
        let (mut fields, mut rendered) = (Vec::new(), Vec::new());
        for name in selected {
            if WITHOUT_VERSION_VALUES.contains(&name) {
                continue;
            }
            if ct.fields.iter().any(|f| f.name == name) {
                add(&mut fields, name);
            } else if name == "readingTime" {
                for body in bodies(ct) {
                    add(&mut rendered, body);
                }
            } else if let Some(body) = bodies(ct).find(|body| is_rendering_of(body, name)) {
                add(&mut rendered, body);
            } else {
                return Self::ALL;
            }
        }
        Self {
            fields: whole_with_every_body(ct, fields),
            rendered: whole_with_every_body(ct, rendered),
        }
    }
}

/// 本文のフィールドをすべて使うなら、列ごと読む。大きいのはほとんどが本文なので、キーを選ぶ手間のほうが高くつく
/// （計測では、約1.8倍の時間がかかった）。
fn whole_with_every_body(ct: &ContentType, keys: Vec<String>) -> Option<Vec<String>> {
    let has_bodies = bodies(ct).next().is_some();
    let every_body = bodies(ct).all(|body| keys.iter().any(|key| key == body));
    (!(has_bodies && every_body)).then_some(keys)
}

/// 本文のフィールドの名前。
fn bodies(ct: &ContentType) -> impl Iterator<Item = &str> {
    ct.fields
        .iter()
        .filter(|f| f.kind == FieldType::Richtext)
        .map(|f| f.name.as_str())
}

/// `name` が、本文のフィールド `body` を変換したもの（`<名前>Html`・`<名前>Markdown`）か。
fn is_rendering_of(body: &str, name: &str) -> bool {
    matches!(name.strip_prefix(body), Some("Html" | "Markdown"))
}

fn add(keys: &mut Vec<String>, key: &str) {
    if !keys.iter().any(|k| k == key) {
        keys.push(key.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post() -> ContentType {
        serde_json::from_value(serde_json::json!({
            "name": "post",
            "urlTemplate": "https://site.example.test/{locale}/{slug}",
            "listLimit": 5,
            "fields": [
                { "name": "title", "type": "text" },
                { "name": "body", "type": "richtext" },
                { "name": "note", "type": "richtext" },
            ],
        }))
        .unwrap()
    }

    fn keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    /// 選んだフィールドに使う値だけを読む。
    #[test]
    fn only_the_selected_values_are_needed() {
        for (selected, fields, rendered) in [
            (&["id", "url", "__typename"][..], &[][..], &[][..]),
            (&["title", "title"], &["title"], &[]),
            (&["body", "bodyHtml", "bodyMarkdown"], &["body"], &["body"]),
        ] {
            let needs = Needs::of(&post(), selected.iter().copied());
            let expected = Needs {
                fields: Some(keys(fields)),
                rendered: Some(keys(rendered)),
            };
            assert_eq!(needs, expected, "{selected:?}");
        }
    }

    /// 本文をすべて使うときは、キーを選ばずに列ごと読む。
    #[test]
    fn a_column_is_read_whole_when_every_body_is_used() {
        let needs = Needs::of(&post(), ["title", "readingTime"]);
        let expected = Needs {
            fields: Some(keys(&["title"])),
            rendered: None,
        };
        assert_eq!(needs, expected);
        let needs = Needs::of(&post(), ["body", "note"]);
        assert_eq!((needs.fields, needs.rendered), (None, Some(Vec::new())));
        let mut plain = post();
        plain.fields.retain(|f| f.kind != FieldType::Richtext);
        assert_eq!(Needs::of(&plain, ["id"]), Needs::NOTHING);
    }

    /// 何を使うか決めていない名前（Markdown 版や、足し忘れたフィールド）があれば、すべて読む。
    #[test]
    fn unknown_names_need_everything() {
        for name in ["aiMarkdown", "titleHtml", "newField"] {
            assert_eq!(Needs::of(&post(), ["id", name]), Needs::ALL, "{name}");
        }
    }
}
