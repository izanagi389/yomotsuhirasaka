//! 監査ログの書き出しを並べて送ること（13-security.md「組織ごとの上限」、2026-12-31 持ち主の判断）。
//!
//! - 応答しない書き出し先を多く持つ組織があっても、ほかの組織とインスタンス全体の書き出し先には届く
//! - 送っている間、DBの接続を持たない。書き出し先の操作も待たせない
//! - 送っている間にほかの処理が進めた進み具合を、上書きしない
//! - 送っている間に設定から外した書き出し先は、設定に戻せば続きから送る
//! - 長いトランザクションの記録も、確定するのを待って、抜けずに送る（2026-12-31 持ち主の判断）
//! - 署名の秘密を読めない書き出し先は、送信の失敗として扱い、ほかを止めない
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::content::*;
use common::organizations::*;
use common::server::*;
use common::with_scratch;
use sqlx::PgPool;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use uuid::Uuid;
use yomi_server::audit;
use yomi_server::audit_export::{new_secret, register_instance_sinks, tick};
use yomi_server::config::AuditWebhookConfig;

/// 1つの組織が使える枠（全体8件の4分の3）。
const ORGANIZATION_SHARE: usize = 6;

/// 書き出しの受け手。`gate` が空くまで返事をしない。
struct Receiver {
    port: u16,
    requests: Arc<AtomicUsize>,
    gate: Arc<Semaphore>,
}

impl Receiver {
    async fn start(open: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Semaphore::new(usize::from(open)));
        let (seen, wait) = (requests.clone(), gate.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (seen, wait) = (seen.clone(), wait.clone());
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let mut got = Vec::new();
                    while !is_complete(&got) {
                        match stream.read(&mut buf).await {
                            Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                            _ => return,
                        }
                    }
                    seen.fetch_add(1, Ordering::SeqCst);
                    let _open = wait.acquire().await.unwrap();
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        )
                        .await;
                });
            }
        });
        Self {
            port,
            requests,
            gate,
        }
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/audit", self.port)
    }
}

/// 見出しと、`content-length` の分の本文が届いたか。
fn is_complete(got: &[u8]) -> bool {
    let text = String::from_utf8_lossy(got);
    let Some(end) = text.find("\r\n\r\n") else {
        return false;
    };
    let length = text[..end]
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    got.len() >= end + 4 + length
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out: {what}");
}

/// 組織の書き出し先を作る（1時間前からの記録を送る）。
async fn add_sink(server: &Server, organization: Uuid, url: &str) -> Uuid {
    let id = Uuid::new_v4();
    let (_, sealed) = new_secret(&server.state.keys, id).unwrap();
    sqlx::query(
        "INSERT INTO yomi.audit_sinks (id, organization_id, url, secret_enc, cursor_at)
         VALUES ($1, $2, $3, $4, now() - interval '1 hour')",
    )
    .bind(id)
    .bind(organization)
    .bind(url)
    .bind(sealed)
    .execute(&server.pool)
    .await
    .unwrap();
    id
}

