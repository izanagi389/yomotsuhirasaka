//! 組織のOIDCの接続先と、JITのドメインの割り当て（`/api/admin/organizations/{org}/oidc`、`.../jit-domains`）の
//! 結合テスト（本物のPostgreSQL。13-security.md「OIDC/SSO」の「組織の入口」、2026-12-15 の持ち主の判断）。
//! 組織の入口でのログインとそのセッションの範囲（INV-ORG-12・13）は、約束のテスト `tests/invariants/organizations.test.ts` で確かめる。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::organizations::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::config::OidcConfig;
use yomi_server::keys::KeyRing;
use yomi_server::{organization_oidc, rekey};

const SECRET: &str = "org-oidc-SECRET-0001";
const ISSUER: &str = "http://127.0.0.1:9/realms/org";
const INSTANCE_DOMAIN: &str = "instance.example.test";

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

fn error(res: &Resp) -> (u16, Option<String>) {
    (res.status, res.json_str("error"))
}

#[track_caller]
fn assert_ok(res: &Resp) {
    assert!(res.status < 300, "{} {}", res.status, res.body);
}

async fn put(server: &Server, s: &Login, path: &str, body: &Value) -> Resp {
    send(server, "PUT", path, s, Some(&body.to_string())).await
}

async fn post(server: &Server, s: &Login, path: &str, body: &Value) -> Resp {
    send(server, "POST", path, s, Some(&body.to_string())).await
}

/// 組織と、その管理者（多要素認証を設定済み）を作る。
async fn organization(server: &Server, root: &Login, slug: &str) -> (Uuid, Login) {
    let org = create_org(server, root, slug, "{}").await;
    let (id, admin) = join_org(server, root, org, &format!("{slug}@example.test")).await;
    let path = format!("/api/admin/organizations/{org}/admins/{id}");
    assert_ok(&send(server, "PUT", &path, root, None).await);
    (org, admin)
}

fn cfg(
    app: &yomi_server::config::DatabaseConfig,
    migration: &yomi_server::config::DatabaseConfig,
) -> yomi_server::config::Config {
    let mut c = config(app, migration);
    // 組織の発行者は、ワークスペースの宛先の例外にあるときだけ内部の宛先にできる
    c.egress.workspace_internal_destination_exceptions = vec!["127.0.0.1".into()];
    // サーバー管理者の宛先の例外は、組織の発行者には効かない
    c.egress.internal_destination_exceptions = vec!["127.0.0.2".into()];
    c.auth.oidc = Some(OidcConfig {
        issuer: "https://idp.example.test".into(),
        client_id: "instance".into(),
        client_secret: "instance-secret-0001".into(),
        display_name: "Instance SSO".into(),
        jit_domains: vec![INSTANCE_DOMAIN.into()],
    });
    c
}

