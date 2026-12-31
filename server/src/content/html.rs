//! 変換器が出したHTMLの無害化（13-security.md「本文」、INV-CNV-01）。
//!
//! 変換器は本文中の文字列をすべてエスケープするが、カスタムノードの `toHtml` の出力はそのまま入る。そのため、
//! 配信する前に、出力の全体を ammonia（許可リスト方式）に通す。
//! - 許すのは文章の構造の要素だけ。`script`・`style`・`iframe`・`svg`・`math`・フォームなどは許さない
//!   （SVG・MathML を経由した mXSS の報告が続いているため、どちらも使わせない）。
//! - 属性は、要素ごとに必要なものと、`id`・`class`・`title`・`data-*` だけ。`style` とイベントの属性は許さない。
//! - `id` が、サイト側の仕組みが使う名前（`body::reserved_id`）なら省く。保存のときの検証より前に保存した記事と、
//!   カスタムノードの `toHtml` の出力にも効く。
//! - URLは http(s)・mailto・tel と相対パスだけ。リンクには `rel="noopener noreferrer"` を付ける。
//! - 画像の `srcset`・`sizes`（配信のときに足す。02「本文のHTML」）は、決まった形のものだけを残す。ammonia は `srcset` の
//!   URL を確かめないので、ここで http(s) と相対パスの URL と幅の記述（`640w`）だけに限る。

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::OnceLock;

use ammonia::{Builder, UrlRelative};

use super::body::reserved_id;

const TAGS: &[&str] = &[
    "p",
    "br",
    "hr",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "strong",
    "b",
    "em",
    "i",
    "s",
    "del",
    "ins",
    "u",
    "code",
    "pre",
    "kbd",
    "samp",
    "blockquote",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "a",
    "img",
    "span",
    "div",
    "figure",
    "figcaption",
    "table",
    "caption",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "th",
    "td",
    "sup",
    "sub",
    "mark",
    "small",
    "abbr",
    "aside",
    "section",
    "details",
    "summary",
];

fn builder() -> &'static Builder<'static> {
    static BUILDER: OnceLock<Builder<'static>> = OnceLock::new();
    BUILDER.get_or_init(|| {
        let mut b = Builder::empty();
        b.tags(TAGS.iter().copied().collect::<HashSet<_>>())
            .generic_attributes(["id", "class", "title"].into_iter().collect())
            .generic_attribute_prefixes(["data-"].into_iter().collect())
            .add_tag_attributes("a", ["href"])
            .add_tag_attributes("img", ["src", "alt", "width", "height", "srcset", "sizes"])
            .attribute_filter(|element, attribute, value| match (element, attribute) {
                ("img", "srcset") => valid_srcset(value).then_some(Cow::Borrowed(value)),
                ("img", "sizes") => valid_sizes(value).then_some(Cow::Borrowed(value)),
                (_, "id") => (!reserved_id(value)).then_some(Cow::Borrowed(value)),
                _ => Some(Cow::Borrowed(value)),
            })
            .add_tag_attributes("ol", ["start"])
            .add_tag_attributes("th", ["colspan", "rowspan"])
            .add_tag_attributes("td", ["colspan", "rowspan"])
            .url_schemes(["http", "https", "mailto", "tel"].into_iter().collect())
            .url_relative(UrlRelative::PassThrough)
            .link_rel(Some("noopener noreferrer"))
            .strip_comments(true);
        b
    })
}

/// `srcset` が「URL と幅の記述」の並びだけか。URL は http(s) か `/` で始まる相対パス。
fn valid_srcset(value: &str) -> bool {
    !value.trim().is_empty()
        && value.split(',').all(|candidate| {
            let mut parts = candidate.split_ascii_whitespace();
            let (Some(url), Some(width), None) = (parts.next(), parts.next(), parts.next()) else {
                return false;
            };
            let url_ok = (url.starts_with("https://")
                || url.starts_with("http://")
                || (url.starts_with('/') && !url.starts_with("//")))
                && url.bytes().all(|b| b.is_ascii_graphic());
            let width_ok = width
                .strip_suffix('w')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            url_ok && width_ok
        })
}

