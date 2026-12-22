//! `robots.txt` の読み取り（RFC 9309。06-corrections-and-freshness.md「リンクと引用元の見張り」）。
//!
//! 暗号ではないので自前で書く（決定の細部）。見張りが名乗る名前（[`super::PRODUCT_TOKEN`]）に効く規則だけを取り出す。
//!
//! - 名前に合うグループがあれば、それらの規則をすべて合わせる。なければ `*` のグループを合わせる。どちらもなければ全部を許す。
//! - 一番長く合うパターンが勝つ。同じ長さなら Allow が勝つ。`*` は任意の文字列、末尾の `$` は終わりに合う。
//! - `/robots.txt` そのものは、いつも許す。
//! - 先頭の [`MAX_BYTES`] だけを読む（RFC 9309 は少なくとも 500 KiB を読むことを求める）。

use serde::{Deserialize, Serialize};

/// 読む大きさの上限（バイト）。超えた分は捨てて、先頭で判定する。
pub const MAX_BYTES: usize = 500 * 1024;

/// 規則の1行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub allow: bool,
    /// 正規化したパターン（[`normalize`]）。
    pub pattern: String,
}

/// 見張りに効く規則の集まり。空なら全部を許す。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rules(Vec<Rule>);

impl Rules {
    /// 全部を許す（`robots.txt` がない、など）。
    pub fn allow_all() -> Self {
        Self::default()
    }

    /// `robots.txt` の中身から、`product_token` に効く規則を取り出す。
    /// UTF-8 でないバイトも、そのままパーセントエンコードして比べる（置き換え文字に化けて規則が効かなくならないように）。
    pub fn parse(body: &[u8], product_token: &str) -> Self {
        let body = truncate(body);
        let body = body.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(body);
        let mut groups: Vec<Group> = Vec::new();
        let mut current = Group::default();
        let mut in_rules = false;
        for line in body.split(|b| matches!(b, b'\n' | b'\r')) {
            let Some((key, value)) = split_line(line) else {
                continue;
            };
            match key.as_str() {
                "user-agent" => {
                    // 規則の後の User-agent は、新しいグループの始まり
                    if in_rules {
                        groups.push(std::mem::take(&mut current));
                        in_rules = false;
                    }
                    current.agents.push(agent_token(value));
                }
                "allow" | "disallow" => {
                    // どの User-agent にも属さない規則は無視する
                    if current.agents.is_empty() {
                        continue;
                    }
                    in_rules = true;
                    // 空の Disallow は「何も禁じない」、空の Allow も意味を持たない
                    if !value.is_empty() {
                        current.rules.push(Rule {
                            allow: key == "allow",
                            pattern: normalize_pattern(value),
                        });
                    }
                }
                // Sitemap などは、グループを区切らずに読み飛ばす
                _ => {}
            }
        }
        if !current.agents.is_empty() {
            groups.push(current);
        }
        let token = product_token.to_ascii_lowercase();
        let pick = |name: &str| -> Vec<Rule> {
            groups
                .iter()
                .filter(|g| g.agents.iter().any(|a| a == name))
                .flat_map(|g| g.rules.iter().cloned())
                .collect()
        };
        let own = groups.iter().any(|g| g.agents.contains(&token));
        Self(if own { pick(&token) } else { pick("*") })
    }

    /// URL を見張りが読んでよいか。渡すのは、実際に送る URL のパスとクエリをつなげたもの（`url.path()` と `?` とクエリ。
    /// パーセントエンコードされた形。フラグメントは含めない）。`/` で始まらなければ `/` を前に補う。
    pub fn allows(&self, path_and_query: &str) -> bool {
        let path = normalize(rooted(path_and_query.as_bytes()).as_ref());
        if path == "/robots.txt" {
            return true;
        }
        let mut best: Option<&Rule> = None;
        for rule in self.0.iter().filter(|r| matches(&r.pattern, &path)) {
            best = match best {
                Some(b)
                    if b.pattern.len() > rule.pattern.len()
                        || (b.pattern.len() == rule.pattern.len() && b.allow) =>
                {
                    Some(b)
                }
                _ => Some(rule),
            };
        }
        best.is_none_or(|r| r.allow)
    }
}