async fn has_advanced(pool: &PgPool, sink: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT cursor_at > now() - interval '30 minutes' FROM yomi.audit_sinks WHERE id = $1",
    )
    .bind(sink)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn silent_destinations_do_not_hold_up_others() {
    with_scratch(|app, migration| async move {
        let silent = Receiver::start(false).await;
        let working = Receiver::start(true).await;
        let file = std::env::temp_dir().join(format!("yomi-audit-{}.jsonl", Uuid::new_v4()));
        let mut cfg = config(&app, &migration);
        cfg.egress.workspace_internal_destination_exceptions = vec![
            format!("127.0.0.1:{}", silent.port),
            format!("127.0.0.1:{}", working.port),
        ];
        cfg.audit_export.file = Some(file.clone());
        cfg.audit_export.webhooks = vec![AuditWebhookConfig {
            url: "https://logs.example.test/x".to_owned(),
            secret_file: "/no/such/secret".into(),
        }];
        let export = cfg.audit_export.clone();
        let server = start(cfg).await;
        let pool = &server.pool;
        register_instance_sinks(pool, &export).await.unwrap();
        sqlx::query("UPDATE yomi.audit_export_cursors SET cursor_at = now() - interval '1 hour'")
            .execute(pool)
            .await
            .unwrap();

        let (root, _) = root_with_deploy_token(&server).await;
        let slow = create_org(&server, &root, "slow", "{}").await;
        let other = create_org(&server, &root, "other", "{}").await;
        for (org, name) in [(slow, "S"), (other, "O")] {
            let res = create_ws_in(&server, &root, org, name).await;
            assert_eq!(res.status, 201, "{}", res.body);
        }
        let mut stuck = Vec::new();
        for _ in 0..ORGANIZATION_SHARE + 2 {
            stuck.push(add_sink(&server, slow, &silent.url()).await);
        }
        // ほかの組織の書き出し先は、応答しないものより後に並ぶ
        let healthy = add_sink(&server, other, &working.url()).await;
        // 5秒より前の記録だけを送る
        tokio::time::sleep(Duration::from_secs(6)).await;

        let state = server.state.clone();
        let round = tokio::spawn(async move { tick(&state).await });
        until("the silent destinations take the share", || {
            silent.requests() == ORGANIZATION_SHARE
        })
        .await;
        until("the other organization is served", || {
            working.requests() == 1
        })
        .await;
        until("the instance file is written", || {
            std::fs::read_to_string(&file).is_ok_and(|text| text.contains("\"type\":\"audit\""))
        })
        .await;
        assert!(
            !round.is_finished(),
            "the silent destinations have not answered yet"
        );
        assert_eq!(silent.requests(), ORGANIZATION_SHARE);

        // 送っている間、DBの接続を持たない
        until("the connections are given back", || {
            pool.num_idle() == usize::try_from(pool.size()).unwrap()
        })
        .await;
        // 送っている間も消せる。ほかの処理が進めた進み具合は、上書きしない
        let (deleted, moved) = (stuck[0], stuck[1]);
        tokio::time::timeout(Duration::from_secs(2), async {
            sqlx::query("DELETE FROM yomi.audit_sinks WHERE id = $1")
                .bind(deleted)
                .execute(pool)
                .await
                .unwrap();
            sqlx::query(
                "UPDATE yomi.audit_sinks SET cursor_at = '2000-01-01T00:00:00Z' WHERE id = $1",
            )
            .bind(moved)
            .execute(pool)
            .await
            .unwrap();
        })
        .await
        .expect("a destination can be changed while records are being sent");

        // 応答が返れば、残りの書き出し先にも届く
        silent.gate.add_permits(100);
        round.await.unwrap().unwrap();
        assert_eq!(silent.requests(), stuck.len());
        assert!(has_advanced(pool, healthy).await);
        assert!(!has_advanced(pool, moved).await);
        for sink in &stuck[2..] {
            assert!(has_advanced(pool, *sink).await);
        }

        let error: Option<String> = sqlx::query_scalar(
            "SELECT last_error FROM yomi.audit_export_cursors WHERE sink_key LIKE 'webhook:%'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(error.as_deref(), Some("secret_unreadable"));
        let _ = std::fs::remove_file(&file);
    })
    .await;
}

#[tokio::test]
async fn a_destination_removed_while_sending_can_be_restored() {
    with_scratch(|app, migration| async move {
        let silent = Receiver::start(false).await;
        let secret_file =
            std::env::temp_dir().join(format!("yomi-audit-{}.secret", Uuid::new_v4()));
        std::fs::write(&secret_file, "test-only-signing-secret").unwrap();
        let mut cfg = config(&app, &migration);
        cfg.egress.internal_destination_exceptions = vec![format!("127.0.0.1:{}", silent.port)];
        let without = cfg.audit_export.clone();
        cfg.audit_export.webhooks = vec![AuditWebhookConfig {
            url: silent.url(),
            secret_file: secret_file.clone(),
        }];
        let with = cfg.audit_export.clone();
        let server = start(cfg).await;
        let pool = &server.pool;
        register_instance_sinks(pool, &with).await.unwrap();
        sqlx::query("UPDATE yomi.audit_export_cursors SET cursor_at = now() - interval '1 hour'")
            .execute(pool)
            .await
            .unwrap();
        root_with_deploy_token(&server).await;
        tokio::time::sleep(Duration::from_secs(6)).await;

        let state = server.state.clone();
        let round = tokio::spawn(async move { tick(&state).await });
        until("records are being sent", || silent.requests() == 1).await;
        // 別のサーバーが、この書き出し先のない設定で起動した
        register_instance_sinks(pool, &without).await.unwrap();
        silent.gate.add_permits(100);
        round.await.unwrap().unwrap();

        register_instance_sinks(pool, &with).await.unwrap();
        let (stopped, advanced): (bool, bool) = sqlx::query_as(
            "SELECT stopped_at IS NOT NULL, cursor_at > now() - interval '30 minutes'
             FROM yomi.audit_export_cursors",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(!stopped, "the destination is back in the config");
        assert!(advanced, "the records that were sent are not sent again");
        let _ = std::fs::remove_file(&secret_file);
    })
    .await;
}

/// 送られた記録の対象のID（送られた順）。
fn exported_targets(file: &std::path::Path) -> Vec<Uuid> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let record: serde_json::Value = serde_json::from_str(line).unwrap();
            record["targetIds"][0].as_str()?.parse().ok()
        })
        .collect()
}

#[tokio::test]
async fn records_of_long_transactions_are_not_skipped() {
    with_scratch(|app, migration| async move {
        let file = std::env::temp_dir().join(format!("yomi-audit-{}.jsonl", Uuid::new_v4()));
        let mut cfg = config(&app, &migration);
        cfg.audit_export.file = Some(file.clone());
        let export = cfg.audit_export.clone();
        let server = start(cfg).await;
        let pool = &server.pool;
        register_instance_sinks(pool, &export).await.unwrap();
        let action = audit::action::ENTRIES_IMPORTED;
        let (first, long, last) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());

        // 長い処理が始まり、その間にほかの記録が送られる
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT now()").execute(&mut *tx).await.unwrap();
        audit::record(pool, None, None, action, &[first])
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(6)).await;
        tick(&server.state).await.unwrap();
        assert_eq!(exported_targets(&file), [first]);

        // 長い処理が記録したが、まだ確定していない。後の記録は、先に送らずに待つ
        audit::record(&mut *tx, None, None, action, &[long])
            .await
            .unwrap();
        audit::record(pool, None, None, action, &[last])
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(6)).await;
        tick(&server.state).await.unwrap();
        assert_eq!(exported_targets(&file), [first]);
        let waiting = audit::exportable_until(pool).await.unwrap().waiting_seconds;
        assert!((5..60).contains(&waiting), "waiting for {waiting} seconds");

        // 確定したら、どちらも記録の順に送る
        tx.commit().await.unwrap();
        tick(&server.state).await.unwrap();
        assert_eq!(exported_targets(&file), [first, long, last]);
        assert_eq!(
            audit::exportable_until(pool).await.unwrap().waiting_seconds,
            0
        );
        let _ = std::fs::remove_file(&file);
    })
    .await;
}
