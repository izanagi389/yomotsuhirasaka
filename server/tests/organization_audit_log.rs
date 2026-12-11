//! 組織の監査ログの結合テスト（本物のPostgreSQLとHTTPを使う。Q10）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。
//! ほかの組織の記録が読めないこと（INV-ORG-01）は tests/invariants/ が外から確かめる。

mod common;

use common::organizations::*;
use common::server::*;
use common::with_scratch;
use uuid::Uuid;

/// 組織の監査ログの (操作の種類, ワークスペース, 組織) を新しい順に読む。
async fn org_log(server: &Server, s: &Login, org: Uuid) -> Vec<(String, Option<String>, String)> {
    let res = send(
        server,
        "GET",
        &format!("/api/admin/organizations/{org}/audit-log"),
        s,
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.body);
    let page: serde_json::Value = serde_json::from_str(&res.body).unwrap();
    page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["action"].as_str().unwrap().to_owned(),
                e["workspaceId"].as_str().map(str::to_owned),
                e["organizationId"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn organization_audit_log_has_its_operations_and_workspaces() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = create_org(&server, &root, "x", "{}").await;
        let y = create_org(&server, &root, "y", "{}").await;
        let (x_admin_id, x_admin) = join_org(&server, &root, x, "x-admin@example.test").await;
        let (_, x_member) = join_org(&server, &root, x, "x-member@example.test").await;
        let res = send(
            &server,
            "PUT",
            &format!("/api/admin/organizations/{x}/admins/{x_admin_id}"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 204, "{}", res.body);
        let ws_x = create_ws_in(&server, &x_admin, x, "in-x").await;
        assert_eq!(ws_x.status, 201, "{}", ws_x.body);
        let ws_x = ws_x.json_str("id").unwrap();
        let ws_y = create_ws_in(&server, &root, y, "in-y").await;
        assert_eq!(ws_y.status, 201, "{}", ws_y.body);
        let ws_y = ws_y.json_str("id").unwrap();

        // 組織の操作（サーバー管理者が行ったものも）と、組織のワークスペースの記録が入る。ほかの組織のものは入らない
        let log = org_log(&server, &x_admin, x).await;
        let has = |action: &str, ws: Option<&str>| {
            log.iter()
                .any(|(a, w, _)| a == action && w.as_deref() == ws)
        };
        assert!(has("organization.created", None), "{log:?}");
        assert!(has("organization.admin_granted", None), "{log:?}");
        assert!(has("workspace.created", Some(&ws_x)), "{log:?}");
        assert!(log.iter().all(|(_, _, o)| *o == x.to_string()), "{log:?}");
        assert!(
            log.iter().all(|(_, w, _)| w.as_deref() != Some(&ws_y)),
            "{log:?}"
        );

        // 削除したワークスペースの記録も、組織の監査ログに残る
        let res = send(
            &server,
            "DELETE",
            &format!("/api/admin/workspaces/{ws_x}"),
            &x_admin,
            Some("{\"confirmName\":\"in-x\"}"),
        )
        .await;
        assert_eq!(res.status, 204, "{}", res.body);
        let log = org_log(&server, &x_admin, x).await;
        assert!(
            log.iter()
                .any(|(a, w, _)| a == "workspace.created" && w.as_deref() == Some(&ws_x)),
            "{log:?}"
        );
        assert!(
            log.iter()
                .any(|(a, w, _)| a == "workspace.deleted" && w.is_none()),
            "{log:?}"
        );

        // ダウンロードは1行1件で、組織のIDが入る
        let res = send(
            &server,
            "GET",
            &format!("/api/admin/organizations/{x}/audit-log/export"),
            &x_admin,
            None,
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        let lines: Vec<serde_json::Value> = res
            .body
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert!(!lines.is_empty());
        assert!(
            lines
                .iter()
                .all(|l| l["organizationId"] == x.to_string() && l["type"] == "audit")
        );

        // ほかの組織・存在しない組織・組織の管理者でない所属者は、同じ 404
        let nobody = Uuid::new_v4();
        let denied = [(&x_admin, y), (&x_admin, nobody), (&x_member, x)];
        for (who, org) in denied {
            for path in ["audit-log", "audit-log/export"] {
                let res = send(
                    &server,
                    "GET",
                    &format!("/api/admin/organizations/{org}/{path}"),
                    who,
                    None,
                )
                .await;
                assert_eq!(res.status, 404, "{path}: {}", res.body);
            }
        }
        // サーバー管理者は読める
        assert!(!org_log(&server, &root, y).await.is_empty());
    })
    .await;
}

/// 通知の一覧の操作の種類。
async fn notified(server: &Server, s: &Login, path: &str) -> Vec<String> {
    let res = send(server, "GET", path, s, None).await;
    assert_eq!(res.status, 200, "{path}: {}", res.body);
    let list: Vec<serde_json::Value> = serde_json::from_str(&res.body).unwrap();
    list.iter()
        .map(|e| e["action"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn organization_notifications_and_audit_sinks_stay_in_their_organization() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = create_org(&server, &root, "x", "{}").await;
        let y = create_org(&server, &root, "y", "{}").await;
        let (x_admin_id, x_admin) = join_org(&server, &root, x, "x-admin@example.test").await;
        let (_, x_member) = join_org(&server, &root, x, "x-member@example.test").await;
        let res = send(
            &server,
            "PUT",
            &format!("/api/admin/organizations/{x}/admins/{x_admin_id}"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 204, "{}", res.body);

        // 組織の管理者の付与は、その組織の通知になり、ほかの組織の通知には出ない。サーバー管理者の通知には出る
        let x_path = format!("/api/admin/organizations/{x}/notifications");
        let y_path = format!("/api/admin/organizations/{y}/notifications");
        assert!(
            notified(&server, &x_admin, &x_path)
                .await
                .contains(&"organization.admin_granted".to_owned())
        );
        assert!(notified(&server, &root, &y_path).await.is_empty());
        assert!(
            notified(&server, &root, "/api/admin/notifications")
                .await
                .contains(&"organization.admin_granted".to_owned())
        );

        // 書き出し先と通知は、ほかの組織・存在しない組織・組織の管理者でない所属者には同じ 404
        let nobody = Uuid::new_v4();
        for (who, org) in [(&x_admin, y), (&x_admin, nobody), (&x_member, x)] {
            for path in ["audit-sinks", "notifications"] {
                let res = send(
                    &server,
                    "GET",
                    &format!("/api/admin/organizations/{org}/{path}"),
                    who,
                    None,
                )
                .await;
                assert_eq!(res.status, 404, "{path}: {}", res.body);
            }
            let res = send(
                &server,
                "POST",
                &format!("/api/admin/organizations/{org}/audit-sinks"),
                who,
                Some("{\"url\":\"https://sink.example.test/\"}"),
            )
            .await;
            assert_eq!(res.status, 404, "{}", res.body);
        }
        // 組織の管理者は、自分の組織の書き出し先の一覧を読める
        let res = send(
            &server,
            "GET",
            &format!("/api/admin/organizations/{x}/audit-sinks"),
            &x_admin,
            None,
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(res.body, "[]");
    })
    .await;
}
