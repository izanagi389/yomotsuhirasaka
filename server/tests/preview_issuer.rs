//! プレビュー用トークンを、使うたびに発行した人の今の権限と照合することの結合テスト（本物のPostgreSQL。
//! 03-content-and-editing.md「プレビュー（Q72）」）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::content::*;
use common::organizations::user;
use common::server::*;
use common::{insert_membership, with_scratch};
use serde_json::{Value, json};
use uuid::Uuid;

/// 成功した管理APIの呼び出しの応答。
async fn post(server: &Server, s: &Login, path: &str, body: Value) -> Resp {
    let res = send(server, "POST", path, s, Some(&body.to_string())).await;
    assert!(res.status < 300, "{path}: {} {}", res.status, res.body);
    res
}

/// プレビュー用トークンの確認の応答（状態コードとエラーコード）。
async fn preview(server: &Server, ws: Uuid, key: &str, token: &str) -> (u16, Option<String>) {
    let headers = [("Authorization", key), ("X-Yomi-Preview-Token", token)];
    let res = request(server, "GET", &format!("/ws/{ws}/preview"), &headers, None).await;
    (res.status, res.json_str("error"))
}

async fn set_role(server: &Server, ws: Uuid, person: Uuid, role: &str) {
    sqlx::query("UPDATE yomi.memberships SET role = $3 WHERE workspace_id = $1 AND user_id = $2")
        .bind(ws)
        .bind(person)
        .bind(role)
        .execute(&server.pool)
        .await
        .unwrap();
}

async fn set_disabled(server: &Server, email: &str, disabled: bool) {
    sqlx::query("UPDATE yomi.users SET disabled = $2 WHERE email = $1")
        .bind(email)
        .bind(disabled)
        .execute(&server.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn preview_tokens_stop_working_when_the_issuer_can_no_longer_edit() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, deploy_token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &deploy_token, "blog", &blog_manifest(), "").await;
        assert!(res.status < 300, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let (author, author_login) = user(&server, "author@example.test", false, false).await;
        insert_membership(&server.pool, ws, author, "author").await;

        let base = format!("/api/admin/workspaces/{ws}");
        let body = json!({"name": "site", "scopes": ["read"], "purpose": "server"});
        let res = post(&server, &root, &format!("{base}/api-keys"), body).await;
        let key = format!("Bearer {}", res.json_str("key").unwrap());
        let body = json!({"contentType": "post", "fields": {}});
        let res = post(&server, &root, &format!("{base}/entries"), body).await;
        let path = format!(
            "{base}/entries/{}/preview-tokens",
            res.json_str("id").unwrap()
        );
        let issue = async |s: &Login| {
            let res = post(&server, s, &path, json!({})).await;
            res.json_str("token").unwrap()
        };
        let by_author = issue(&author_login).await;
        let by_root = issue(&root).await;
        let refused = (401, Some("invalid_preview_token".to_owned()));

        for role in ["author", "editor", "admin"] {
            set_role(&server, ws, author, role).await;
            assert_eq!(
                preview(&server, ws, &key, &by_author).await.0,
                200,
                "{role}"
            );
        }
        // 無効にした利用者は、ロールが残っていても、サーバー管理者でも使えない
        for (email, token) in [
            ("author@example.test", &by_author),
            ("root@example.test", &by_root),
        ] {
            set_disabled(&server, email, true).await;
            assert_eq!(
                preview(&server, ws, &key, token).await,
                refused,
                "disabled {email}"
            );
            set_disabled(&server, email, false).await;
            assert_eq!(
                preview(&server, ws, &key, token).await.0,
                200,
                "enabled {email}"
            );
        }
        set_role(&server, ws, author, "viewer").await;
        assert_eq!(
            preview(&server, ws, &key, &by_author).await,
            refused,
            "viewer"
        );

        // ほかのワークスペースで編集できても、このワークスペースを外れたら使えない
        let other = workspace_with_template(&server, &root, "B", "blog").await;
        insert_membership(&server.pool, other, author, "editor").await;
        sqlx::query("DELETE FROM yomi.memberships WHERE workspace_id = $1 AND user_id = $2")
            .bind(ws)
            .bind(author)
            .execute(&server.pool)
            .await
            .unwrap();
        assert_eq!(
            preview(&server, ws, &key, &by_author).await,
            refused,
            "removed"
        );

        // 所属していないサーバー管理者が発行したものは、サーバー管理者である間だけ使える
        assert_eq!(
            preview(&server, ws, &key, &by_root).await.0,
            200,
            "server admin"
        );
        sqlx::query(
            "UPDATE yomi.users SET is_server_admin = false WHERE email = 'root@example.test'",
        )
        .execute(&server.pool)
        .await
        .unwrap();
        assert_eq!(
            preview(&server, ws, &key, &by_root).await,
            refused,
            "former server admin"
        );
    })
    .await;
}
