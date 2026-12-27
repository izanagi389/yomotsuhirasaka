//! デプロイの検査の上限の結合テスト（13-security.md「デプロイ」の「検査の上限」）。

mod common;

use std::time::{Duration, Instant};

use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::organization_slots::Tenant;
use yomi_server::schema::deploy_queue::DeployQueue;
use yomi_server::schema::manifest::Manifest;
use yomi_server::script::Limits;

const ENDLESS: &str = "for (;;) {} export default () => '';";

/// 変換関数が `source` のカスタムノードを `nodes` 個持つテンプレート。
fn manifest(nodes: usize, source: &str) -> Value {
    let custom: Vec<Value> = (0..nodes)
        .map(|i| json!({"name": format!("custom{i}"), "toMarkdown": {"source": source}}))
        .collect();
    json!({
        "locales": ["ja"],
        "defaultLocale": "ja",
        "body": {"nodes": [{"name": "doc"}, {"name": "text"}], "marks": [], "customNodes": custom},
        "contentTypes": [{
            "name": "post",
            "urlTemplate": "https://site.example.test/{slug}",
            "listLimit": 5,
            "fields": [
                {"name": "title", "type": "text", "required": true},
                {"name": "slug", "type": "slug", "required": true}
            ]
        }]
    })
}

fn tenant() -> Tenant {
    Tenant {
        organization_id: uuid::Uuid::new_v4(),
        shares_instance: false,
    }
}

/// すべての関数の読み込みにかける時間には、合計の上限がある。
#[tokio::test]
async fn loading_functions_is_limited_in_total() {
    let time = Duration::from_millis(400);
    let engine = script_engine(Limits {
        memory_bytes: 32 * 1024 * 1024,
        time,
        async_time: time,
    });
    let queue = DeployQueue::new(Duration::from_secs(1));
    let m: Manifest = serde_json::from_value(manifest(50, ENDLESS)).unwrap();
    let started = Instant::now();
    let problems = queue.check_functions(&engine, tenant(), &m).await.unwrap();
    // 時間切れまでに見つけた問題も返す
    assert!(
        problems[0].starts_with("body.customNodes[0].toMarkdown.source: cannot be loaded"),
        "{problems:?}"
    );
    assert_eq!(
        problems.last().unwrap(),
        "loading all functions took longer than 1 seconds in total"
    );
    // 関数ごとの上限だけなら、20秒かかる
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// 関数の検査は同時に1件だけで、ほかの分は順番を待つ。関数のないテンプレートは待たない。
#[tokio::test]
async fn function_checks_run_one_at_a_time() {
    let time = Duration::from_millis(1000);
    let engine = script_engine(Limits {
        memory_bytes: 32 * 1024 * 1024,
        time,
        async_time: time,
    });
    let queue = DeployQueue::default();
    let slow: Manifest = serde_json::from_value(manifest(1, ENDLESS)).unwrap();
    let quick: Manifest = serde_json::from_value(manifest(1, "export default () => '';")).unwrap();
    let empty: Manifest = serde_json::from_value(manifest(0, "")).unwrap();
    let finished = std::cell::RefCell::new(Vec::new());
    let check = async |name: &'static str, m: &Manifest| {
        let problems = queue.check_functions(&engine, tenant(), m).await.unwrap();
        finished.borrow_mut().push((name, problems.len()));
    };
    tokio::join!(
        check("slow", &slow),
        check("quick", &quick),
        check("empty", &empty)
    );
    assert_eq!(
        finished.into_inner(),
        [("empty", 0), ("slow", 1), ("quick", 0)]
    );
}

/// 同じ組織のデプロイは同時に1件だけ。番は、捨てれば返る。
#[test]
fn an_organization_deploys_one_at_a_time() {
    let queue = DeployQueue::default();
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let turn = queue.enter(a);
    assert!(turn.is_ok());
    assert!(queue.enter(a).is_err());
    assert!(queue.enter(b).is_ok());
    drop(turn);
    assert!(queue.enter(a).is_ok());
}

/// 重なったデプロイは429で断り、デプロイのトークンのリクエストも、利用者ごとの回数に数える。
#[tokio::test]
async fn deployments_are_refused_when_busy_and_counted() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.limits.admin_requests_per_user_per_minute = 12;
        cfg.scripts.time_limit_ms = 1000;
        let server = start(cfg).await;
        create_user(&server.pool, "root@example.test", true).await;
        let root = login(&server, "root@example.test", PASSWORD).await;
        enroll(&server, &root).await;
        let token = r#"{"name":"deploy","scopes":["deploy"],"workspaceIds":[]}"#;
        let res = send(&server, "POST", "/api/admin/me/tokens", &root, Some(token)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let authorization = format!("Bearer {}", res.json_str("token").unwrap());
        let deploy = async |manifest: Value, dry_run: bool| {
            let body = json!({"manifest": manifest, "dryRun": dry_run}).to_string();
            let headers = [("Authorization", authorization.as_str())];
            let path = "/api/admin/templates/blog/deploy";
            request(&server, "POST", path, &headers, Some(&body)).await
        };

        // 試行と本番のどちらも、重なれば断る
        for dry_run in [true, false] {
            let (a, b) = tokio::join!(
                deploy(manifest(1, ENDLESS), dry_run),
                deploy(manifest(1, ENDLESS), dry_run)
            );
            let (refused, checked) = if a.status == 429 { (a, b) } else { (b, a) };
            assert_eq!(refused.status, 429, "{}", refused.body);
            assert!(refused.body.contains("deploy_busy"), "{}", refused.body);
            assert_eq!(
                checked.status,
                if dry_run { 200 } else { 422 },
                "{}",
                checked.body
            );
            assert!(
                checked.body.contains("cannot be loaded"),
                "{}",
                checked.body
            );
        }

        let mut last = deploy(manifest(0, ""), true).await;
        for _ in 0..12 {
            last = deploy(manifest(0, ""), true).await;
        }
        assert_eq!(last.status, 429);
        assert!(last.body.contains("admin_rate_limited"), "{}", last.body);
    })
    .await;
}
