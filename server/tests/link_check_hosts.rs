//! リンクと引用元の見張りの、ホストごとの状態（同じホストへの間隔と robots.txt の覚え）の結合テスト（本物のPostgreSQL）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use std::time::Duration;

use common::server::*;
use common::with_scratch;
use url::Url;
use yomi_server::link_check::hosts::{self, CachedRobots, Origin};
use yomi_server::link_check::robots::Rules;

fn origin(url: &str) -> Origin {
    Origin::of(&Url::parse(url).unwrap()).unwrap()
}

#[tokio::test]
async fn one_request_per_interval_per_host_across_processes() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let pool = &server.pool;
        let a = origin("https://example.com/a");
        let interval = Duration::from_secs(5);
        assert!(
            hosts::try_reserve(pool, &a, interval)
                .await
                .unwrap()
                .is_ok()
        );
        // 同じホストは、別のパスや別のプロセス（同じDB）からでも、間隔の間は送れない
        let wait = hosts::try_reserve(pool, &origin("https://EXAMPLE.com/b"), interval)
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            wait > Duration::from_secs(3) && wait <= interval,
            "{wait:?}"
        );
        // ほかのホスト（ポートが違うものを含む）は止まらない
        assert!(
            hosts::try_reserve(pool, &origin("https://example.com:8443/"), interval)
                .await
                .unwrap()
                .is_ok()
        );
        assert!(
            hosts::try_reserve(pool, &origin("https://example.org/"), interval)
                .await
                .unwrap()
                .is_ok()
        );
        // 間隔が過ぎたら送れる
        let short = origin("https://short.example/");
        let ms = Duration::from_millis(300);
        assert!(hosts::try_reserve(pool, &short, ms).await.unwrap().is_ok());
        assert!(hosts::try_reserve(pool, &short, ms).await.unwrap().is_err());
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(hosts::try_reserve(pool, &short, ms).await.unwrap().is_ok());
    })
    .await;
}

#[tokio::test]
async fn robots_results_are_remembered_for_a_day() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let pool = &server.pool;
        let a = origin("https://example.com/");
        assert_eq!(hosts::cached_robots(pool, &a).await.unwrap(), None);
        let rules = Rules::parse(b"User-agent: *\nDisallow: /private\n", "yomi-link-check");
        hosts::store_robots(pool, &a, &CachedRobots::Rules(rules.clone()))
            .await
            .unwrap();
        let Some(CachedRobots::Rules(back)) = hosts::cached_robots(pool, &a).await.unwrap() else {
            panic!("robots.txt rules are not remembered");
        };
        assert_eq!(back, rules);
        assert!(!back.allows("/private/x"));
        // リダイレクトした結果も覚える（間隔の行と同じ行に書く）
        let b = origin("https://redirecting.example/");
        assert!(hosts::try_reserve(pool, &b, Duration::from_secs(5))
            .await
            .unwrap()
            .is_ok());
        hosts::store_robots(pool, &b, &CachedRobots::NotReadable).await.unwrap();
        assert_eq!(
            hosts::cached_robots(pool, &b).await.unwrap(),
            Some(CachedRobots::NotReadable)
        );
        // 24時間より古い結果は使わない
        sqlx::query("UPDATE yomi.link_check_hosts SET robots_fetched_at = now() - interval '25 hours'")
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(hosts::cached_robots(pool, &a).await.unwrap(), None);
        // しばらく使われていない行は消える
        sqlx::query("UPDATE yomi.link_check_hosts SET next_request_at = now() - interval '3 days', robots_fetched_at = now() - interval '3 days'")
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(hosts::sweep(pool).await.unwrap(), 2);
    })
    .await;
}
