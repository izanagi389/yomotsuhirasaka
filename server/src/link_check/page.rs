//! リンク先のページを1回確かめる。応答の本文は、テキストのハッシュを取ったら捨てる（保存しない・ログに出さない）。

use std::time::Duration;

use anyhow::Result;
use hyper::header::{CONTENT_ENCODING, CONTENT_TYPE, HeaderMap};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use url::Url;

use super::hosts::{self, Origin};
use super::judge::{Failure, Seen};
use super::{RobotsVerdict, get, read_prefix, robots_for};
use crate::egress::Egress;

/// 本文を読む大きさの上限。超えた分は読まずに、先頭で判定する。
const MAX_BYTES: usize = 2 * 1024 * 1024;

/// 確かめた結果。
pub enum Checked {
    /// 同じホストへの間隔がまだ空いていないので、何も送っていない（また後で試す）。
    Busy,
    /// この URL の結果。
    Link(Seen),
    /// `robots.txt` の段階で決まった、このホスト全体の結果。URL の数だけ `robots.txt` を取りに行かないように、
    /// 同じホストの残りの URL にも使う。
    Host(Seen),
}

/// URL を確かめる。
pub async fn check(
    egress: &Egress,
    pool: &PgPool,
    url: &str,
    host_interval: Duration,
) -> Result<Checked> {
    let Some((parsed, origin)) = Url::parse(url)
        .ok()
        .and_then(|u| Origin::of(&u).map(|o| (u, o)))
    else {
        return Ok(Checked::Link(Seen::Blocked));
    };
    match robots_for(egress, pool, &origin, host_interval).await? {
        RobotsVerdict::Busy(_) => return Ok(Checked::Busy),
        RobotsVerdict::NotReadable => return Ok(Checked::Host(Seen::DisallowedByRobots)),
        RobotsVerdict::Unavailable => {
            return Ok(Checked::Host(Seen::Failed(Failure::Temporary)));
        }
        RobotsVerdict::Failed(e) => return Ok(Checked::Host(Seen::of_error(e))),
        RobotsVerdict::Rules(rules) => {
            if !rules.allows(&path_and_query(&parsed)) {
                return Ok(Checked::Link(Seen::DisallowedByRobots));
            }
        }
    }
    if hosts::try_reserve(pool, &origin, host_interval)
        .await?
        .is_err()
    {
        return Ok(Checked::Busy);
    }
    fetch(egress, url).await.map(Checked::Link)
}

fn path_and_query(url: &Url) -> String {
    match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    }
}

async fn fetch(egress: &Egress, url: &str) -> Result<Seen> {
    let link_egress = super::link_egress(egress)?;
    let mut stream = match get(&link_egress, url.to_owned()).await {
        Ok(s) => s,
        Err(e) => return Ok(Seen::of_error(e)),
    };
    if let Some(seen) = Seen::of_status(stream.status()) {
        return Ok(seen);
    }
    if !is_plain_html(stream.headers()) {
        return Ok(Seen::Page(None));
    }
    let body = match read_prefix(&mut stream, MAX_BYTES).await {
        Ok(b) => b,
        Err(e) => return Ok(Seen::of_error(e)),
    };
    Ok(Seen::Page(Some(text_hash(&body))))
}

/// テキストを取り出せる HTML の応答か（圧縮されたものは読まない）。
fn is_plain_html(headers: &HeaderMap) -> bool {
    let html = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("text/html"));
    let encoded = headers
        .get(CONTENT_ENCODING)
        .is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"));
    html && !encoded
}

/// タグ・コメント・`script` と `style` の中身を外して空白をそろえたテキストの SHA-256。
///
/// 相手は信用できないので、HTML の木を組み立てない（小さな入力で巨大な木になるものを作れる）。
/// 入力を1回たどるだけで、時間は入力の長さに比例し、メモリは増えない。
/// 結果は比べるだけで表示しないので、HTML の解釈としての正確さは要らない。
fn text_hash(html: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    let mut rest = html;
    while !rest.is_empty() {
        let text_end = find(rest, |s| s[0] == b'<' && starts_markup(s));
        let (text, markup) = rest.split_at(text_end);
        // タグは空白として扱う（タグの間の改行の有無で変わらないように）
        for word in text
            .split(u8::is_ascii_whitespace)
            .filter(|word| !word.is_empty())
        {
            hasher.update(word);
            hasher.update(b" ");
        }
        rest = skip_markup(markup);
    }
    hasher.finalize().into()
}

