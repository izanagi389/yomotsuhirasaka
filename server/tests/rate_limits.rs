//! 回数の制限をDBで数える仕組みの結合テスト（本物のPostgreSQL）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::server::*;
use common::with_scratch;
use uuid::Uuid;
use yomi_server::config::AnswerConfig;
use yomi_server::rate_limit::{self, AnswerLimited, RateLimiter, Subject};

#[tokio::test]
async fn limits_are_shared_across_processes() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        // 同じDBを使う2つのプロセスの代わり
        let (first, second) = (
            RateLimiter::new(server.pool.clone()),
            RateLimiter::new(server.pool.clone()),
        );
        let (ws, key) = (Uuid::new_v4(), Uuid::new_v4());
        let subject = Subject::Key { workspace: ws, key };
        let mut accepted = 0;
        for i in 0..9 {
            let limiter = if i % 2 == 0 { &first } else { &second };
            if limiter.check(subject, 4).await.unwrap().is_ok() {
                accepted += 1;
            }
        }
        assert_eq!(accepted, 4);
        // 上限に達したことを知らないプロセスも、DBで数えて断る
        let third = RateLimiter::new(server.pool.clone());
        let wait = third.check(subject, 4).await.unwrap().unwrap_err();
        assert!((1..=60).contains(&wait), "{wait}");
        // ほかのワークスペースは止まらない（INV-TEN-03）
        let other = Subject::Key {
            workspace: Uuid::new_v4(),
            key,
        };
        assert!(first.check(other, 4).await.unwrap().is_ok());
    })
    .await;
}

#[tokio::test]
async fn reaching_the_limit_is_remembered_in_memory() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let limiter = RateLimiter::new(server.pool.clone());
        let subject = Subject::InvalidKeyIp("198.18.0.1".parse().unwrap());
        assert!(limiter.exceeded(subject).is_none());
        assert!(limiter.check(subject, 2).await.unwrap().is_ok());
        assert!(limiter.exceeded(subject).is_none());
        assert!(limiter.check(subject, 2).await.unwrap().is_ok());
        // 上限ちょうどに達したら、次からは数えずに断る
        assert!(limiter.exceeded(subject).is_some());
        sqlx::query("DELETE FROM yomi.rate_limits")
            .execute(&server.pool)
            .await
            .unwrap();
        assert!(limiter.check(subject, 2).await.unwrap().is_err());
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.rate_limits")
            .fetch_one(&server.pool)
            .await
            .unwrap();
        assert_eq!(rows, 0, "the memory copy must reject without counting");
    })
    .await;
}

#[tokio::test]
async fn windows_restart_and_expired_counters_are_swept() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let limiter = RateLimiter::new(server.pool.clone());
        let subject = Subject::AdminUser(Uuid::new_v4());
        assert!(limiter.check(subject, 1).await.unwrap().is_ok());
        // 区切りの終わりを過去にずらす（ほかのプロセスが数えた場合と同じく、メモリの写しのないプロセスで確かめる）
        sqlx::query("UPDATE yomi.rate_limits SET expires_at = now() - interval '1 second'")
            .execute(&server.pool)
            .await
            .unwrap();
        let fresh = RateLimiter::new(server.pool.clone());
        assert!(fresh.check(subject, 1).await.unwrap().is_ok());
        assert!(fresh.check(subject, 1).await.unwrap().is_err());

        sqlx::query("UPDATE yomi.rate_limits SET expires_at = now() - interval '1 second'")
            .execute(&server.pool)
            .await
            .unwrap();
        assert_eq!(rate_limit::sweep(&server.pool).await.unwrap(), 1);
    })
    .await;
}

