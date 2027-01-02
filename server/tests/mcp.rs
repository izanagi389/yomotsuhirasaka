//! MCP の接続口と読む道具の結合テスト（07-ai-delivery.md「MCP」、13-security.md「MCP」）。
//!
//! 約束（INV-MCP-*）は `tests/invariants/mcp.test.ts` が確かめる。ここでは、通信の入口（`Origin`・キー・回数・大きさ）、
//! 古い版の手順（`initialize`）、引数の扱い、検索がAI向けの素材に限られることを確かめる。
//!
//! 環境変数 `YOMI_TEST_PG_BIGM_URL`（検索のため、`pg_bigm` の入った PostgreSQL）があるときだけ実行する。

mod common;

use common::content::*;
use common::server::*;
use common::with_scratch_at;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::worker;

const VERSION: &str = "2026-07-28";

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{} {}", res.status, res.body))
}

async fn api_key(server: &Server, root: &Login, ws: Uuid, scope: &str) -> String {
    let res = send(
        server,
        "POST",
        &format!("/api/admin/workspaces/{ws}/api-keys"),
        root,
        Some(&json!({"scopes": [scope]}).to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.body);
    res.json_str("key").unwrap()
}

/// MCP の相手（1つのキー）。
struct Client<'a> {
    server: &'a Server,
    path: String,
    authorization: String,
}

