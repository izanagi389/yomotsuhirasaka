//! ジョブの占有の結合テスト（本物のPostgreSQL。13-security.md「ジョブの占有」）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::content::*;
use common::server::*;
use common::with_scratch;
use serde_json::json;
use tokio::time::sleep;
use uuid::Uuid;
use yomi_server::jobs::{self, Claimed, Outcome, lease};
use yomi_server::{worker, workspace_db};

/// テストを短くするための、短い占有の時間。
const LOCK_SECONDS: u32 = 2;

async fn enqueue(server: &Server, max_attempts: i32) {
    jobs::enqueue(
        &server.pool,
        &server.state.keys,
        None,
        "test",
        b"x",
        max_attempts,
    )
    .await
    .unwrap();
}

async fn claim(server: &Server) -> Option<Claimed> {
    jobs::claim(&server.pool, &server.state.keys, LOCK_SECONDS)
        .await
        .unwrap()
}

/// 占有の時間が過ぎたことにする（取り出したプロセスが落ちた状態）。
async fn expire(server: &Server) {
    sqlx::query("UPDATE yomi.jobs SET locked_until = now() - interval '1 second', run_at = now()")
        .execute(&server.pool)
        .await
        .unwrap();
}

async fn rows(server: &Server) -> Vec<(i32, Option<String>, bool)> {
    sqlx::query_as("SELECT attempts, last_error, failed_at IS NOT NULL FROM yomi.jobs")
        .fetch_all(&server.pool)
        .await
        .unwrap()
}

/// 占有の時間より長くかかるジョブも、動いている間は、ほかの取り出し手が取り出せない。
#[tokio::test]
async fn a_running_job_stays_reserved() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        enqueue(&server, 3).await;
        let job = claim(&server).await.unwrap();
        let running = Duration::from_secs(u64::from(LOCK_SECONDS) * 2 + 1);
        let work = async move {
            sleep(running).await;
            Outcome::Done
        };
        let others = async {
            while job.claimed_at.elapsed() + Duration::from_millis(500) < running {
                assert!(claim(&server).await.is_none());
                sleep(Duration::from_millis(100)).await;
            }
        };
        let held = lease::hold(&server.pool, &job, LOCK_SECONDS, work);
        let (ended, ()) = tokio::join!(held, others);
        assert_eq!(ended, Some(Outcome::Done));
    })
    .await;
}

/// 別の取り出し手が取り直したら、前の実行は止まり、結果も書き込まない。
#[tokio::test]
async fn a_lost_job_stops_and_writes_nothing() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        enqueue(&server, 3).await;
        let first = claim(&server).await.unwrap();
        expire(&server).await;
        let second = claim(&server).await.unwrap();
        assert_eq!((first.id, second.attempts), (second.id, 2));

        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&finished);
        let work = async move {
            sleep(Duration::from_secs(60)).await;
            flag.store(true, Ordering::SeqCst);
            Outcome::Done
        };
        let ended = lease::hold(&server.pool, &first, LOCK_SECONDS, work).await;
        assert_eq!(ended, None);
        assert!(!finished.load(Ordering::SeqCst));
        for outcome in [Outcome::Done, Outcome::Retry("late"), Outcome::Fail("late")] {
            jobs::finish(&server.pool, &first, outcome).await.unwrap();
        }
        assert_eq!(rows(&server).await, [(2, None, false)]);
        jobs::finish(&server.pool, &second, Outcome::Done)
            .await
            .unwrap();
        assert!(rows(&server).await.is_empty());
    })
    .await;
}

/// 時間の上限を過ぎたジョブと、パニックしたジョブは、そこで終わる（呼び出し側は動き続ける）。
#[tokio::test]
async fn endless_and_panicking_jobs_are_stopped() {
    let endless = std::future::pending::<Outcome>();
    let limit = Duration::from_millis(300);
    assert_eq!(lease::limited(limit, endless).await, Err("timed_out"));
    let panicking = async { panic!("a bug in a job") };
    assert_eq!(
        lease::limited(lease::MAX_RUNNING, panicking).await,
        Err("panicked")
    );
}

