//! MCP の下書きの道具で書いた下書きの印の結合テスト（07-ai-delivery.md「MCP」の「表示」）。
//!
//! 約束（INV-MCP-*）は `tests/invariants/mcp.test.ts` が確かめる。ここでは、最後に MCP で書かれた下書きに印が付き、
//! 人が管理APIで保存すると消えることを確かめる。

mod common;

use common::content::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use uuid::Uuid;

const VERSION: &str = "2026-07-28";

/// 範囲 `mcp-draft` の個人トークンで、下書きの道具を呼ぶ。
async fn call(server: &Server, ws: Uuid, token: &str, name: &str, arguments: Value) -> Value {
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments, "_meta": {
            "io.modelcontextprotocol/protocolVersion": VERSION,
            "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
            "io.modelcontextprotocol/clientCapabilities": {},
        }},
    });
    let authorization = format!("Bearer {token}");
    let headers = [
        ("Authorization", authorization.as_str()),
        ("Accept", "application/json, text/event-stream"),
        ("MCP-Protocol-Version", VERSION),
        ("Mcp-Method", "tools/call"),
        ("Mcp-Name", name),
    ];
    let res = request(
        server,
        "POST",
        &format!("/ws/{ws}/mcp"),
        &headers,
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{name}: {}", res.body);
    let out: Value = serde_json::from_str(&res.body).unwrap();
    assert_ne!(out["result"]["isError"], true, "{name}: {out}");
    out["result"]["structuredContent"].clone()
}

async fn draft(server: &Server, editor: &Login, ws: Uuid, id: &str) -> Value {
    let res = get(
        server,
        &format!("/api/admin/workspaces/{ws}/entries/{id}"),
        editor,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.body);
    serde_json::from_str(&res.body).unwrap()
}

#[tokio::test]
async fn drafts_written_over_mcp_are_marked_until_a_person_saves() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &token, "blog", &blog_manifest(), "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        create_user(&server.pool, "editor@example.test", false).await;
        add_member(&server, ws, "editor@example.test", "editor").await;
        let editor = login(&server, "editor@example.test", PASSWORD).await;
        let res = send(&server, "PATCH", &format!("/api/admin/workspaces/{ws}/settings"), &root, Some(r#"{"mcpDrafts": true}"#)).await;
        assert!((200..300).contains(&res.status), "{} {}", res.status, res.body);
        let body = json!({"scopes": ["mcp-draft"], "workspaceIds": [ws]}).to_string();
        let res = send(&server, "POST", "/api/admin/me/tokens", &editor, Some(&body)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let pat = res.json_str("token").unwrap();

        // 人が作った記事には、印がない
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let fields = json!({"title": "人の題名", "slug": "by-person"});
        let res = send(&server, "POST", &entries, &editor, Some(&json!({"contentType": "post", "fields": fields}).to_string())).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let by_person: Value = serde_json::from_str(&res.body).unwrap();
        assert_eq!(by_person["writtenByMcp"], false);

        // MCP で作成した記事と、MCP で保存した人の記事には、印が付く
        let created = call(&server, ws, &pat, "create_draft", json!({"contentType": "post", "fields": {"title": "AIの題名", "slug": "by-ai", "body": "本文"}})).await;
        let created_id = created["id"].as_str().unwrap();
        assert_eq!(draft(&server, &editor, ws, created_id).await["writtenByMcp"], true);
        let person_id = by_person["id"].as_str().unwrap();
        call(&server, ws, &pat, "update_draft", json!({"id": person_id, "revision": 1, "fields": {"title": "AIが直した題名"}})).await;
        let changed = draft(&server, &editor, ws, person_id).await;
        assert_eq!(changed["writtenByMcp"], true);

        // 人が保存すると、印は消える
        let save = json!({"revision": changed["revision"], "fields": {"title": "人が直した題名"}}).to_string();
        let res = send(&server, "PUT", &format!("{entries}/{person_id}/draft"), &editor, Some(&save)).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(serde_json::from_str::<Value>(&res.body).unwrap()["writtenByMcp"], false);
        assert_eq!(draft(&server, &editor, ws, person_id).await["writtenByMcp"], false);
        assert_eq!(draft(&server, &editor, ws, created_id).await["writtenByMcp"], true);
    })
    .await;
}