/// 1つのグループ（続けて書いた User-agent と、その後の規則）。
#[derive(Debug, Default)]
struct Group {
    /// 小文字にした名前（`*` を含む）。
    agents: Vec<String>,
    rules: Vec<Rule>,
}

/// 先頭の [`MAX_BYTES`] だけにする。上限で切るときは、途中で切れた最後の行を捨てる
/// （`Allow: /public/…` が `Allow: /` に縮むなどして、許す範囲が広がらないように）。
fn truncate(body: &[u8]) -> &[u8] {
    if body.len() <= MAX_BYTES {
        return body;
    }
    let head = &body[..MAX_BYTES];
    match head.iter().rposition(|b| matches!(b, b'\n' | b'\r')) {
        Some(end) => &head[..end],
        None => &[],
    }
}

/// 1行を、小文字の項目名と値に分ける。コメントと空行、`:` のない行は None。
fn split_line(line: &[u8]) -> Option<(String, &[u8])> {
    let line = line.split(|b| *b == b'#').next().unwrap_or_default();
    let colon = line.iter().position(|b| *b == b':')?;
    let key = String::from_utf8_lossy(line[..colon].trim_ascii()).to_ascii_lowercase();
    Some((key, line[colon + 1..].trim_ascii()))
}

/// User-agent の値から、名前の部分（英字・`-`・`_`。または `*`）を取り出して小文字にする。
fn agent_token(value: &[u8]) -> String {
    if value.starts_with(b"*") {
        return "*".to_owned();
    }
    value
        .iter()
        .take_while(|c| c.is_ascii_alphabetic() || matches!(c, b'-' | b'_'))
        .map(|c| char::from(c.to_ascii_lowercase()))
        .collect()
}

/// `/` で始まらないパスやパターンに `/` を補う（`*` で始まるパターンはそのまま）。
fn rooted(s: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if s.starts_with(b"/") || s.starts_with(b"*") {
        std::borrow::Cow::Borrowed(s)
    } else {
        let mut v = Vec::with_capacity(s.len() + 1);
        v.push(b'/');
        v.extend_from_slice(s);
        std::borrow::Cow::Owned(v)
    }
}

/// パターンをそろえる。`/` で始まらないもの（書き手の誤り）は `/` を補って、効く側に読む。
fn normalize_pattern(value: &[u8]) -> String {
    normalize(rooted(value).as_ref())
}

/// パスやパターンを、比べられる形にそろえる。予約されていない文字のパーセントエンコードは戻し、
/// ほかのパーセントエンコードは大文字にし、ASCII の表示できる文字以外はパーセントエンコードする。
pub fn normalize(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%'
            && let Some(v) = bytes
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            if v.is_ascii_alphanumeric() || matches!(v, b'-' | b'.' | b'_' | b'~') {
                out.push(char::from(v));
            } else {
                push_percent(&mut out, v);
            }
            i += 3;
            continue;
        }
        if b.is_ascii_graphic() {
            out.push(char::from(b));
        } else {
            push_percent(&mut out, b);
        }
        i += 1;
    }
    out
}

/// 1バイトを `%XX`（大文字）で書き足す。
fn push_percent(out: &mut String, b: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(char::from(HEX[usize::from(b >> 4)]));
    out.push(char::from(HEX[usize::from(b & 0x0f)]));
}

/// パターンがパスの先頭から合うか（`*` は任意の文字列、末尾の `$` は終わり）。
fn matches(pattern: &str, path: &str) -> bool {
    let (pattern, anchored) = match pattern.strip_suffix('$') {
        Some(p) => (p, true),
        None => (pattern, false),
    };
    let mut pieces = pattern.split('*');
    let first = pieces.next().unwrap_or("");
    let Some(mut rest) = path.strip_prefix(first) else {
        return false;
    };
    let pieces: Vec<&str> = pieces.collect();
    let Some((last, middle)) = pieces.split_last() else {
        // `*` がない
        return !anchored || rest.is_empty();
    };
    // 途中の断片は、いちばん左に合う所を選べばよい（後の断片の選択肢を狭めない）
    for piece in middle {
        match rest.find(piece) {
            Some(at) => rest = &rest[at + piece.len()..],
            None => return false,
        }
    }
    if anchored {
        rest.ends_with(last)
    } else {
        rest.contains(last)
    }
}

