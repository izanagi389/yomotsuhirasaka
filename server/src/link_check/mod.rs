//! リンクと引用元の見張り（06-corrections-and-freshness.md「リンクと引用元の見張り」）。
//!
//! 送信はすべて [`crate::egress::Egress::for_link_checks`] を通す（ほかの区分の内部の宛先の例外は効かず、HTTPS だけ、
//! リダイレクトはたどらない。INV-LNK-01）。送る前に、そのホストの `robots.txt` で禁じられていないことを確かめる（INV-LNK-02）。

pub mod hosts;
pub mod judge;
pub mod links;
mod page;
pub mod results;
pub mod robots;
pub mod runner;
pub mod schedule;
pub mod store;

use std::time::Duration;

use anyhow::{Context as _, Result};
use hyper::header::{ACCEPT_ENCODING, HeaderValue, USER_AGENT};
use sqlx::PgPool;

use crate::egress::{Egress, EgressError, EgressRequest, EgressStream, StreamLimits};
use hosts::{CachedRobots, Origin};
use robots::{Rules, StatusKind};

/// 見張りが名乗る名前。`robots.txt` の User-agent と照らす。
pub const PRODUCT_TOKEN: &str = "yomi-link-check";

/// 最初の応答（状態コードとヘッダー）までの待ち。
pub const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(10);
/// 1回の確かめ全体の待ち。
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(30);

/// 送るときの User-Agent（名乗る名前と版だけ。CMSのURLは添えない。2026-12-21 の持ち主の判断）。
pub fn user_agent() -> HeaderValue {
    HeaderValue::from_static(concat!("yomi-link-check/", env!("CARGO_PKG_VERSION")))
}

/// あるホストの `robots.txt` から分かったこと。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RobotsVerdict {
    /// 見張りに効く規則（空なら全部を許す）。
    Rules(Rules),
    /// リダイレクトした・401 や 403 などで断られたので、このホストのリンクは確かめない（24時間後にまた試す）。
    NotReadable,
    /// 429・5xx を返したので、この回は送らない（覚えない）。
    Unavailable,
    /// 送れなかった（宛先を断った、名前解決・接続・TLS の失敗、タイムアウトなど）。この回は送らない。
    Failed(EgressError),
    /// 同じホストへの間隔がまだ空いていない。この時間の後にまた試す。
    Busy(Duration),
}

/// ホストの `robots.txt` を、覚えていればそれを、なければ読みに行って返す。読みに行くときも同じホストへの間隔を守る。
/// 出口のプロキシがホスト名で中継する設定では、見張りを動かさないのでエラーにする。
pub async fn robots_for(
    egress: &Egress,
    pool: &PgPool,
    origin: &Origin,
    host_interval: Duration,
) -> Result<RobotsVerdict> {
    let link_egress = link_egress(egress)?;
    if let Some(cached) = hosts::cached_robots(pool, origin).await? {
        return Ok(match cached {
            CachedRobots::Rules(r) => RobotsVerdict::Rules(r),
            CachedRobots::NotReadable => RobotsVerdict::NotReadable,
        });
    }
    if let Err(wait) = hosts::try_reserve(pool, origin, host_interval).await? {
        return Ok(RobotsVerdict::Busy(wait));
    }
    let fetched = match fetch_robots(&link_egress, origin).await {
        Ok(f) => f,
        Err(e) => return Ok(RobotsVerdict::Failed(e)),
    };
    let cached = match fetched {
        Fetched::Rules(r) => CachedRobots::Rules(r),
        Fetched::NotReadable => CachedRobots::NotReadable,
        Fetched::Unavailable => return Ok(RobotsVerdict::Unavailable),
    };
    hosts::store_robots(pool, origin, &cached).await?;
    Ok(match cached {
        CachedRobots::Rules(r) => RobotsVerdict::Rules(r),
        CachedRobots::NotReadable => RobotsVerdict::NotReadable,
    })
}

/// 見張りの区分の送信の仕組み。出口のプロキシがホスト名で中継する設定ではエラー。
fn link_egress(egress: &Egress) -> Result<Egress> {
    egress
        .for_link_checks()
        .context("link checks are disabled (`egress.proxy.connect_by = \"hostname\"`)")
}

/// 見張りの名乗りで GET し、応答の先頭を受け取る。`link_egress` は見張りの区分の送信の仕組み。
async fn get(link_egress: &Egress, url: String) -> Result<EgressStream, EgressError> {
    let request = EgressRequest {
        method: hyper::Method::GET,
        url,
        headers: vec![
            (USER_AGENT, user_agent()),
            (ACCEPT_ENCODING, HeaderValue::from_static("identity")),
        ],
        body: Vec::new(),
        read_body_limit: None,
    };
    let limits = StreamLimits {
        first_byte: FIRST_BYTE_TIMEOUT,
        idle: TOTAL_TIMEOUT,
        total: TOTAL_TIMEOUT,
        // 上限で読むのをやめる（`read_prefix`）ので、送信の仕組みの上限では止めない
        max_body_bytes: usize::MAX,
    };
    link_egress.send_streaming(request, limits).await
}

/// 本文の先頭の `max` バイトだけを読む。
async fn read_prefix(stream: &mut EgressStream, max: usize) -> Result<Vec<u8>, EgressError> {
    let mut body = Vec::new();
    while body.len() < max {
        let Some(chunk) = stream.next_chunk().await? else {
            break;
        };
        body.extend_from_slice(&chunk);
    }
    // 本文の区切れ方で結果が変わらないように、ちょうどの長さにする
    body.truncate(max);
    Ok(body)
}

/// 読みに行った結果。
enum Fetched {
    Rules(Rules),
    NotReadable,
    Unavailable,
}

/// `robots.txt` を GET し、先頭の [`robots::MAX_BYTES`] だけを読む。`link_egress` は見張りの区分の送信の仕組み。
async fn fetch_robots(link_egress: &Egress, origin: &Origin) -> Result<Fetched, EgressError> {
    let mut stream = get(link_egress, origin.robots_url()).await?;
    match StatusKind::of(stream.status()) {
        StatusKind::NotReadable => return Ok(Fetched::NotReadable),
        StatusKind::AllowAll => return Ok(Fetched::Rules(Rules::allow_all())),
        StatusKind::Unavailable => return Ok(Fetched::Unavailable),
        StatusKind::Read => {}
    }
    // 上限を1バイト超えて読み、途中で切れた最後の行を捨てられるようにする（`Rules::parse`）
    let body = read_prefix(&mut stream, robots::MAX_BYTES + 1).await?;
    Ok(Fetched::Rules(Rules::parse(&body, PRODUCT_TOKEN)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_is_the_product_token_and_version() {
        let ua = user_agent();
        let ua = ua.to_str().unwrap();
        assert_eq!(ua, format!("{PRODUCT_TOKEN}/{}", env!("CARGO_PKG_VERSION")));
    }
}
