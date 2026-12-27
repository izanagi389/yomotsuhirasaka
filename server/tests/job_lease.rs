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
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::time::{sleep, timeout};
use uuid::Uuid;
use yomi_server::config::{Config, DatabaseConfig};
use yomi_server::jobs::{self, Claimed, Outcome, lease, lease::Interrupted};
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
    let never = std::future::pending::<()>;
    assert_eq!(
        lease::limited(limit, never(), endless).await,
        Err(Interrupted::Broken("timed_out"))
    );
    let panicking = async { panic!("a bug in a job") };
    assert_eq!(
        lease::limited(lease::MAX_RUNNING, never(), panicking).await,
        Err(Interrupted::Broken("panicked"))
    );
}

/// 送信のジョブを1つ積み、送信先の待ち受けを返す（応答は呼び出し側が決める）。
async fn queue_webhook(server: &Server) -> TcpListener {
    let (root, token) = root_with_deploy_token(server).await;
    let res = deploy(server, &token, "blog", &blog_manifest(), "").await;
    assert_eq!(res.status, 200, "{}", res.body);
    let ws = workspace_with_template(server, &root, "site", "blog").await;
    let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", destination.local_addr().unwrap());
    let hooks = format!("/api/admin/workspaces/{ws}/webhooks");
    let hook = json!({ "url": url }).to_string();
    let res = send(server, "POST", &hooks, &root, Some(&hook)).await;
    let id = res.json_str("id").unwrap();
    let test = format!("{hooks}/{id}/test");
    let res = send(server, "POST", &test, &root, None).await;
    assert!(res.status < 300, "{}", res.body);
    destination
}

fn config_with_local_webhooks(app: &DatabaseConfig, migration: &DatabaseConfig) -> Config {
    let mut cfg = config(app, migration);
    cfg.egress.workspace_internal_destination_exceptions = vec!["127.0.0.1".to_owned()];
    cfg
}

/// 普通に止めた（`SIGTERM`）プロセスは、終わらないジョブを途中でやめて返す。
/// ほかのプロセスは、占有の時間を待たずに取り出せる。
#[cfg(unix)]
#[tokio::test]
async fn a_stopped_process_returns_its_running_job() {
    with_scratch(|app, migration| async move {
        let dir = std::env::temp_dir().join(format!("yomi-stop-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("encryption.key");
        std::fs::write(&key, yomi_server::keys::generate_key_file()).unwrap();
        let mut cfg = config_with_local_webhooks(&app, &migration);
        cfg.encryption_key_file = Some(key);
        let server = start(cfg.clone()).await;
        // 接続だけ受けて、応答しない送信先
        let silent = queue_webhook(&server).await;

        cfg.trusted_proxies = Vec::new();
        cfg.production = false;
        let path = dir.join("config.toml");
        std::fs::write(&path, toml::to_string(&cfg).unwrap()).unwrap();
        let mut process = tokio::process::Command::new(env!("CARGO_BIN_EXE_yomi-server"))
            .args(["serve", "--config"])
            .arg(&path)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let connection = timeout(Duration::from_secs(60), silent.accept()).await;
        // `kill` のプログラムがない環境でも動くよう、シェルに組み込みのものを使う
        let kill = format!("kill -TERM {}", process.id().unwrap());
        let sent = std::process::Command::new("sh")
            .args(["-c", &kill])
            .status();
        assert!(sent.unwrap().success());
        let ended = timeout(Duration::from_secs(20), process.wait()).await;
        assert!(ended.unwrap().unwrap().success());
        drop(connection.unwrap().unwrap());

        // 起動のときに積まれるほかのジョブ（検索用データの作り直しなど）は見ない
        let returned: Vec<(i32, bool)> = sqlx::query_as(
            "SELECT attempts, locked_until IS NULL AND run_at <= now() FROM yomi.jobs WHERE kind = 'webhook'",
        )
        .fetch_all(&server.pool)
        .await
        .unwrap();
        assert_eq!(returned, [(1, true)]);
        std::fs::remove_dir_all(&dir).unwrap();
    })
    .await;
}

/// 止まる合図の後でも、すぐに終わるジョブは、最後まで動かして結果を記録する。
#[tokio::test]
async fn stopping_waits_for_a_job_that_is_almost_done() {
    with_scratch(|app, migration| async move {
        let server = start(config_with_local_webhooks(&app, &migration)).await;
        let destination = queue_webhook(&server).await;
        let (stop, stopped) = watch::channel(false);
        let workers = worker::spawn(&server.state, &stopped);
        let (mut connection, _) = destination.accept().await.unwrap();
        stop.send_replace(true);
        let answer = async {
            sleep(Duration::from_secs(1)).await;
            let ok = b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
            connection.write_all(ok).await.unwrap();
            // 送信側が読み終えて閉じるまで、接続を残しておく
            let _ = connection.read_to_end(&mut Vec::new()).await;
        };
        tokio::join!(answer, workers.stopped());
        assert!(rows(&server).await.is_empty());
    })
    .await;
}

/// 止まる合図の後は、待っているジョブを新しく取り出さない。
#[tokio::test]
async fn stopping_workers_take_no_new_job() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        enqueue(&server, 3).await;
        let (_stop, stopped) = watch::channel(true);
        worker::spawn(&server.state, &stopped).stopped().await;
        assert_eq!(rows(&server).await, [(0, None, false)]);
    })
    .await;
}

/// 別の取り出し手が取り直した後は、返しても、その占有を外さない。
#[tokio::test]
async fn returning_a_lost_job_changes_nothing() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        enqueue(&server, 3).await;
        let first = claim(&server).await.unwrap();
        expire(&server).await;
        let second = jobs::claim(&server.pool, &server.state.keys, 60).await;
        let second = second.unwrap().unwrap();
        jobs::release(&server.pool, &first).await.unwrap();
        assert!(claim(&server).await.is_none());
        jobs::release(&server.pool, &second).await.unwrap();
        assert_eq!(claim(&server).await.unwrap().attempts, 3);
    })
    .await;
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
