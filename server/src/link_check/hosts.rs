//! ホストごとの状態: 同じホストへの間隔と、`robots.txt` の覚え（06-corrections-and-freshness.md「リンクと引用元の見張り」）。
//!
//! 多くのワークスペースが同じサイトを指すので、間隔はインスタンス全体で守る。正本はDBの `yomi.link_check_hosts` に置き、
//! 複数のプロセスで動かしても、同じホストへは間隔に1回しか送らない。

use std::time::Duration;

use anyhow::{Context as _, Result};
use sqlx::PgPool;
use url::Url;

use super::robots::Rules;

/// `robots.txt` を覚えておく時間。
pub const ROBOTS_TTL: Duration = Duration::from_hours(24);
/// これだけ使われていないホストの行は消す。
const IDLE_ROWS: Duration = Duration::from_hours(48);

/// 見張りの単位のホスト（`ホスト名:ポート`、小文字）。`robots.txt` も間隔も、これごとに持つ。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    authority: String,
}

impl Origin {
    /// HTTPS の URL のホストとポート。HTTPS でない・ホストがない URL は None。
    pub fn of(url: &Url) -> Option<Self> {
        if url.scheme() != "https" {
            return None;
        }
        let host = url.host()?.to_string();
        let port = url.port_or_known_default()?;
        // 末尾の `.` の有無で、同じホストの間隔と覚えが分かれないようにする
        let host = host.trim_end_matches('.');
        Some(Self {
            authority: format!("{host}:{port}").to_ascii_lowercase(),
        })
    }

    /// DBの行のキー。
    pub fn key(&self) -> &str {
        &self.authority
    }

    /// このホストの `robots.txt` の URL。
    pub fn robots_url(&self) -> String {
        format!("https://{}/robots.txt", self.authority)
    }
}

/// 覚えている `robots.txt` の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CachedRobots {
    /// 見張りに効く規則（空なら全部を許す）。
    Rules(Rules),
    /// リダイレクトした・401 や 403 などで断られたので、このホストのリンクは確かめない。
    NotReadable,
}

/// このホストへ今送ってよければ、次に送ってよい時刻を `interval` 後にして Ok を返す。
/// まだ早ければ、送ってよくなるまでの時間を Err で返す（何も変えない）。
pub async fn try_reserve(
    pool: &PgPool,
    origin: &Origin,
    interval: Duration,
) -> Result<Result<(), Duration>> {
    let interval_ms = i64::try_from(interval.as_millis()).context("host interval too long")?;
    let reserved: Option<bool> = sqlx::query_scalar(
        "INSERT INTO yomi.link_check_hosts AS h (host, next_request_at)
         VALUES ($1, clock_timestamp() + make_interval(secs => $2::double precision / 1000))
         ON CONFLICT (host) DO UPDATE
            SET next_request_at = EXCLUDED.next_request_at
            WHERE h.next_request_at <= clock_timestamp()
         RETURNING true",
    )
    .bind(origin.key())
    .bind(interval_ms)
    .fetch_optional(pool)
    .await
    .context("reserve link check host slot")?;
    if reserved.is_some() {
        return Ok(Ok(()));
    }
    let wait_ms: Option<i64> = sqlx::query_scalar(
        "SELECT GREATEST(0, CEIL(EXTRACT(EPOCH FROM next_request_at - clock_timestamp()) * 1000))::bigint
         FROM yomi.link_check_hosts WHERE host = $1",
    )
    .bind(origin.key())
    .fetch_optional(pool)
    .await
    .context("read link check host slot")?;
    let wait = u64::try_from(wait_ms.unwrap_or(0)).unwrap_or(0);
    Ok(Err(Duration::from_millis(wait.max(1))))
}

/// [`ROBOTS_TTL`] より新しい `robots.txt` の結果があれば返す。覚えた値が読めなければ（形式が変わったなど）、
/// 覚えていないものとして読み直させる（そのホストの見張りが丸1日止まらないように）。
pub async fn cached_robots(pool: &PgPool, origin: &Origin) -> Result<Option<CachedRobots>> {
    let ttl = ttl_seconds(ROBOTS_TTL);
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT robots_state, robots_rules::text FROM yomi.link_check_hosts
         WHERE host = $1 AND robots_fetched_at > now() - make_interval(secs => $2)",
    )
    .bind(origin.key())
    .bind(ttl)
    .fetch_optional(pool)
    .await
    .context("read cached robots.txt")?;
    let Some((state, rules)) = row else {
        return Ok(None);
    };
    let cached = match (state.as_str(), rules) {
        ("rules", Some(json)) => serde_json::from_str(&json).ok().map(CachedRobots::Rules),
        ("not_readable", None) => Some(CachedRobots::NotReadable),
        _ => None,
    };
    if cached.is_none() {
        tracing::warn!("a remembered robots.txt result is not readable; fetching it again");
    }
    Ok(cached)
}

/// `robots.txt` の結果を覚える（[`try_reserve`] で行ができているとは限らない）。
pub async fn store_robots(pool: &PgPool, origin: &Origin, robots: &CachedRobots) -> Result<()> {
    let (state, rules) = match robots {
        CachedRobots::Rules(r) => (
            "rules",
            Some(serde_json::to_string(r).context("serialize robots.txt rules")?),
        ),
        CachedRobots::NotReadable => ("not_readable", None),
    };
    sqlx::query(
        "INSERT INTO yomi.link_check_hosts (host, next_request_at, robots_fetched_at, robots_state, robots_rules)
         VALUES ($1, now(), now(), $2, $3::jsonb)
         ON CONFLICT (host) DO UPDATE
            SET robots_fetched_at = now(), robots_state = $2, robots_rules = $3::jsonb",
    )
    .bind(origin.key())
    .bind(state)
    .bind(rules)
    .execute(pool)
    .await
    .context("store robots.txt result")?;
    Ok(())
}

/// しばらく使われていないホストの行を消す。消した数を返す。
pub async fn sweep(pool: &PgPool) -> Result<u64> {
    let idle = ttl_seconds(IDLE_ROWS);
    let done = sqlx::query(
        "DELETE FROM yomi.link_check_hosts
         WHERE next_request_at < now() - make_interval(secs => $1)
           AND (robots_fetched_at IS NULL OR robots_fetched_at < now() - make_interval(secs => $1))",
    )
    .bind(idle)
    .execute(pool)
    .await
    .context("sweep link check hosts")?;
    Ok(done.rows_affected())
}

/// 秒数（DBの `make_interval(secs => …)` に渡す）。
fn ttl_seconds(d: Duration) -> f64 {
    d.as_secs_f64()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_https_host_and_port() {
        let o = |u: &str| Origin::of(&Url::parse(u).unwrap());
        assert_eq!(o("https://Example.COM/a").unwrap().key(), "example.com:443");
        assert_eq!(
            o("https://example.com:8443/a").unwrap().key(),
            "example.com:8443"
        );
        assert_eq!(
            o("https://[2001:DB8::1]/a").unwrap().key(),
            "[2001:db8::1]:443"
        );
        assert_eq!(
            o("https://example.com:8443/a").unwrap().robots_url(),
            "https://example.com:8443/robots.txt"
        );
        assert_eq!(
            o("https://example.com./a").unwrap().key(),
            "example.com:443"
        );
        assert!(o("http://example.com/").is_none());
        assert!(o("mailto:a@example.com").is_none());
    }
}