async fn audit_details(server: &Server, org: Uuid, action: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT coalesce(details::text, '') FROM yomi.audit_log
         WHERE organization_id = $1 AND action = $2 ORDER BY created_at",
    )
    .bind(org)
    .bind(action)
    .fetch_all(&server.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn organization_admins_set_the_connection_without_reading_the_secret_back() {
    with_scratch(|app, migration| async move {
        let server = start(cfg(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (own, admin) = organization(&server, &root, "own").await;
        let (_, other_admin) = organization(&server, &root, "other").await;
        let path = format!("/api/admin/organizations/{own}/oidc");
        let valid = json!({"issuer": ISSUER, "clientId": "cms", "clientSecret": SECRET});

        let v = parse(&get(&server, &path, &admin).await);
        assert_eq!((&v["connection"], &v["domains"]), (&Value::Null, &json!([])));

        // 初めての設定には秘密の値が要る。形の正しくない値と、届けてはいけない宛先は断る
        for (body, expected) in [
            (json!({"issuer": ISSUER, "clientId": "cms"}), (400, "client_secret_required")),
            (json!({"issuer": "ftp://idp.example", "clientId": "cms", "clientSecret": SECRET}), (422, "destination_not_allowed")),
            (json!({"issuer": "not a url", "clientId": "cms", "clientSecret": SECRET}), (400, "invalid_request")),
            (json!({"issuer": format!("{ISSUER}?x=1"), "clientId": "cms", "clientSecret": SECRET}), (400, "invalid_request")),
            (json!({"issuer": ISSUER, "clientId": " ", "clientSecret": SECRET}), (400, "invalid_request")),
            (json!({"issuer": ISSUER, "clientId": "cms", "clientSecret": "a\nb"}), (400, "invalid_request")),
            (json!({"issuer": "http://10.0.0.1/", "clientId": "cms", "clientSecret": SECRET}), (422, "destination_not_allowed")),
            (json!({"issuer": "http://127.0.0.2/", "clientId": "cms", "clientSecret": SECRET}), (422, "destination_not_allowed")),
            (json!({"issuer": "https://127.0.0.2/", "clientId": "cms", "clientSecret": SECRET}), (422, "destination_not_allowed")),
        ] {
            let (status, code) = error(&put(&server, &admin, &path, &body).await);
            assert_eq!((status, code.as_deref()), (expected.0, Some(expected.1)), "{body}");
        }


        let res = put(&server, &admin, &path, &valid).await;
        assert_ok(&res);
        assert!(!res.body.contains(SECRET), "{}", res.body);
        let v = parse(&res);
        assert_eq!((v["connection"]["issuer"].as_str(), v["connection"]["clientId"].as_str()), (Some(ISSUER), Some("cms")));
        assert!(!get(&server, &path, &admin).await.body.contains(SECRET));

        // 秘密の値は暗号化して保存する
        let sealed: Vec<u8> = sqlx::query_scalar("SELECT client_secret FROM yomi.organization_oidc WHERE organization_id = $1")
            .bind(own)
            .fetch_one(&server.pool)
            .await
            .unwrap();
        assert!(!sealed.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
        let plain = server.state.keys.decrypt(&sealed, &organization_oidc::secret_aad(own)).unwrap();
        assert_eq!(plain, SECRET.as_bytes());

        // 同じ発行者とクライアントIDなら、秘密の値を省いてよい（保存してある値を使い続ける）。末尾の `/` は除いて比べる。
        // どちらかを変えるときは入れ直す
        let keep = json!({"issuer": format!("{ISSUER}/"), "clientId": "cms"});
        let res = put(&server, &admin, &path, &keep).await;
        assert_ok(&res);
        assert_eq!(parse(&res)["connection"]["issuer"].as_str(), Some(ISSUER));
        let sealed: Vec<u8> = sqlx::query_scalar("SELECT client_secret FROM yomi.organization_oidc WHERE organization_id = $1")
            .bind(own)
            .fetch_one(&server.pool)
            .await
            .unwrap();
        let plain = server.state.keys.decrypt(&sealed, &organization_oidc::secret_aad(own)).unwrap();
        assert_eq!(plain, SECRET.as_bytes());
        let moved = json!({"issuer": "http://127.0.0.1:10/", "clientId": "cms"});
        assert_eq!(error(&put(&server, &admin, &path, &moved).await), (400, Some("client_secret_required".into())));
        let renamed = json!({"issuer": ISSUER, "clientId": "cms2"});
        assert_eq!(error(&put(&server, &admin, &path, &renamed).await), (400, Some("client_secret_required".into())));

        // サーバー管理者も設定できる。ほかの組織の管理者には、ない組織と同じ応答
        assert_ok(&get(&server, &path, &root).await);
        for method in ["GET", "PUT", "DELETE"] {
            let body = (method == "PUT").then(|| valid.to_string());
            let res = send(&server, method, &path, &other_admin, body.as_deref()).await;
            assert_eq!(res.status, 404, "{method}: {}", res.body);
        }

        // 監査ログには、変えた項目の名前だけが残る（組織の管理者に知らせる）
        let details = audit_details(&server, own, "organization.oidc_changed").await;
        assert_eq!(details.len(), 2, "{details:?}");
        assert!(details[0].contains("clientSecret") && details.iter().all(|d| !d.contains(SECRET)), "{details:?}");
        assert!(!details[1].contains("clientSecret") && !details[1].contains("issuer"), "{details:?}");

        // 消すと、秘密の値も残らない。消したものをもう一度消しても失敗にしない
        assert_eq!(send(&server, "DELETE", &path, &admin, None).await.status, 204);
        assert_eq!(parse(&get(&server, &path, &admin).await)["connection"], Value::Null);
        assert_eq!(send(&server, "DELETE", &path, &admin, None).await.status, 204);
        assert_eq!(audit_details(&server, own, "organization.oidc_removed").await.len(), 1);

        // 再認証が古ければ断る
        expire_reauth(&server.pool, "own@example.test").await;
        assert_eq!(error(&put(&server, &admin, &path, &valid).await).1.as_deref(), Some("reauth_required"));
        let res = send(&server, "DELETE", &path, &admin, None).await;
        assert_eq!(error(&res).1.as_deref(), Some("reauth_required"));
    })
    .await;
}

#[tokio::test]
async fn only_server_admins_assign_each_domain_to_one_organization() {
    with_scratch(|app, migration| async move {
        let server = start(cfg(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (own, admin) = organization(&server, &root, "own").await;
        let (other, _) = organization(&server, &root, "other").await;
        let assign = format!("/api/admin/organizations/{own}/jit-domains");

        // 組織の管理者は割り当てられない
        assert_eq!(
            post(&server, &admin, &assign, &json!({"domain": "own.example"}))
                .await
                .status,
            403
        );

        // 小文字にそろえる。形の正しくないものは断る
        let res = post(&server, &root, &assign, &json!({"domain": " Own.Example "})).await;
        assert_ok(&res);
        assert_eq!(parse(&res)["domains"], json!(["own.example"]));
        for bad in ["own", "user@own.example", "*.own.example", "own.example."] {
            assert_eq!(
                error(&post(&server, &root, &assign, &json!({"domain": bad})).await).0,
                400,
                "{bad}"
            );
        }
        // 同じ組織への割り当てをやり直しても変わらない
        assert_ok(&post(&server, &root, &assign, &json!({"domain": "own.example"})).await);
        assert_eq!(
            audit_details(&server, own, "organization.jit_domain_assigned")
                .await
                .len(),
            1
        );

        // 1つのドメインは1つの組織にだけ。インスタンスのJITのドメインとも重ねない。サブドメインは別のドメイン
        let other_assign = format!("/api/admin/organizations/{other}/jit-domains");
        assert_eq!(
            error(
                &post(
                    &server,
                    &root,
                    &other_assign,
                    &json!({"domain": "own.example"})
                )
                .await
            ),
            (409, Some("domain_taken".into()))
        );
        assert_eq!(
            error(
                &post(
                    &server,
                    &root,
                    &other_assign,
                    &json!({"domain": INSTANCE_DOMAIN})
                )
                .await
            ),
            (409, Some("domain_used_by_instance".into()))
        );
        assert_ok(
            &post(
                &server,
                &root,
                &other_assign,
                &json!({"domain": "sub.own.example"}),
            )
            .await,
        );

        // 組織の管理者は、割り当てられたドメインを読める
        let v = parse(
            &get(
                &server,
                &format!("/api/admin/organizations/{own}/oidc"),
                &admin,
            )
            .await,
        );
        assert_eq!(v["domains"], json!(["own.example"]));

        // 外すのもサーバー管理者だけ。ほかの組織のドメインは外せない
        // パスのドメインも、割り当てと同じく小文字にそろえて照合する
        let unassign = format!("{assign}/Own.Example");
        assert_eq!(
            send(&server, "DELETE", &unassign, &admin, None)
                .await
                .status,
            403
        );
        let res = send(
            &server,
            "DELETE",
            &format!("{other_assign}/own.example"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 404, "{}", res.body);
        assert_eq!(
            send(&server, "DELETE", &unassign, &root, None).await.status,
            204
        );
        assert_eq!(
            send(&server, "DELETE", &unassign, &root, None).await.status,
            404
        );
        let details = audit_details(&server, own, "organization.jit_domain_unassigned").await;
        assert_eq!(details.len(), 1);
        assert!(details[0].contains("own.example"), "{details:?}");

        // 外したドメインは、ほかの組織に割り当てられる
        assert_ok(
            &post(
                &server,
                &root,
                &other_assign,
                &json!({"domain": "own.example"}),
            )
            .await,
        );

        // 再認証が古ければ断る
        expire_reauth(&server.pool, "root@example.test").await;
        let res = post(&server, &root, &assign, &json!({"domain": "late.example"})).await;
        assert_eq!(error(&res).1.as_deref(), Some("reauth_required"));
    })
    .await;
}

#[tokio::test]
async fn organization_client_secrets_are_reencrypted_when_the_encryption_key_rotates() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let org = yomi_server::organizations::default_id(&server.pool)
            .await
            .unwrap();
        let aad = organization_oidc::secret_aad(org);
        let file = yomi_server::keys::generate_key_file();
        let before = KeyRing::parse(&file).unwrap();
        sqlx::query(
            "INSERT INTO yomi.organization_oidc (organization_id, issuer, client_id, client_secret)
             VALUES ($1, $2, 'cms', $3)",
        )
        .bind(org)
        .bind(ISSUER)
        .bind(before.encrypt(SECRET.as_bytes(), &aad).unwrap())
        .execute(&server.pool)
        .await
        .unwrap();

        let (rotated, version) = yomi_server::keys::with_new_key(&file).unwrap();
        let after = KeyRing::parse(&rotated).unwrap();
        let outcome = rekey::reencrypt_all(&server.pool, &after).await.unwrap();
        assert_eq!((outcome.reencrypted, outcome.failed), (1, 0));
        let in_use = rekey::versions_in_use(&server.pool).await.unwrap();
        assert_eq!(in_use.into_iter().collect::<Vec<_>>(), vec![(version, 1)]);
        let sealed: Vec<u8> = sqlx::query_scalar(
            "SELECT client_secret FROM yomi.organization_oidc WHERE organization_id = $1",
        )
        .bind(org)
        .fetch_one(&server.pool)
        .await
        .unwrap();
        assert_eq!(after.decrypt(&sealed, &aad).unwrap(), SECRET.as_bytes());
    })
    .await;
}
