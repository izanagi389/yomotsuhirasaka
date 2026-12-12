//! 組織の管理APIの結合テスト（本物のPostgreSQLとHTTPを使う）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。
//! 組織の約束そのもの（INV-ORG-*）は tests/invariants/ が外から確かめる。ここでは部品の振る舞いと境界を確かめる。

mod common;

use common::organizations::*;
use common::server::*;
use common::with_scratch;
use uuid::Uuid;

#[tokio::test]
async fn organization_admins_manage_only_their_organization() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = create_org(&server, &root, "x", "{\"workspaces\":1}").await;
        let y = create_org(&server, &root, "y", "{}").await;
        // 同じ slug は使えない
        let res = send(
            &server,
            "POST",
            "/api/admin/organizations",
            &root,
            Some("{\"slug\":\"x\",\"name\":\"X2\"}"),
        )
        .await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (409, Some("slug_taken"))
        );

        let (x_admin_id, x_admin) = join_org(&server, &root, x, "x-admin@example.test").await;
        // 所属者でなければ管理者にできない
        let res = send(
            &server,
            "PUT",
            &format!("/api/admin/organizations/{y}/admins/{x_admin_id}"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 404, "{}", res.body);
        let res = send(
            &server,
            "PUT",
            &format!("/api/admin/organizations/{x}/admins/{x_admin_id}"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 204, "{}", res.body);

        // 組織の管理者は組織を作れず、ほかの組織は存在しないものと同じに見える
        let res = send(
            &server,
            "POST",
            "/api/admin/organizations",
            &x_admin,
            Some("{\"slug\":\"z\",\"name\":\"Z\"}"),
        )
        .await;
        assert_eq!(res.status, 403, "{}", res.body);
        let to_y = get(
            &server,
            &format!("/api/admin/organizations/{y}/members"),
            &x_admin,
        )
        .await;
        let nobody = get(
            &server,
            &format!("/api/admin/organizations/{}/members", Uuid::new_v4()),
            &x_admin,
        )
        .await;
        assert_eq!((to_y.status, &to_y.body), (nobody.status, &nobody.body));
        assert_eq!(to_y.status, 404);
        let res = create_ws_in(&server, &x_admin, y, "in-y").await;
        assert_eq!(res.status, 404, "{}", res.body);
        let list = get(&server, "/api/admin/organizations", &x_admin).await;
        assert!(list.body.contains(&x.to_string()) && !list.body.contains(&y.to_string()));

        // 上限まではワークスペースを作れ、上限に達すると断られる
        let res = create_ws_in(&server, &x_admin, x, "in-x").await;
        assert_eq!(res.status, 201, "{}", res.body);
        assert_eq!(res.json_str("organizationId"), Some(x.to_string()));
        let ws: Uuid = res.json_str("id").unwrap().parse().unwrap();
        let res = create_ws_in(&server, &x_admin, x, "in-x-2").await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (409, Some("workspace_limit_reached"))
        );
        let members = get(
            &server,
            &format!("/api/admin/organizations/{x}/members"),
            &x_admin,
        )
        .await;
        assert!(
            members.body.contains("x-admin@example.test"),
            "{}",
            members.body
        );
        let workspaces = get(
            &server,
            &format!("/api/admin/organizations/{x}/workspaces"),
            &x_admin,
        )
        .await;
        assert!(
            workspaces.body.contains(&ws.to_string()),
            "{}",
            workspaces.body
        );

        // 自分の組織のワークスペースは、名前を入れて削除できる
        let res = send(
            &server,
            "DELETE",
            &format!("/api/admin/workspaces/{ws}"),
            &x_admin,
            Some("{\"confirmName\":\"in-x\"}"),
        )
        .await;
        assert_eq!(res.status, 204, "{}", res.body);
        let orgs: Vec<Uuid> = sqlx::query_scalar(
            "SELECT organization_id FROM yomi.organization_members WHERE user_id = $1",
        )
        .bind(x_admin_id)
        .fetch_all(&server.pool)
        .await
        .unwrap();
        assert_eq!(orgs, vec![x]);
    })
    .await;
}