/// 条件を満たす最初の位置（なければ末尾）。
fn find(s: &[u8], matches: impl Fn(&[u8]) -> bool) -> usize {
    (0..s.len()).find(|&i| matches(&s[i..])).unwrap_or(s.len())
}

fn starts_markup(s: &[u8]) -> bool {
    s.get(1)
        .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?'))
}

/// 先頭のコメントかタグ（`script`・`style` は閉じタグの手前まで）を飛ばす。閉じていなければ末尾まで。
fn skip_markup(s: &[u8]) -> &[u8] {
    if s.starts_with(b"<!--") {
        let end = find(s, |s| s.starts_with(b"-->"));
        return s.get(end + 3..).unwrap_or_default();
    }
    let mut quote = None;
    let mut end = s.len();
    for (i, &c) in s.iter().enumerate() {
        match quote {
            Some(q) if c == q => quote = None,
            None if matches!(c, b'"' | b'\'') => quote = Some(c),
            None if c == b'>' => {
                end = i + 1;
                break;
            }
            _ => {}
        }
    }
    let after = &s[end..];
    for (open, close) in [
        (&b"<script"[..], &b"</script"[..]),
        (&b"<style"[..], &b"</style"[..]),
    ] {
        let named =
            has_prefix(s, open) && s.get(open.len()).is_none_or(|c| !c.is_ascii_alphanumeric());
        if named {
            return &after[find(after, |s| has_prefix(s, close))..];
        }
    }
    after
}

fn has_prefix(s: &[u8], prefix: &[u8]) -> bool {
    s.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_text_counts() {
        let a = text_hash(b"<html><head><style>a{}</style><script>var t=1</script></head><body><p class=x>Hello   world</p></body></html>");
        let b = text_hash(b"<html><head><script>var t=2</script></head><body>\n<p class=y>Hello\nworld</p><!-- 3 --></body></html>");
        let c = text_hash(b"<html><body><p>Hello there</p></body></html>");
        assert_eq!(a, b);
        assert_ne!(a, c);
        // 引用符の中の `>`、大文字の閉じタグ、タグでない `<`、閉じていないもの
        assert_eq!(
            text_hash(b"<a title='1 > 2'>x</a><STYLE>p{}</Style > 1 < 2 <!-- <p>"),
            text_hash(b"x 1 < 2")
        );
        for unclosed in ["x<script>1", "x<p title=\"1", "x<!-- 1"] {
            assert_eq!(
                text_hash(unclosed.as_bytes()),
                text_hash(b"x"),
                "{unclosed}"
            );
        }
    }

    #[test]
    fn hostile_pages_take_linear_time() {
        let formatting: String = (0..10_000).map(|i| format!("<b a={i}>")).collect();
        let pages = [
            formatting + &"<p>x".repeat(100_000),
            "<div>".repeat(MAX_BYTES / 5),
            "<".repeat(MAX_BYTES),
            "<!--".repeat(MAX_BYTES / 4),
            "<script>".repeat(MAX_BYTES / 8),
            "<a '".repeat(MAX_BYTES / 4),
        ];
        let started = std::time::Instant::now();
        for page in &pages {
            text_hash(page.as_bytes());
        }
        // 最適化なしのビルドでも余裕のある上限（長さの2乗なら何分もかかる）
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn html_only() {
        let h = |pairs: &[(&'static str, &'static str)]| -> bool {
            let mut m = HeaderMap::new();
            for (k, v) in pairs {
                m.insert(*k, v.parse().unwrap());
            }
            is_plain_html(&m)
        };
        assert!(h(&[("content-type", "Text/HTML; charset=utf-8")]));
        assert!(!h(&[("content-type", "application/pdf")]));
        assert!(!h(&[
            ("content-type", "text/html"),
            ("content-encoding", "gzip")
        ]));
        assert!(!h(&[]));
    }
}