/// 実行中に何度もプロセスが落ちるジョブは、種類ごとの回数に3回を足した回数でやめる。
#[tokio::test]
async fn a_job_that_keeps_crashing_is_given_up() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        enqueue(&server, 2).await;
        for attempt in 1..=5 {
            let job = claim(&server).await.unwrap();
            assert_eq!(job.attempts, attempt);
            assert!(!job.interrupted_too_often(), "attempt {attempt}");
            expire(&server).await;
        }
        assert!(worker::run_once(&server.state).await.unwrap());
        assert_eq!(rows(&server).await, [(6, Some("interrupted".into()), true)]);
        expire(&server).await;
        assert!(!worker::run_once(&server.state).await.unwrap());
    })
    .await;
}

/// やり直しをやめたジョブの、Webhookの送信の記録・予約公開・AIの支援の結果は、待っている・実行中のまま残らない。
#[tokio::test]
async fn giving_up_leaves_nothing_waiting() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.egress.workspace_internal_destination_exceptions = vec!["127.0.0.1".to_owned()];
        let server = start(cfg).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &token, "blog", &blog_manifest(), "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "site", "blog").await;
        create_user(&server.pool, "e@example.test", false).await;
        add_member(&server, ws, "e@example.test", "editor").await;
        let editor = login(&server, "e@example.test", PASSWORD).await;
        let api = format!("/api/admin/workspaces/{ws}");
        // 誰も待ち受けていないポート（やり直しをやめたジョブは、送らずに終わる）
        let hook = json!({"url": "http://127.0.0.1:9/hook"}).to_string();
        let res = send(&server, "POST", &format!("{api}/webhooks"), &root, Some(&hook)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let post = json!({"contentType": "post", "fields": {"title": "t", "slug": "s"}}).to_string();
        let res = send(&server, "POST", &format!("{api}/entries"), &editor, Some(&post)).await;
        let id = res.json_str("id").unwrap();
        let at: String = sqlx::query_scalar(
            "SELECT to_char((now() + interval '2 days') AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
        )
        .fetch_one(&server.pool)
        .await
        .unwrap();
        let path = format!("{api}/entries/{id}/schedule");
        let body = json!({"revision": 1, "publishAt": at}).to_string();
        let res = send(&server, "PUT", &path, &editor, Some(&body)).await;
        assert!(res.status < 300, "{}", res.body);

        let db = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
        let entry: Uuid = id.parse().unwrap();
        sqlx::query("INSERT INTO assist_conflicts (entry_id, revision, state) VALUES ($1, 1, 'running')")
            .bind(entry)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO assist_tasks (kind, subject, state) VALUES ('stale', 'x', 'running')")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        for (kind, payload) in [
            ("assist.conflicts", json!({"workspaceId": ws, "entryId": entry, "revision": 1})),
            ("assist.task", json!({"workspaceId": ws, "kind": "stale", "subject": "x"})),
        ] {
            let payload = payload.to_string();
            jobs::enqueue(&server.pool, &server.state.keys, Some(ws), kind, payload.as_bytes(), 1)
                .await
                .unwrap();
        }

        // どのジョブも、実行中に落ち続けたことにする（予約の作成の知らせ、予約公開、支援）
        let doomed = "UPDATE yomi.jobs SET run_at = now(), attempts = max_attempts + 3
                      WHERE failed_at IS NULL AND attempts = 0";
        let done = sqlx::query(doomed).execute(&server.pool).await.unwrap();
        assert!(done.rows_affected() >= 4);
        while worker::run_once(&server.state).await.unwrap() {}

        let states: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT state, last_error FROM yomi.webhook_deliveries ORDER BY created_at LIMIT 1")
                .fetch_all(&server.pool)
                .await
                .unwrap();
        assert_eq!(states, [("failed".into(), Some("interrupted".into()))]);
        let res = send(&server, "GET", &path, &editor, None).await;
        let schedule: serde_json::Value = serde_json::from_str(&res.body).unwrap();
        assert!(schedule["open"].is_null(), "{schedule}");
        assert!(res.body.contains("\"interrupted\""), "{schedule}");
        let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
        let assist: Vec<String> = sqlx::query_scalar(
            "SELECT state FROM assist_conflicts UNION ALL SELECT state FROM assist_tasks",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(assist, ["failed", "failed"]);
    })
    .await;
}