#[tokio::test]
async fn deleting_an_organization_removes_its_workspaces() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = create_org(&server, &root, "x", "{}").await;
        let ws: Uuid = create_ws_in(&server, &root, x, "in-x")
            .await
            .json_str("id")
            .unwrap()
            .parse()
            .unwrap();
        let default: Uuid =
            sqlx::query_scalar("SELECT id FROM yomi.organizations WHERE is_default")
                .fetch_one(&server.pool)
                .await
                .unwrap();
        let path = format!("/api/admin/organizations/{x}");

        // 名前が違えば消さない。既定の組織は消せない
        let res = send(
            &server,
            "DELETE",
            &path,
            &root,
            Some("{\"confirmName\":\"nope\"}"),
        )
        .await;
        assert_eq!(res.status, 422, "{}", res.body);
        let res = send(
            &server,
            "DELETE",
            &format!("/api/admin/organizations/{default}"),
            &root,
            Some("{\"confirmName\":\"Default\"}"),
        )
        .await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (409, Some("default_organization"))
        );

        let res = send(
            &server,
            "DELETE",
            &path,
            &root,
            Some("{\"confirmName\":\"Org x\"}"),
        )
        .await;
        assert_eq!(res.status, 204, "{}", res.body);
        let left: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM yomi.workspaces WHERE id = $1),
                    (SELECT count(*) FROM yomi.organizations WHERE id = $2)",
        )
        .bind(ws)
        .bind(x)
        .fetch_one(&server.pool)
        .await
        .unwrap();
        assert_eq!(left, (0, 0));
        let schema_left: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $1)")
                .bind(format!("ws_{}", ws.simple()))
                .fetch_one(&server.pool)
                .await
                .unwrap();
        assert!(!schema_left);
    })
    .await;
}

async fn audit_actions(server: &Server, ws: Uuid, target: Uuid) -> Vec<(String, Option<Uuid>)> {
    sqlx::query_as(
        "SELECT action, actor_user_id FROM yomi.audit_log
         WHERE workspace_id = $1 AND $2::text = ANY(target_ids) ORDER BY id",
    )
    .bind(ws)
    .bind(target.to_string())
    .fetch_all(&server.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn organization_admins_manage_workspaces_but_need_a_role_for_entries() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = create_org(&server, &root, "x", "{}").await;
        let ws: Uuid = create_ws_in(&server, &root, x, "in-x")
            .await
            .json_str("id")
            .unwrap()
            .parse()
            .unwrap();
        let (admin_id, admin) = join_org(&server, &root, x, "x-admin@example.test").await;
        let res = send(
            &server,
            "PUT",
            &format!("/api/admin/organizations/{x}/admins/{admin_id}"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 204, "{}", res.body);

        // ロールがなくても、ワークスペースの管理（所属者・設定・LLM）は扱える
        for path in ["members", "budgets/embedding", "llm"] {
            let res = get(
                &server,
                &format!("/api/admin/workspaces/{ws}/{path}"),
                &admin,
            )
            .await;
            assert_eq!(res.status, 200, "{path}: {}", res.body);
        }
        assert_eq!(
            get(&server, &format!("/api/admin/workspaces/{ws}"), &admin)
                .await
                .status,
            200
        );
        // 記事・質問ログ・フックは、ロールがなければ扱えない（Q14）
        for path in ["entries", "question-log/settings", "hook-secrets"] {
            let res = get(
                &server,
                &format!("/api/admin/workspaces/{ws}/{path}"),
                &admin,
            )
            .await;
            assert_eq!(res.status, 404, "{path}: {}", res.body);
        }

        // 自分にロールを付けると、ロールが要る管理も扱え、ワークスペースの監査ログに残る
        let own = format!("/api/admin/organizations/{x}/workspaces/{ws}/members/me");
        let res = send(&server, "PUT", &own, &admin, Some("{\"role\":\"admin\"}")).await;
        assert_eq!(res.status, 204, "{}", res.body);
        let res = get(
            &server,
            &format!("/api/admin/workspaces/{ws}/question-log/settings"),
            &admin,
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(
            audit_actions(&server, ws, admin_id).await,
            vec![("member.role_self_assigned".to_owned(), Some(admin_id))]
        );
        // ほかの組織のワークスペースには付けられない
        let y = create_org(&server, &root, "y", "{}").await;
        let other: Uuid = create_ws_in(&server, &root, y, "in-y")
            .await
            .json_str("id")
            .unwrap()
            .parse()
            .unwrap();
        let res = send(
            &server,
            "PUT",
            &format!("/api/admin/organizations/{x}/workspaces/{other}/members/me"),
            &admin,
            Some("{\"role\":\"viewer\"}"),
        )
        .await;
        assert_eq!(res.status, 404, "{}", res.body);

        // 組織から外すと、その組織のワークスペースの所属も外れ、それぞれの監査ログに残る（Q16）
        let (member_id, _) = join_org(&server, &root, x, "member@example.test").await;
        common::insert_membership(&server.pool, ws, member_id, "editor").await;
        let remove = format!("/api/admin/organizations/{x}/members/{member_id}");
        let res = send(&server, "DELETE", &remove, &admin, None).await;
        assert_eq!(res.status, 204, "{}", res.body);
        let left: i64 =
            sqlx::query_scalar("SELECT count(*) FROM yomi.memberships WHERE user_id = $1")
                .bind(member_id)
                .fetch_one(&server.pool)
                .await
                .unwrap();
        assert_eq!(left, 0);
        assert_eq!(
            audit_actions(&server, ws, member_id).await,
            vec![("member.removed".to_owned(), Some(admin_id))]
        );
        assert_eq!(
            send(&server, "DELETE", &remove, &admin, None).await.status,
            404
        );
        // ワークスペースの最後の管理者は外さない
        let res = send(
            &server,
            "DELETE",
            &format!("/api/admin/organizations/{x}/members/{admin_id}"),
            &root,
            None,
        )
        .await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (409, Some("last_admin"))
        );
    })
    .await;
}