/// `robots.txt` の応答の状態コードの扱い。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    /// 2xx: 本文を読む。
    Read,
    /// 3xx と、404・410・429 以外の 4xx: そのホストのリンクは確かめない（2026-12-22 の持ち主の判断）。
    /// リダイレクトはたどらず、401・403 などは「見せない」という相手の返事として扱う（RFC 9309 より厳しい）。
    NotReadable,
    /// 404・410: `robots.txt` がないので、全部を許す。
    AllowAll,
    /// 429・5xx など: その回は送らない（覚えない）。
    Unavailable,
}

impl StatusKind {
    pub fn of(status: u16) -> Self {
        match status {
            200..=299 => Self::Read,
            404 | 410 => Self::AllowAll,
            429 => Self::Unavailable,
            300..=499 => Self::NotReadable,
            _ => Self::Unavailable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const US: &str = "yomi-link-check";

    fn rules(body: &str) -> Rules {
        Rules::parse(body.as_bytes(), US)
    }

    #[test]
    fn picks_our_group_or_the_star_group() {
        let body =
            "User-agent: *\nDisallow: /all\n\nUser-agent: Yomi-Link-Check/1.0\nDisallow: /us\n";
        let r = rules(body);
        assert!(!r.allows("/us/page"));
        // 自分のグループがあれば、`*` のグループは効かない
        assert!(r.allows("/all/page"));
        let r = rules("User-agent: other\nDisallow: /\n\nUser-agent: *\nDisallow: /private\n");
        assert!(!r.allows("/private/x"));
        assert!(r.allows("/public"));
        assert!(rules("User-agent: other\nDisallow: /\n").allows("/anything"));
    }

    #[test]
    fn merges_groups_and_shared_agent_lines() {
        let body = "User-agent: a\nUser-agent: yomi-link-check\nDisallow: /one\n\
                    User-agent: yomi-link-check\nDisallow: /two\n";
        let r = rules(body);
        assert!(!r.allows("/one"));
        assert!(!r.allows("/two"));
        assert!(r.allows("/three"));
    }

    #[test]
    fn longest_match_wins_and_allow_wins_ties() {
        let r =
            rules("User-agent: *\nDisallow: /docs\nAllow: /docs/public\nDisallow: /a\nAllow: /a\n");
        assert!(!r.allows("/docs/secret"));
        assert!(r.allows("/docs/public/x"));
        assert!(r.allows("/a/b"));
    }

    #[test]
    fn wildcards_and_end_anchor() {
        let r =
            rules("User-agent: *\nDisallow: /*.pdf$\nDisallow: /tmp*/cache\nDisallow: /exact$\n");
        assert!(!r.allows("/files/report.pdf"));
        assert!(r.allows("/files/report.pdf?download=1"));
        assert!(!r.allows("/tmp-1/x/cache/y"));
        assert!(r.allows("/tmp-1/x"));
        assert!(!r.allows("/exact"));
        assert!(r.allows("/exact/more"));
        assert!(!rules("User-agent: *\nDisallow: /\n").allows("/"));
        assert!(!rules("User-agent: *\nDisallow: *\n").allows("/x"));
    }

    #[test]
    fn ignores_comments_empty_rules_and_orphans() {
        let body = "\u{feff}Disallow: /orphan\n# comment\nUSER-AGENT: * # all\r\nDisallow:\r\nSitemap: https://x/s.xml\r\nDisallow: /p # private\r\n";
        let r = rules(body);
        assert!(r.allows("/orphan"));
        assert!(!r.allows("/p"));
        assert!(r.allows("/q"));
    }

    #[test]
    fn robots_txt_itself_is_always_allowed() {
        assert!(rules("User-agent: *\nDisallow: /\n").allows("/robots.txt"));
    }

    #[test]
    fn percent_encoding_is_compared_in_one_form() {
        let r = rules("User-agent: *\nDisallow: /caf%c3%a9\nDisallow: /日本\nDisallow: /%7Euser\n");
        assert!(!r.allows("/caf%C3%A9/menu"));
        assert!(!r.allows("/%E6%97%A5%E6%9C%AC/x"));
        assert!(!r.allows("/~user/page"));
        assert_eq!(normalize(b"/a b%2f%41"), "/a%20b%2FA");
    }

    #[test]
    fn a_line_cut_at_the_limit_is_dropped() {
        // 境目で `Allow: /public/…` が `Allow: /` に縮むと、`Disallow: /` と同じ長さで Allow が勝ってしまう
        let mut body = "User-agent: *\nDisallow: /\n".to_owned();
        let allow = "Allow: /";
        body.push_str(&"#".repeat(MAX_BYTES - body.len() - allow.len() - 1));
        body.push('\n');
        body.push_str(allow);
        assert_eq!(body.len(), MAX_BYTES);
        body.push_str("public/long/path\n");
        assert!(body.len() > MAX_BYTES);
        assert!(!rules(&body).allows("/secret"));
        // 名前が境目で切れて、規則のない自分のグループができることもない
        let mut body = "User-agent: *\nDisallow: /\n".to_owned();
        let agent = "User-agent: yomi-link-check";
        body.push_str(&"#".repeat(MAX_BYTES - body.len() - agent.len() - 1));
        body.push('\n');
        body.push_str(agent);
        assert_eq!(body.len(), MAX_BYTES);
        body.push_str("-other\nDisallow: /x\n");
        assert!(body.len() > MAX_BYTES);
        assert!(!rules(&body).allows("/secret"));
    }

    #[test]
    fn paths_and_patterns_without_a_leading_slash() {
        let r = rules("User-agent: *\nDisallow: /\n");
        assert!(!r.allows(""));
        assert!(!r.allows("?q=1"));
        let r = rules("User-agent: *\nDisallow: private\n");
        assert!(!r.allows("/private/x"));
        assert!(r.allows("/public"));
    }

    #[test]
    fn bytes_that_are_not_utf8_still_match() {
        let r = Rules::parse(b"User-agent: *\nDisallow: /caf\xE9\n", US);
        assert!(!r.allows("/caf%E9/menu"));
        assert!(r.allows("/cafe"));
    }

    #[test]
    fn only_a_dollar_and_repeated_stars() {
        let r = rules("User-agent: *\nDisallow: /$\nDisallow: /a**b\n");
        assert!(!r.allows("/"));
        assert!(r.allows("/x"));
        assert!(!r.allows("/a-x-b"));
    }

    #[test]
    fn reads_only_the_first_part() {
        let mut body = "User-agent: *\n".to_owned();
        body.push_str(&"# filler\n".repeat(MAX_BYTES / 9 + 1));
        body.push_str("Disallow: /late\n");
        assert!(body.len() > MAX_BYTES);
        assert!(rules(&body).allows("/late"));
    }

    #[test]
    fn status_kinds() {
        assert_eq!(StatusKind::of(200), StatusKind::Read);
        assert_eq!(StatusKind::of(301), StatusKind::NotReadable);
        assert_eq!(StatusKind::of(404), StatusKind::AllowAll);
        assert_eq!(StatusKind::of(410), StatusKind::AllowAll);
        for status in [400, 401, 403, 451] {
            assert_eq!(StatusKind::of(status), StatusKind::NotReadable, "{status}");
        }
        assert_eq!(StatusKind::of(429), StatusKind::Unavailable);
        assert_eq!(StatusKind::of(503), StatusKind::Unavailable);
    }

    #[test]
    fn rules_round_trip_as_json() {
        let r = rules("User-agent: *\nDisallow: /x\nAllow: /x/y\n");
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<Rules>(&json).unwrap(), r);
    }
}
