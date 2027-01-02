//! 削除した記事のレビュー依頼を、読むことも変えることもできないことと、予約と訂正の注記の履歴を読めないことの
//! 結合テスト（本物のPostgreSQL。03-content-and-editing.md「レビュー（Q77）」「記事の削除と復元」）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::content::*;
use common::organizations::user;
use common::server::*;
use common::{insert_membership, with_scratch};
use serde_json::{Value, json};

/// 依頼への操作（メソッド・パスの続き・本文）。
fn operations() -> [(&'static str, &'static str, Option<Value>); 5] {
    [
        ("GET", "", None),
        ("POST", "", Some(json!({}))),
        ("PATCH", "", Some(json!({"reviewerId": null}))),
        ("POST", "/reject", Some(json!({"comment": "fix it"}))),
        ("POST", "/withdraw", None),
    ]
}

#[tokio::test]
async fn reviews_of_deleted_entries_cannot_be_read_or_changed() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &token, "blog", &blog_manifest(), "").await;
        assert!(res.status < 300, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let (author, author_login) = user(&server, "author@example.test", false, false).await;
        insert_membership(&server.pool, ws, author, "author").await;
        let (editor, editor_login) = user(&server, "editor@example.test", false, false).await;
        insert_membership(&server.pool, ws, editor, "editor").await;

        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let body = json!({"contentType": "post", "fields": {}}).to_string();
        let res = send(&server, "POST", &entries, &author_login, Some(&body)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let entry = format!("{entries}/{}", res.json_str("id").unwrap());
        let review = format!("{entry}/review-request");
        let res = send(&server, "POST", &review, &author_login, Some("{}")).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let before = get(&server, &review, &editor_login).await;
        assert_eq!(before.status, 200, "{}", before.body);

        let res = send(&server, "DELETE", &entry, &editor_login, None).await;
        assert_eq!(res.status, 204, "{}", res.body);
        // 公開できる人も、依頼した本人も、どの操作もできない
        for (who, login) in [("editor", &editor_login), ("author", &author_login)] {
            for (method, rest, body) in operations() {
                // 差し戻せるのは公開できる人だけ（記事の有無より先に断る）
                let expected = if (who, rest) == ("author", "/reject") {
                    403
                } else {
                    404
                };
                let body = body.map(|b| b.to_string());
                let path = format!("{review}{rest}");
                let res = send(&server, method, &path, login, body.as_deref()).await;
                assert_eq!(res.status, expected, "{who} {method} {rest}: {}", res.body);
            }
        }

        // 予約の状態と、訂正の注記の履歴も読めない
        let version = uuid::Uuid::new_v4();
        for rest in [
            "schedule".to_owned(),
            format!("versions/{version}/correction-note/history"),
        ] {
            let res = get(&server, &format!("{entry}/{rest}"), &editor_login).await;
            assert_eq!(res.status, 404, "{rest}: {}", res.body);
        }

        // 復元すると、依頼は削除したときの状態のまま戻り、また扱える
        let path = format!("{entry}/restore");
        let res = send(&server, "POST", &path, &editor_login, None).await;
        assert!(res.status < 300, "{}", res.body);
        let after = get(&server, &review, &editor_login).await;
        assert_eq!((after.status, &after.body), (200, &before.body));
        let path = format!("{review}/reject");
        let comment = Some(r#"{"comment":"fix it"}"#);
        let res = send(&server, "POST", &path, &editor_login, comment).await;
        assert_eq!(res.status, 200, "{}", res.body);
    })
    .await;
}