/// 組織の最後の管理者は、管理者から外すことも、組織から外すこともできない（2026-12-11、持ち主の判断）。
#[tokio::test]
async fn the_last_organization_admin_cannot_be_removed() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = create_org(&server, &root, "x", "{}").await;
        let (a_id, a) = join_org(&server, &root, x, "a@example.test").await;
        let (b_id, _) = join_org(&server, &root, x, "b@example.test").await;
        let admins = |id: Uuid| format!("/api/admin/organizations/{x}/admins/{id}");
        let members = |id: Uuid| format!("/api/admin/organizations/{x}/members/{id}");
        let res = send(&server, "PUT", &admins(a_id), &root, None).await;
        assert_eq!(res.status, 204, "{}", res.body);

        // 1人だけの管理者は、自分でもサーバー管理者でも外せない
        for (method, path, who) in [
            ("DELETE", admins(a_id), &a),
            ("DELETE", admins(a_id), &root),
            ("DELETE", members(a_id), &a),
            ("DELETE", members(a_id), &root),
        ] {
            let res = send(&server, method, &path, who, None).await;
            assert_eq!(
                (res.status, res.json_str("error").as_deref()),
                (409, Some("last_organization_admin")),
                "{method} {path}"
            );
        }

        // 別の管理者がいれば外せる
        let res = send(&server, "PUT", &admins(b_id), &root, None).await;
        assert_eq!(res.status, 204, "{}", res.body);
        let res = send(&server, "DELETE", &admins(a_id), &a, None).await;
        assert_eq!(res.status, 204, "{}", res.body);
        // 管理者でない所属者は、管理者が1人でも組織から外せる
        let res = send(&server, "DELETE", &members(a_id), &root, None).await;
        assert_eq!(res.status, 204, "{}", res.body);
    })
    .await;
}

/// 組織にデプロイ済みのテンプレートが1つもなければ、ワークスペースを作れない（`no_template`、2026-12-11）。
#[tokio::test]
async fn a_workspace_needs_a_template_deployed_to_its_organization() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = create_org(&server, &root, "x", "{}").await;
        // 準備で置いた目印のテンプレートを消し、テンプレートのない組織にする
        sqlx::query("DELETE FROM yomi.templates WHERE organization_id = $1")
            .bind(x)
            .execute(&server.state.migration)
            .await
            .unwrap();
        let res = create_ws_in(&server, &root, x, "empty").await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (409, Some("no_template")),
            "{}",
            res.body
        );
        // 対照: テンプレートがあれば作れる
        seed_template(&server.state.migration, x).await;
        let res = create_ws_in(&server, &root, x, "ok").await;
        assert_eq!(res.status, 201, "{}", res.body);
    })
    .await;
}

/// 組織の管理者は、ロールがなくてもテンプレートの切り替えの画面を扱えるが、記事の中身を含む書き出しは、
/// 自分にロールを付けるまで行えない（INV-ORG-05）。
#[tokio::test]
async fn organization_admins_need_a_role_to_export_switch_data() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = create_org(&server, &root, "x", "{}").await;
        let (a_id, a) = join_org(&server, &root, x, "a@example.test").await;
        let res = send(
            &server,
            "PUT",
            &format!("/api/admin/organizations/{x}/admins/{a_id}"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 204, "{}", res.body);
        let res = create_ws_in(&server, &root, x, "w").await;
        assert_eq!(res.status, 201, "{}", res.body);
        let ws = res.json_str("id").unwrap();

        // 切り替え先の一覧は、ロールがなくても見られる
        let res = get(
            &server,
            &format!("/api/admin/workspaces/{ws}/template-options"),
            &a,
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        // 書き出しは、ロールがなければ記事の操作と同じく404
        let export = format!("/api/admin/workspaces/{ws}/template/export");
        let body = r#"{"template":"test-seed"}"#;
        let res = send(&server, "POST", &export, &a, Some(body)).await;
        assert_eq!(res.status, 404, "{}", res.body);
        // 自分にロールを付ければ、権限の検査を通る（同じテンプレートへの切り替えなので same_template で止まる）
        let res = send(
            &server,
            "PUT",
            &format!("/api/admin/organizations/{x}/workspaces/{ws}/members/me"),
            &a,
            Some(r#"{"role":"admin"}"#),
        )
        .await;
        assert_eq!(res.status, 204, "{}", res.body);
        let res = send(&server, "POST", &export, &a, Some(body)).await;
        assert_ne!(res.status, 404, "{}", res.body);
    })
    .await;
}