/// 全体の中の取り分は、全体と同じ区切りで数える。断った試行は、全体も取り分も減らさない。
#[tokio::test]
async fn a_share_follows_the_window_of_the_whole() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let limiter = RateLimiter::new(server.pool.clone());
        let whole = (Subject::AccountMail(Uuid::new_v4()), 4);
        let (a, b) = (
            (Subject::AccountMailWorkspace(Uuid::new_v4()), 3),
            (Subject::AccountMailWorkspace(Uuid::new_v4()), 3),
        );
        let shift = |sql: &'static str| {
            let pool = server.pool.clone();
            async move { sqlx::query(sql).execute(&pool).await.unwrap() }
        };
        assert!(limiter.check_within(whole, b).await.unwrap().is_ok());
        // 全体の区切りの途中で始めても、取り分の区切りは全体と同時に終わる
        shift("UPDATE yomi.rate_limits SET expires_at = now() + interval '10 minutes'").await;
        for _ in 0..3 {
            assert!(limiter.check_within(whole, a).await.unwrap().is_ok());
        }
        for _ in 0..3 {
            let wait = limiter.check_within(whole, a).await.unwrap().unwrap_err();
            assert!((1..=600).contains(&wait), "{wait}");
            // 全体が埋まっている間に断られた試行は、取り分に数えない
            assert!(limiter.check_within(whole, b).await.unwrap().is_err());
        }
        let (rows, windows, counted): (i64, i64, i64) = sqlx::query_as(
            "SELECT count(*), count(DISTINCT expires_at), sum(count)::bigint FROM yomi.rate_limits",
        )
        .fetch_one(&server.pool)
        .await
        .unwrap();
        assert_eq!((rows, windows, counted), (3, 1, 8));

        // 全体の区切りが変わると、取り分もそろって数え直す
        shift("UPDATE yomi.rate_limits SET expires_at = now() - interval '1 second'").await;
        for _ in 0..3 {
            assert!(limiter.check_within(whole, a).await.unwrap().is_ok());
        }
        assert!(limiter.check_within(whole, a).await.unwrap().is_err());
        assert!(limiter.check_within(whole, b).await.unwrap().is_ok());
    })
    .await;
}

// 訪問者の識別子。DBに書かれていないことを確かめるため、ハッシュに偶然含まれない長さにする
// （2文字では、32バイトのハッシュに偶然同じ並びが現れてテストがときどき落ちた）
const VISITOR_1: &str = "visitor-identifier-1";
const VISITOR_2: &str = "visitor-identifier-2";
const VISITOR_3: &str = "visitor-identifier-3";

#[tokio::test]
async fn answers_are_counted_per_key_and_per_visitor() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let limiter = RateLimiter::new(server.pool.clone());
        let limits = AnswerConfig {
            key_requests_per_minute: 5,
            visitor_requests_per_minute: 2,
            visitor_requests_per_day: 3,
            ..AnswerConfig::default()
        };
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let (ka, kb) = (Uuid::new_v4(), Uuid::new_v4());
        let check = |ws, key, visitor| limiter.check_answer(ws, key, visitor, &limits);
        assert!(check(a, ka, Some(VISITOR_1)).await.unwrap().is_ok());
        assert!(check(a, ka, Some(VISITOR_1)).await.unwrap().is_ok());
        assert!(matches!(
            check(a, ka, Some(VISITOR_1)).await.unwrap(),
            Err(AnswerLimited::Visitor(_))
        ));
        // 別の訪問者・識別子なし・別のワークスペースの同じ識別子は止まらない
        assert!(check(a, ka, Some(VISITOR_2)).await.unwrap().is_ok());
        assert!(check(a, ka, None).await.unwrap().is_ok());
        assert!(check(b, kb, Some(VISITOR_1)).await.unwrap().is_ok());
        // キーの上限（訪問者が違っても、キーで数える）。ここまでで ka は5回
        assert!(matches!(
            check(a, ka, Some(VISITOR_3)).await.unwrap(),
            Err(AnswerLimited::Key(_))
        ));
        // 訪問者の識別子もIPアドレスも、DBにはそのまま書かない
        let leaked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM yomi.rate_limits WHERE position($1::bytea in key) > 0",
        )
        .bind(VISITOR_1.as_bytes())
        .fetch_one(&server.pool)
        .await
        .unwrap();
        assert_eq!(leaked, 0);
    })
    .await;
}

#[tokio::test]
async fn visitors_have_a_daily_limit() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let limiter = RateLimiter::new(server.pool.clone());
        let limits = AnswerConfig {
            key_requests_per_minute: 100,
            visitor_requests_per_minute: 100,
            visitor_requests_per_day: 2,
            ..AnswerConfig::default()
        };
        let (ws, key) = (Uuid::new_v4(), Uuid::new_v4());
        for _ in 0..2 {
            assert!(
                limiter
                    .check_answer(ws, key, Some("v"), &limits)
                    .await
                    .unwrap()
                    .is_ok()
            );
        }
        // 1日の上限: 次に試せるまでは、1分より長い
        match limiter
            .check_answer(ws, key, Some("v"), &limits)
            .await
            .unwrap()
        {
            Err(AnswerLimited::Visitor(s)) => assert!(s > 60, "{s}"),
            other => panic!("{other:?}"),
        }
    })
    .await;
}
