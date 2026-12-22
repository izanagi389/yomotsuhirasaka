//! 本文から、見張るリンクを取り出す（06-corrections-and-freshness.md「リンクと引用元の見張り」の「確かめる対象」）。

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use url::Url;

use super::hosts::Origin;
use crate::content::groups;
use crate::schema::manifest::{ContentType, FieldType, Manifest};

/// 見張るリンク1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// 本文に書かれた URL（フラグメントを除く）。
    pub url: String,
    /// 確かめる先のホスト（`Origin::key`）。HTTPS でなければ None（確かめない）。
    pub host: Option<String>,
}

impl Link {
    pub fn hash(&self) -> [u8; 32] {
        hash(&self.url)
    }
}

/// URL のハッシュ（`link_checks` の主キー）。
pub fn hash(url: &str) -> [u8; 32] {
    Sha256::digest(url.as_bytes()).into()
}

/// URL のテンプレートのホストに `{slug}` があるときに、代わりに入れて解釈するラベル。
const SLUG_LABEL: &str = "yomi-any-slug";

/// 自分のサイトのホスト（すべてのコンテンツタイプの URL のテンプレートから）。
/// ホストに `{slug}` を差し込むものは、その前後（どんなスラッグでも一致する）。
pub struct OwnHosts(Vec<(String, Option<String>)>);

impl OwnHosts {
    pub fn of(manifest: &Manifest) -> Self {
        let mut out = Vec::new();
        for ct in &manifest.content_types {
            // ホスト名にロケールを差し込むテンプレートもある
            for locale in &manifest.locales {
                let url = ct
                    .url_template
                    .replace("{locale}", locale)
                    .replace("{slug}", SLUG_LABEL);
                if let Some(host) = Url::parse(&url).ok().as_ref().and_then(host_name) {
                    out.push(match host.split_once(SLUG_LABEL) {
                        Some((before, after)) => (before.to_owned(), Some(after.to_owned())),
                        None => (host, None),
                    });
                }
            }
        }
        Self(out)
    }

    fn contains(&self, host: &str) -> bool {
        self.0.iter().any(|(start, end)| match end {
            None => host == start,
            Some(end) => host
                .strip_prefix(start.as_str())
                .and_then(|h| h.strip_suffix(end.as_str()))
                .is_some_and(|slug| !slug.is_empty() && !slug.contains('.')),
        })
    }
}

/// 記事のフィールドの本文にある、外部へのリンク（重複を除く）。相対パス・`#`・`mailto:`・`tel:`・自分のサイト・埋め込みは含めない。
pub fn in_fields(
    manifest: &Manifest,
    content_type: &str,
    fields: &Map<String, Value>,
    own: &OwnHosts,
) -> Vec<Link> {
    manifest
        .content_type(content_type)
        .map(|ct| in_type(ct, fields, own))
        .unwrap_or_default()
}

/// これから公開するフィールドの、見張るリンク。
pub fn in_published(
    manifest: &Manifest,
    ct: &ContentType,
    fields: &Map<String, Value>,
) -> Vec<Link> {
    in_type(ct, fields, &OwnHosts::of(manifest))
}

fn in_type(ct: &ContentType, fields: &Map<String, Value>, own: &OwnHosts) -> Vec<Link> {
    let mut hrefs = Vec::new();
    for leaf in groups::leaves(&ct.fields, fields) {
        if leaf.field.kind == FieldType::Richtext {
            collect_hrefs(leaf.value, &mut hrefs);
        }
    }
    let mut links = BTreeMap::new();
    for link in hrefs.into_iter().filter_map(|href| external(href, own)) {
        links.entry(link.url.clone()).or_insert(link);
    }
    links.into_values().collect()
}

fn collect_hrefs<'a>(node: &'a Value, out: &mut Vec<&'a str>) {
    let items = |key: &str| {
        node.get(key)
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    for mark in items("marks") {
        if mark.get("type").and_then(Value::as_str) == Some("link")
            && let Some(href) = mark.pointer("/attrs/href").and_then(Value::as_str)
        {
            out.push(href);
        }
    }
    for child in items("content") {
        collect_hrefs(child, out);
    }
}

fn external(href: &str, own: &OwnHosts) -> Option<Link> {
    let without_fragment = href.split('#').next().unwrap_or_default();
    // 相対パスは解釈できないので、ここで除かれる
    let url = Url::parse(without_fragment).ok()?;
    if !matches!(url.scheme(), "http" | "https") || own.contains(&host_name(&url)?) {
        return None;
    }
    Some(Link {
        url: without_fragment.to_owned(),
        host: Origin::of(&url).map(|o| o.key().to_owned()),
    })
}

fn host_name(url: &Url) -> Option<String> {
    Some(url.host_str()?.trim_end_matches('.').to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> Manifest {
        serde_json::from_value(json!({
            "locales": ["ja", "en"], "defaultLocale": "ja",
            "body": {"nodes": [], "marks": [], "embedProviders": []},
            "contentTypes": [{
                "name": "post", "urlTemplate": "https://{locale}.site.example/{slug}", "listLimit": 5,
                "fields": [
                    {"name": "slug", "type": "slug", "required": true},
                    {"name": "note", "type": "text"},
                    {"name": "body", "type": "richtext"}
                ]
            }]
        }))
        .unwrap()
    }

    fn body(hrefs: &[&str]) -> Value {
        let texts: Vec<Value> = hrefs
            .iter()
            .map(|h| json!({"type": "text", "text": "x", "marks": [{"type": "bold"}, {"type": "link", "attrs": {"href": h}}]}))
            .collect();
        json!({"type": "doc", "content": [{"type": "paragraph", "content": texts}]})
    }

    #[test]
    fn collects_external_links_once() {
        let m = manifest();
        let fields = json!({
            "slug": "a",
            "note": "https://text.example/",
            "body": body(&[
                "https://a.example/x#one", "https://a.example/x#two", "http://plain.example/",
                "/relative", "#anchor", "./x", "mailto:a@example.com", "tel:123",
                "https://JA.site.example/own", "https://en.site.example./own",
                "https://other.site.example:8443/y",
            ]),
        });
        let links = in_fields(&m, "post", fields.as_object().unwrap(), &OwnHosts::of(&m));
        let got: Vec<(&str, Option<&str>)> = links
            .iter()
            .map(|l| (l.url.as_str(), l.host.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("http://plain.example/", None),
                ("https://a.example/x", Some("a.example:443")),
                (
                    "https://other.site.example:8443/y",
                    Some("other.site.example:8443")
                ),
            ]
        );
    }

    #[test]
    fn own_hosts_may_contain_the_slug() {
        let mut m = manifest();
        m.content_types[0].url_template = "https://{slug}.blog.example/".to_owned();
        let own = OwnHosts::of(&m);
        assert!(own.contains("my-post.blog.example"));
        for other in [
            "blog.example",
            "a.b.blog.example",
            "blog.example.evil.example",
        ] {
            assert!(!own.contains(other), "{other}");
        }
    }
}
