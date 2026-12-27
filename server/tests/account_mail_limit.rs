//! 管理者が送る招待とリセットのメールの、組織ごとの上限（13-security.md「組織ごとの上限」）の結合テスト（本物のPostgreSQL）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::organizations::*;
use common::server::*;
use common::smtp::*;
use common::{insert_membership, with_scratch};
use uuid::Uuid;

const LIMITED: (u16, Option<&str>) = (429, Some("account_mail_rate_limited"));

async fn workspace(server: &Server, root: &Login, org: Uuid, name: &str) -> Uuid {
    let res = create_ws_in(server, root, org, name).await;
    assert_eq!(res.status, 201, "{}", res.body);
    res.json_str("id").unwrap().parse().unwrap()
}

async fn invite(server: &Server, s: &Login, ws: Uuid, email: &str) -> Resp {
    send(
        server,
        "POST",
        &format!("/api/admin/workspaces/{ws}/invitations"),
        s,
        Some(&format!("{{\"email\":\"{email}\",\"role\":\"viewer\"}}")),
    )
    .await
}

async fn reset(server: &Server, s: &Login, ws: Uuid, user: Uuid) -> Resp {
    let path = format!("/api/admin/workspaces/{ws}/members/{user}/password-reset");
    send(server, "POST", &path, s, None).await
}

/// 組織の所属者を作り、多要素認証を設定してログインした状態にする。
async fn join_x(server: &Server, root: &Login, org: Uuid) -> (Uuid, Login) {
    let ws = workspace(server, root, org, "X0").await;
    let (id, s) = user(server, "org-admin@example.test", false, true).await;
    insert_membership(&server.pool, ws, id, "viewer").await;
    (id, s)
}

fn outcome(res: &Resp) -> (u16, Option<String>) {
    (res.status, res.json_str("error"))
}

#[track_caller]
fn assert_limited(res: &Resp) {
    let (status, error) = outcome(res);
    assert_eq!((status, error.as_deref()), LIMITED, "{}", res.body);
}

async fn mail_jobs(server: &Server) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM yomi.jobs WHERE kind = 'mail'")
        .fetch_one(&server.pool)
        .await
        .unwrap()
}

/// 招待とリセットは、組織の中のワークスペースと管理者を合わせて数える。上限に達しても、ほかの組織と
/// サーバー管理者は送れる。1つのワークスペースは4分の3までしか使えず、同じ組織のほかのワークスペースの分が残る。範囲の外の人へのリセットも、発行できる人へのリセットと同じに数えて断る。
#[tokio::test]
async fn invitations_and_resets_are_limited_per_organization() {
    with_scratch(|app, migration| async move {
        let (port, _smtp) = fake_smtp().await;
        let mut cfg = config(&app, &migration);
        cfg.smtp = Some(smtp_config(port));
        cfg.limits.account_mails_per_organization_per_hour = 3;
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = create_org(&server, &root, "org-x", "{}").await;
        let y = create_org(&server, &root, "org-y", "{}").await;
        let x1 = workspace(&server, &root, x, "X1").await;
        let x2 = workspace(&server, &root, x, "X2").await;
        let y1 = workspace(&server, &root, y, "Y1").await;
        let (admin_1_id, admin_1) = user(&server, "admin-1@example.test", false, true).await;
        let (admin_2_id, admin_2) = user(&server, "admin-2@example.test", false, true).await;
        let (inside, _) = user(&server, "inside@example.test", false, false).await;
        let (outside, _) = user(&server, "outside@example.test", false, false).await;
        insert_membership(&server.pool, x1, admin_1_id, "admin").await;
        insert_membership(&server.pool, x2, admin_2_id, "admin").await;
        insert_membership(&server.pool, y1, admin_2_id, "admin").await;
        insert_membership(&server.pool, x1, inside, "viewer").await;
        let (org_admin_id, org_admin) = join_x(&server, &root, x).await;
        let path = format!("/api/admin/organizations/{x}/admins/{org_admin_id}");
        let res = send(&server, "PUT", &path, &root, None).await;
        assert!(res.status < 300, "{}", res.body);
        insert_membership(&server.pool, x1, outside, "viewer").await;
        insert_membership(&server.pool, y1, outside, "viewer").await;

        // サーバー管理者の分は数えない
        for n in 0..4 {
            let res = invite(&server, &root, x1, &format!("by-root-{n}@example.test")).await;
            assert_eq!(res.status, 201, "{}", res.body);
        }

        // 招待、範囲の外の人へのリセット、別のワークスペースの別の管理者の招待で3回
        let res = invite(&server, &admin_1, x1, "one@example.test").await;
        assert_eq!(res.status, 201, "{}", res.body);
        let res = reset(&server, &admin_1, x1, outside).await;
        assert_eq!(res.status, 201, "{}", res.body);
        // 1つのワークスペースは2通まで（3通の4分の3）。断られた分は、組織の残りを減らさない
        assert_limited(&invite(&server, &admin_1, x1, "three@example.test").await);
        assert_limited(&reset(&server, &admin_1, x1, inside).await);
        let res = invite(&server, &admin_2, x2, "two@example.test").await;
        assert_eq!(res.status, 201, "{}", res.body);

        let before = mail_jobs(&server).await;
        assert_limited(&invite(&server, &admin_1, x1, "three@example.test").await);
        assert_limited(&invite(&server, &admin_2, x2, "three@example.test").await);
        assert_limited(&reset(&server, &admin_1, x1, inside).await);
        assert_limited(&reset(&server, &admin_1, x1, outside).await);
        // 組織の管理者の、組織としての招待とリセットも同じ枠で数える
        let org_path = |rest: &str| format!("/api/admin/organizations/{x}/{rest}");
        let body = r#"{"email":"four@example.test"}"#;
        let path = org_path("invitations");
        assert_limited(&send(&server, "POST", &path, &org_admin, Some(body)).await);
        let path = org_path(&format!("members/{inside}/mfa-reset"));
        assert_limited(&send(&server, "POST", &path, &org_admin, None).await);
        assert_eq!(mail_jobs(&server).await, before);

        // 同じ人でも、別の組織のワークスペースには招待できる。サーバー管理者も止まらない
        // ワークスペースが1つだけの組織は、上限まで使える
        for n in 0..3 {
            let res = invite(&server, &admin_2, y1, &format!("y-{n}@example.test")).await;
            assert_eq!(res.status, 201, "{}", res.body);
        }
        assert_limited(&invite(&server, &admin_2, y1, "y-3@example.test").await);
        let res = reset(&server, &root, x1, inside).await;
        assert_eq!(res.status, 201, "{}", res.body);
    })
    .await;
}
