//! 本文を遅く送るリクエストが、受付の枠を持ち続けられないことの結合テスト（13-security.md「入口の上限」）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use std::time::{Duration, Instant};

use common::content::*;
use common::server::*;
use common::with_scratch;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

/// 本文を途中まで送ったところで止めた、デプロイのリクエスト。
async fn unfinished_deploy(server: &Server, token: &str) -> TcpStream {
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    let head = format!(
        "POST /api/admin/templates/blog/deploy HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: 1000\r\n\r\n{{"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream
}

/// 応答の先頭（状態と本文の始まりを含む）。
async fn answer(stream: &mut TcpStream) -> String {
    let mut text = String::new();
    let mut buffer = [0; 4096];
    while !text.contains("\"message\"") {
        let read = tokio::time::timeout(Duration::from_secs(20), stream.read(&mut buffer))
            .await
            .expect("no answer")
            .unwrap();
        assert_ne!(read, 0, "the connection was closed: {text}");
        text.push_str(&String::from_utf8_lossy(&buffer[..read]));
    }
    text
}

#[tokio::test]
async fn slow_bodies_are_cut_off_and_limited_per_user() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.limits.request_timeout_seconds = 3;
        let server = start(cfg).await;
        let (_, token) = root_with_deploy_token(&server).await;

        // 1人が同時に行えるのは4つまで。5つのうち1つは、本文を待たずに断る（どれが先に枠を取るかは決まらない）
        let mut slow = Vec::new();
        for _ in 0..5 {
            slow.push(unfinished_deploy(&server, &token).await);
        }
        let mut answers = Vec::new();
        for stream in &mut slow {
            answers.push(answer(stream).await);
        }
        let refused: Vec<&String> = answers
            .iter()
            .filter(|a| a.starts_with("HTTP/1.1 429"))
            .collect();
        assert_eq!(refused.len(), 1, "{answers:?}");
        assert!(refused[0].contains("too_many_long_requests"), "{answers:?}");

        // 本文が届かないまま上限を過ぎたら、打ち切って枠を返す
        let cut = answers
            .iter()
            .filter(|a| a.starts_with("HTTP/1.1 503") && a.contains("request_timeout"))
            .count();
        assert_eq!(cut, 4, "{answers:?}");
        let res = deploy(&server, &token, "blog", &blog_manifest(), "").await;
        assert_eq!(res.status, 200, "{}", res.body);
    })
    .await;
}

/// 本文を受け取り終えた後の処理は、上限を過ぎても打ち切らない。
#[tokio::test]
async fn work_after_the_body_is_not_cut_off() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.limits.request_timeout_seconds = 1;
        cfg.scripts.time_limit_ms = 2000;
        let server = start(cfg).await;
        let (_, token) = root_with_deploy_token(&server).await;
        let mut manifest: serde_json::Value = serde_json::from_str(&blog_manifest()).unwrap();
        manifest["body"]["customNodes"] = serde_json::json!([
            {"name": "slow", "toMarkdown": {"source": "for (;;) {} export default () => '';"}}
        ]);
        let started = Instant::now();
        let res = deploy(&server, &token, "blog", &manifest.to_string(), "").await;
        assert_eq!(res.status, 422, "{}", res.body);
        assert!(started.elapsed() > Duration::from_secs(1));
    })
    .await;
}

/// 権限のない人の本文は、受け取る前に断る。
#[tokio::test]
async fn permissions_are_checked_before_receiving_the_body() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &token, "blog", &blog_manifest(), "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        create_user(&server.pool, "viewer@example.test", false).await;
        add_member(&server, ws, "viewer@example.test", "viewer").await;
        let viewer = login(&server, "viewer@example.test", PASSWORD).await;
        // 読めない本文でも、本文の誤り（400）でなく権限の誤りになる
        for path in [
            format!("/api/admin/workspaces/{ws}/imports"),
            format!("/api/admin/workspaces/{ws}/template"),
            "/api/admin/bundled-templates/blog/deploy".to_owned(),
        ] {
            let res = send(&server, "POST", &path, &viewer, Some("{")).await;
            assert_eq!(res.status, 403, "{path}: {}", res.body);
        }
    })
    .await;
}