/// `sizes` がメディア条件と長さだけか（`(max-width: 640px) 100vw, 640px` の形）。
fn valid_sizes(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" ():,.-%".contains(&b))
}

/// HTMLを無害化する。
pub fn sanitize(html: &str) -> String {
    builder().clean(html).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_content_is_removed() {
        for (input, banned) in [
            ("<script>alert(1)</script>x", "<script"),
            ("<img src=x onerror=alert(1)>", "onerror"),
            ("<a href=\"javascript:alert(1)\">a</a>", "javascript:"),
            ("<a href=\"java&#x09;script:alert(1)\">a</a>", "script:"),
            ("<a href=\"data:text/html,x\">a</a>", "data:"),
            ("<div style=\"x\" onclick=\"y\">d</div>", "style"),
            ("<svg><animate onbegin=\"alert(1)\"/></svg>", "animate"),
            (
                "<math><annotation-xml encoding=\"text/html\"><script>1</script></annotation-xml></math>",
                "script",
            ),
            ("<iframe srcdoc=\"x\"></iframe>", "iframe"),
            (
                "<form action=\"javascript:1\"><button>e</button></form>",
                "form",
            ),
            ("<!--<script>1</script>-->", "<!--"),
            (
                "<noscript><p title=\"</noscript><img src=x onerror=alert(1)>\"></noscript>",
                "onerror",
            ),
            ("<style>*{}</style>", "<style"),
        ] {
            let out = sanitize(input);
            assert!(
                !out.to_ascii_lowercase().contains(banned),
                "{input} -> {out}"
            );
        }
    }

    #[test]
    fn only_plain_srcset_and_sizes_are_kept() {
        let ok = "<img src=\"/m/a.png\" srcset=\"/m/a.png?w=320&amp;format=webp 320w, https://e.test/a.png?w=640&amp;format=webp 640w\" sizes=\"(max-width: 800px) 100vw, 800px\">";
        let out = sanitize(ok);
        assert!(
            out.contains("srcset=\"/m/a.png?w=320&amp;format=webp 320w"),
            "{out}"
        );
        assert!(
            out.contains("sizes=\"(max-width: 800px) 100vw, 800px\""),
            "{out}"
        );
        for bad in [
            "<img src=\"/a.png\" srcset=\"javascript:alert(1) 1w\">",
            "<img src=\"/a.png\" srcset=\"data:image/png;base64,AAAA 1w\">",
            "<img src=\"/a.png\" srcset=\"//evil.test/a.png 1w\">",
            "<img src=\"/a.png\" srcset=\"/a.png 2x\">",
            "<img src=\"/a.png\" srcset=\"\">",
        ] {
            assert!(!sanitize(bad).contains("srcset"), "{bad}");
        }
        assert!(!sanitize("<img src=\"/a.png\" sizes=\"x;y\">").contains("sizes"));
        // img のほかの要素には付けない
        assert!(!sanitize("<p srcset=\"/a.png 1w\">x</p>").contains("srcset"));
    }

    #[test]
    fn ids_used_by_site_frameworks_are_removed() {
        let out = sanitize(
            "<h2 id=\"__NUXT_DATA__\">a</h2><div id=\"teleports\">b</div><h2 id=\"old_blog-1\">c</h2>",
        );
        assert_eq!(out, "<h2>a</h2><div>b</div><h2 id=\"old_blog-1\">c</h2>");
    }

    #[test]
    fn structure_is_kept() {
        let html = "<h2 id=\"a\">T</h2><p><a href=\"https://e.test/x\">l</a> <code class=\"language-js\">c</code></p><img src=\"/media/x.png\" alt=\"a\">";
        let out = sanitize(html);
        for keep in [
            "<h2 id=\"a\">",
            "href=\"https://e.test/x\"",
            "rel=\"noopener noreferrer\"",
            "class=\"language-js\"",
            "src=\"/media/x.png\"",
        ] {
            assert!(out.contains(keep), "{keep}: {out}");
        }
    }
}