impl Client<'_> {
    async fn post(&self, extra: &[(&str, &str)], body: &Value) -> Resp {
        let mut headers = vec![
            ("Authorization", self.authorization.as_str()),
            ("Accept", "application/json, text/event-stream"),
        ];
        headers.extend_from_slice(extra);
        request(
            self.server,
            "POST",
            &self.path,
            &headers,
            Some(&body.to_string()),
        )
        .await
    }

    /// 今の版の書き方で、道具を呼ぶ。
    async fn call(&self, name: &str, arguments: Value) -> Value {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments, "_meta": {
                "io.modelcontextprotocol/protocolVersion": VERSION,
                "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
                "io.modelcontextprotocol/clientCapabilities": {},
            }},
        });
        let headers = [
            ("MCP-Protocol-Version", VERSION),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", name),
        ];
        let res = self.post(&headers, &body).await;
        assert_eq!(res.status, 200, "{name}: {}", res.body);
        parse(&res)
    }

    async fn ok(&self, name: &str, arguments: Value) -> Value {
        let res = self.call(name, arguments).await;
        assert_ne!(res["result"]["isError"], true, "{name}: {res}");
        res["result"]["structuredContent"].clone()
    }

    /// 断られた理由。
    async fn refused(&self, name: &str, arguments: Value) -> String {
        let res = self.call(name, arguments).await;
        assert_eq!(res["result"]["isError"], true, "{name}: {res}");
        assert!(res["result"].get("structuredContent").is_none(), "{res}");
        res["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn ids(content: &Value) -> Vec<String> {
    content["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_owned())
        .collect()
}

/// 検索の対象だがMarkdown版に載せないフィールド（`subtitle`）と、AI向けの素材にならないコンテンツタイプ（`memo`）のあるテンプレート。
fn manifest() -> String {
    let mut m: Value = serde_json::from_str(&blog_manifest()).unwrap();
    let post = &mut m["contentTypes"][0];
    post["aiMarkdown"] = json!({"title": "title", "fields": ["body"]});
    for field in post["fields"].as_array_mut().unwrap() {
        if ["subtitle", "body"].contains(&field["name"].as_str().unwrap()) {
            field["searchable"] = json!(true);
        }
    }
    let mut memo = post.clone();
    memo["name"] = json!("memo");
    memo["urlTemplate"] = json!("https://site.example.test/{locale}/memo/{slug}");
    memo.as_object_mut().unwrap().remove("aiMarkdown");
    m["contentTypes"].as_array_mut().unwrap().push(memo);
    m.to_string()
}

#[tokio::test]
async fn reading_through_mcp() {
    with_scratch_at("YOMI_TEST_PG_BIGM_URL", &["pg_bigm"], |app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &token, "blog", &manifest(), "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        create_user(&server.pool, "editor@example.test", false).await;
        add_member(&server, ws, "editor@example.test", "editor").await;
        let editor = login(&server, "editor@example.test", PASSWORD).await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let publish = |content_type: &'static str, slug: &'static str| {
            let (server, editor, entries) = (&server, &editor, &entries);
            async move {
                let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": format!("共通の言葉 {slug}")}]}]});
                let fields = json!({"title": format!("題名 {slug}"), "slug": slug, "subtitle": format!("副題の秘密 {slug}"), "body": body});
                let res = send(server, "POST", entries, editor, Some(&json!({"contentType": content_type, "fields": fields}).to_string())).await;
                let id = parse(&res)["id"].as_str().unwrap().to_owned();
                let res = send(server, "POST", &format!("{entries}/{id}/publish"), editor, Some("{\"revision\":1}")).await;
                assert_eq!(res.status, 200, "{}", res.body);
                id
            }
        };
        let first = publish("post", "first").await;
        let second = publish("post", "second").await;
        let off = publish("post", "off").await;
        let memo = publish("memo", "memo").await;
        let res = send(&server, "PATCH", &format!("{entries}/{off}/publish-settings"), &root, Some(r#"{"includeInAiMaterials": false}"#)).await;
        assert!((200..300).contains(&res.status), "{} {}", res.status, res.body);
        while worker::run_once(&server.state).await.unwrap() {}

        let key = api_key(&server, &root, ws, "mcp").await;
        let client = Client { server: &server, path: format!("/ws/{ws}/mcp"), authorization: format!("Bearer {key}") };

        // 検索・一覧・取得のどれも、AI向けの素材だけを扱う
        let mut expected = vec![first.clone(), second.clone()];
        expected.sort();
        let found = client.ok("search_entries", json!({"query": "共通の言葉"})).await;
        let mut got = ids(&found);
        got.sort();
        assert_eq!(got, expected);
        for entry in found["entries"].as_array().unwrap() {
            let slug = entry["url"].as_str().unwrap().rsplit('/').next().unwrap();
            assert_eq!(entry["title"], format!("題名 {slug}"));
        }
        assert_eq!(found["keywordSearch"], "AVAILABLE");
        assert_eq!(found["vectorSearch"], "DISABLED");
        assert_eq!(found["entries"][0]["url"].as_str().unwrap().split('/').nth(2), Some("site.example.test"));
        // 素材にならない記事で、件数の枠が埋まらない
        assert_eq!(ids(&client.ok("search_entries", json!({"query": "共通の言葉", "limit": 2})).await).len(), 2);
        let mut got = ids(&client.ok("list_entries", json!({"locale": "ja"})).await);
        got.sort();
        assert_eq!(got, expected);
        assert_eq!(client.ok("list_entries", json!({"locale": "en"})).await["entries"], json!([]));
        for hidden in [&off, &memo, &Uuid::new_v4().to_string()] {
            assert_eq!(client.refused("get_entry", json!({"id": hidden})).await, "No published entry has this ID.");
        }

        // Markdown版に載せないフィールドは、検索の対象でも、どこにも出ない
        let by_subtitle = client.call("search_entries", json!({"query": "副題の秘密"})).await;
        let entry = client.call("get_entry", json!({"id": first})).await;
        for res in [&by_subtitle, &entry] {
            assert!(!res.to_string().contains("副題の秘密"), "{res}");
        }
        let markdown = entry["result"]["structuredContent"]["markdown"].as_str().unwrap();
        assert!(markdown.contains("# 題名 first") && markdown.contains("共通の言葉 first"), "{markdown}");
        assert_eq!(entry["result"]["content"][0]["text"], markdown);

        // 一覧の続き
        let page = client.ok("list_entries", json!({"limit": 1})).await;
        assert_eq!(page["nextOffset"], 1);
        let last = client.ok("list_entries", json!({"limit": 1, "offset": 1})).await;
        assert!(last.get("nextOffset").is_none(), "{last}");
        assert_ne!(ids(&page), ids(&last));

        // 引数の間違いは、直し方が分かるように断る
        assert!(client.refused("list_entries", json!({"locale": "fr"})).await.contains("ja, en"));
        assert!(client.refused("search_entries", json!({"query": " "})).await.contains("query"));
        assert!(client.refused("list_entries", json!({"drafts": true})).await.contains("drafts"));
        assert!(client.refused("get_entry", json!({})).await.contains("id"));
        let unknown = client.call("create_draft", json!({})).await;
        assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    })
    .await;
}

#[tokio::test]
async fn the_entrance() {
    with_scratch_at("YOMI_TEST_PG_BIGM_URL", &["pg_bigm"], |app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.delivery.build_key_requests_per_minute = 12;
        cfg.delivery.server_key_requests_per_minute = 12;
        let server = start(cfg).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(deploy(&server, &token, "blog", &manifest(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let other = workspace_with_template(&server, &root, "B", "blog").await;
        let key = api_key(&server, &root, ws, "mcp").await;
        let read = api_key(&server, &root, ws, "read").await;
        let path = format!("/ws/{ws}/mcp");
        let client = |path: &str, key: &str| Client { server: &server, path: path.to_owned(), authorization: format!("Bearer {key}") };
        let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        let mine = client(&path, &key);

        // 認証: キーがない・違う・範囲が違う・ほかのワークスペース
        for (c, status) in [
            (client(&path, "yk_unknown"), 401),
            (client(&path, &read), 403),
            (client(&format!("/ws/{other}/mcp"), &key), 404),
        ] {
            assert_eq!(c.post(&[], &list).await.status, status);
        }
        // Origin: 付いていて公開URLと違えば断る。公開URLと同じなら通す
        let res = mine.post(&[("Origin", "https://evil.example.test")], &list).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (403, Some("forbidden_origin")));
        let origin = server.state.public_origin.clone();
        assert_eq!(mine.post(&[("Origin", &origin)], &list).await.status, 200);

        // 古い版の手順（initialize → initialized → tools/list）でも使える。セッションは作らない
        let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "old", "version": "1"}}});
        let res = mine.post(&[], &init).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(parse(&res)["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(parse(&res)["result"]["serverInfo"]["name"], "yomotsuhirasaka");
        assert!(res.header("mcp-session-id").is_none());
        assert_eq!(res.header("cache-control"), Some("no-store"));
        let old = [("MCP-Protocol-Version", "2025-06-18")];
        let res = mine.post(&old, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
        assert_eq!(res.status, 202, "{}", res.body);
        let res = mine.post(&old, &list).await;
        let names: Vec<String> = parse(&res)["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect();
        assert_eq!(names, ["search_entries", "list_entries", "get_entry"]);

        // POST のほかは受け付けない。大きすぎる本文は断る
        let authorization = format!("Bearer {key}");
        assert_eq!(request(&server, "GET", &path, &[("Authorization", &authorization)], None).await.status, 405);
        let big = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"x": "a".repeat(70_000)}});
        assert_eq!(mine.post(&[], &big).await.status, 413);

        // 配信APIのキーと同じ回数制限（INV-GQL-03）
        let mut last = 200;
        for _ in 0..12 {
            last = mine.post(&old, &list).await.status;
        }
        assert_eq!(last, 429);
    })
    .await;
}

#[tokio::test]
async fn slow_bodies_and_large_results() {
    with_scratch_at("YOMI_TEST_PG_BIGM_URL", &["pg_bigm"], |app, migration| async move {
        use tokio::io::AsyncWriteExt as _;
        let mut cfg = config(&app, &migration);
        cfg.delivery.max_concurrent_queries_per_workspace = 1;
        cfg.delivery.max_response_bytes = 300;
        let server = start(cfg).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(deploy(&server, &token, "blog", &manifest(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let key = api_key(&server, &root, ws, "mcp").await;
        let path = format!("/ws/{ws}/mcp");
        let client = Client { server: &server, path: path.clone(), authorization: format!("Bearer {key}") };

        // 本文を送り終えない相手は、配信APIと共有する実行枠（ここでは1つ）を持たない
        let mut slow = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        let head = format!("POST {path} HTTP/1.1\r\nHost: yomi.example.test\r\nAuthorization: Bearer {key}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: 1000\r\n\r\n{{");
        slow.write_all(head.as_bytes()).await.unwrap();
        // キーの照合が終わるのを待つ（最後に使った日時が入る）
        for _ in 0..100 {
            let used: bool = sqlx::query_scalar("SELECT last_used_at IS NOT NULL FROM yomi.api_keys WHERE workspace_id = $1")
                .bind(ws).fetch_one(&server.pool).await.unwrap();
            if used { break; }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let started = std::time::Instant::now();
        assert_eq!(client.ok("list_entries", json!({})).await["entries"], json!([]));
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        drop(slow);

        // 応答の大きさの上限を超えたら、途中まで返さずに断る
        let fields = json!({"title": "長い題名".repeat(40), "slug": "long"});
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let res = send(&server, "POST", &entries, &root, Some(&json!({"contentType": "post", "fields": fields}).to_string())).await;
        let id = parse(&res)["id"].as_str().unwrap().to_owned();
        let res = send(&server, "POST", &format!("{entries}/{id}/publish"), &root, Some("{\"revision\":1}")).await;
        assert_eq!(res.status, 200, "{}", res.body);
        for (name, arguments) in [("get_entry", json!({"id": id})), ("list_entries", json!({}))] {
            assert!(client.refused(name, arguments).await.contains("larger"));
        }
        assert!(client.refused("search_entries", json!({"query": "a\u{0}b"})).await.contains("NUL"));
    })
    .await;
}
