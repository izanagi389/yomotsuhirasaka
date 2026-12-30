//! 組織の入口（その組織のIdP）でのログイン・アカウントの自動作成・招待の承諾・ひも付け・再認証の結合テスト
//! （本物のPostgreSQLとHTTPを使う。IdPはテストの中の擬似IdP。13-security.md「OIDC/SSO」の「組織の入口」）。
//! セッションの範囲は `organization_sessions.rs` と、約束のテスト `tests/invariants/organizations.test.ts` で確かめる。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::idp::*;
use common::organizations::*;
use common::server::*;
use common::smtp::{fake_smtp, smtp_config};
use common::with_scratch;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::config::{Config, DatabaseConfig, OidcConfig};

const INSTANCE_DOMAIN: &str = "instance.example.test";
const DOMAIN: &str = "x.example.test";

/// インスタンスの接続先と、組織の接続先の両方を使える設定。
fn cfg(app: &DatabaseConfig, migration: &DatabaseConfig, instance: &Idp) -> Config {
    let mut c = config(app, migration);
    c.auth.oidc = Some(OidcConfig {
        issuer: instance.issuer.clone(),
        client_id: CLIENT_ID.into(),
        client_secret: CLIENT_SECRET.into(),
        display_name: "Instance SSO".into(),
        jit_domains: vec![INSTANCE_DOMAIN.into()],
    });
    c.egress.internal_destination_exceptions = vec!["127.0.0.1".into()];
    c.egress.workspace_internal_destination_exceptions = vec!["127.0.0.1".into()];
    c
}

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

async fn connect(server: &Server, root: &Login, org: Uuid, body: &Value) -> Resp {
    let path = format!("/api/admin/organizations/{org}/oidc");
    let res = send(server, "PUT", &path, root, Some(&body.to_string())).await;
    assert_eq!(res.status, 200, "{}", res.body);
    res
}

fn connection(idp: &Idp) -> Value {
    json!({"issuer": idp.issuer, "clientId": CLIENT_ID, "clientSecret": CLIENT_SECRET})
}

async fn assign_domain(server: &Server, root: &Login, org: Uuid, domain: &str) {
    let path = format!("/api/admin/organizations/{org}/jit-domains");
    let body = json!({ "domain": domain }).to_string();
    let res = send(server, "POST", &path, root, Some(&body)).await;
    assert_eq!(res.status, 200, "{}", res.body);
}

/// 接続先とドメインを設定した組織を作る。
async fn connected_org(server: &Server, root: &Login, slug: &str, idp: &Idp, domain: &str) -> Uuid {
    let org = create_org(server, root, slug, "{}").await;
    connect(server, root, org, &connection(idp)).await;
    assign_domain(server, root, org, domain).await;
    org
}

fn claims(sub: &str, email: &str) -> Value {
    json!({"sub": sub, "email": email, "email_verified": true})
}

/// 始めて、(短命のCookie, 認可のURL) を返す。
async fn begin(server: &Server, body: &Value) -> (String, String) {
    let res = request(server, "POST", LOGIN, &[], Some(&body.to_string())).await;
    assert_eq!(res.status, 200, "{}", res.body);
    (
        cookie_value(&res, "__Host-yomi_oidc").expect("flow cookie"),
        res.json_str("authorizationUrl").unwrap(),
    )
}

async fn back(server: &Server, path: &str, browser: &str, state: &str, code: &str) -> Resp {
    let path = format!("{path}?code={code}&state={state}");
    let cookie = format!("__Host-yomi_oidc={browser}");
    request(server, "GET", &path, &[("Cookie", &cookie)], None).await
}

const INSTANCE_CALLBACK: &str = "/api/admin/session/oidc/callback";

fn org_callback(org: Uuid) -> String {
    format!("/api/admin/session/oidc/organizations/{org}/callback")
}

/// 組織の入口で、IdPのクレームを使ってログインする（戻り先の応答を返す）。
async fn sign_in(server: &Server, org: Uuid, slug: &str, idp: &Idp, claims: Value) -> Resp {
    let (browser, url) = begin(server, &json!({ "organizationSlug": slug })).await;
    let (code, state) = idp.authorize(&url, claims);
    back(server, &org_callback(org), &browser, &state, &code).await
}

#[track_caller]
fn assert_refused(res: &Resp, code: &str) {
    assert!(
        location(res).ends_with(&format!("error={code}")),
        "{}",
        location(res)
    );
    assert!(cookie_value(res, "__Host-yomi_session").is_none());
}

async fn organizations_of(server: &Server, email: &str) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT m.organization_id FROM yomi.organization_members m JOIN yomi.users u ON u.id = m.user_id
         WHERE u.email = $1",
    )
    .bind(email)
    .fetch_all(&server.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn accounts_are_created_only_for_assigned_domains_and_only_in_the_organization() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        create_org(&server, &root, "unconnected", "{}").await;

        // 接続先のない組織と、存在しない組織は、同じ応答
        let info = async |slug: &str| {
            let path = format!("/api/admin/session/oidc?org={slug}");
            request(&server, "GET", &path, &[], None).await.body
        };
        assert_eq!(info("xorg").await, r#"{"enabled":true}"#);
        for slug in ["unconnected", "missing"] {
            assert_eq!(info(slug).await, r#"{"enabled":false}"#);
            let body = json!({ "organizationSlug": slug }).to_string();
            let res = request(&server, "POST", LOGIN, &[], Some(&body)).await;
            assert_eq!(
                (res.status, res.json_str("error").as_deref()),
                (404, Some("oidc_not_configured"))
            );
        }

        // 割り当てていないドメイン、サブドメイン、インスタンスのJITのドメイン、未確認のメールアドレスでは作らない。
        // インスタンスのJITのドメインは、後から設定に加えられて重なったときも、組織の入口では作らない
        sqlx::query(
            "INSERT INTO yomi.organization_jit_domains (domain, organization_id) VALUES ($1, $2)",
        )
        .bind(INSTANCE_DOMAIN)
        .bind(org)
        .execute(&server.pool)
        .await
        .unwrap();
        for domain in ["other.example.test", "sub.x.example.test", INSTANCE_DOMAIN] {
            let email = format!("a@{domain}");
            let res = sign_in(&server, org, "xorg", &idp, claims(&email, &email)).await;
            assert_refused(&res, "not_registered");
            assert!(!user_exists(&server, &email).await, "{email}");
        }
        let email = format!("new@{DOMAIN}");
        let mut unverified = claims("s1", &email);
        unverified["email_verified"] = json!(false);
        let res = sign_in(&server, org, "xorg", &idp, unverified).await;
        assert_refused(&res, "not_registered");
        assert!(!user_exists(&server, &email).await);

        // 割り当てたドメインなら作り、その組織にだけ所属させる。2回目も同じ利用者でログインする
        let res = sign_in(&server, org, "xorg", &idp, claims("s1", &email)).await;
        let s = complete(&server, &res).await;
        assert_eq!(organizations_of(&server, &email).await, [org]);
        let me = get(&server, "/api/admin/me", &s).await;
        assert!(me.body.contains(&email), "{}", me.body);
        let res = sign_in(&server, org, "xorg", &idp, claims("s1", &email)).await;
        complete(&server, &res).await;
        for table in ["sessions", "external_identities", "login_history"] {
            let sql = format!(
                "SELECT count(*) FROM yomi.{table} t JOIN yomi.users u ON u.id = t.user_id
                 WHERE u.email = $1 AND t.entrance_organization_id IS DISTINCT FROM $2"
            );
            let outside: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(&email)
                .bind(org)
                .fetch_one(&server.pool)
                .await
                .unwrap();
            assert_eq!(outside, 0, "{table}");
        }

        // 同じIdPのアカウントでも、インスタンスの入口ではログインできない（ひも付けは入口ごと）
        let mut at_instance = claims("s1", &email);
        at_instance["iss"] = json!(instance.issuer);
        let res = run_flow(&server, &instance, LOGIN, "{}", &[], at_instance).await;
        assert_refused(&res, "not_registered");

        // メールアドレスが同じでも、既存のアカウントにはひも付けない
        let existing = format!("existing@{DOMAIN}");
        create_user(&server.pool, &existing, false).await;
        let res = sign_in(&server, org, "xorg", &idp, claims("s2", &existing)).await;
        assert_refused(&res, "not_registered");
    })
    .await;
}

#[tokio::test]
async fn removed_members_cannot_come_back_through_the_entrance() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        let email = format!("leaver@{DOMAIN}");
        let login = async || sign_in(&server, org, "xorg", &idp, claims("s1", &email)).await;
        let s = complete(&server, &login().await).await;

        // ドメインを外しても、既にいる人はログインできる（止まるのは新しい作成だけ）
        let path = format!("/api/admin/organizations/{org}/jit-domains/{DOMAIN}");
        assert_eq!(
            send(&server, "DELETE", &path, &root, None).await.status,
            204
        );
        complete(&server, &login().await).await;
        let other = format!("late@{DOMAIN}");
        let res = sign_in(&server, org, "xorg", &idp, claims("s2", &other)).await;
        assert_refused(&res, "not_registered");
        assign_domain(&server, &root, org, DOMAIN).await;

        // 無効にされた利用者は、ログインできない
        for (disabled, reason) in [(true, Some("not_registered")), (false, None)] {
            sqlx::query("UPDATE yomi.users SET disabled = $2 WHERE email = $1")
                .bind(&email)
                .bind(disabled)
                .execute(&server.pool)
                .await
                .unwrap();
            let res = login().await;
            match reason {
                Some(code) => assert_refused(&res, code),
                None => drop(complete(&server, &res).await),
            }
        }

        // 組織から外すと、ひも付けが残っていてもログインできず、所属も戻らない
        let id: Uuid = sqlx::query_scalar("SELECT id FROM yomi.users WHERE email = $1")
            .bind(&email)
            .fetch_one(&server.pool)
            .await
            .unwrap();
        let path = format!("/api/admin/organizations/{org}/members/{id}");
        let res = send(&server, "DELETE", &path, &root, None).await;
        assert!(res.status < 300, "{} {}", res.status, res.body);
        assert_eq!(get(&server, "/api/admin/me", &s).await.status, 401);
        assert_refused(&login().await, "not_registered");
        assert!(organizations_of(&server, &email).await.is_empty());
    })
    .await;
}

/// 組織の管理者のIdPが、利用者を別のIdPへ回しても、そのIdPの認可コードは、始めた入口では使われない。
#[tokio::test]
async fn a_login_finishes_only_at_the_callback_of_the_entrance_it_started_from() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        let y = connected_org(&server, &root, "yorg", &idp, "y.example.test").await;

        // IdPに登録する戻り先は、組織ごとに違う
        let path = format!("/api/admin/organizations/{x}/oidc");
        let shown = parse(&get(&server, &path, &root).await);
        let redirect = shown["redirectUri"].as_str().unwrap().to_owned();
        assert!(redirect.ends_with(&org_callback(x)), "{redirect}");
        let (browser, url) = begin(&server, &json!({"organizationSlug": "xorg"})).await;
        let sent = url::Url::parse(&url).unwrap();
        let sent = sent
            .query_pairs()
            .find(|(k, _)| k == "redirect_uri")
            .unwrap();
        assert_eq!(sent.1, redirect);

        // X の入口で始めたものは、インスタンスと Y の戻り先では受け付けない（途中の状態も使い切らない）
        let (code, state) = idp.authorize(&url, claims("s1", &format!("a@{DOMAIN}")));
        for wrong in [INSTANCE_CALLBACK.to_owned(), org_callback(y)] {
            let res = back(&server, &wrong, &browser, &state, &code).await;
            assert_refused(&res, "invalid_state");
        }
        let res = back(&server, &org_callback(x), &browser, &state, &code).await;
        complete(&server, &res).await;

        // 逆に、インスタンスの入口で始めたものは、X の戻り先では受け付けない
        let (browser, url) = begin(&server, &json!({})).await;
        let email = format!("b@{INSTANCE_DOMAIN}");
        let (code, state) = instance.authorize(&url, claims("s2", &email));
        let res = back(&server, &org_callback(x), &browser, &state, &code).await;
        assert_refused(&res, "invalid_state");
        let res = back(&server, INSTANCE_CALLBACK, &browser, &state, &code).await;
        complete(&server, &res).await;
    })
    .await;
}

/// 管理画面は IdP の認可のURLへ移動するので、`javascript:` などのURLを返す IdP は使わない。
#[tokio::test]
async fn identity_providers_cannot_send_the_browser_to_a_script_url() {
    with_scratch(|app, migration| async move {
        let instance = start_idp().await;
        let idp = start_idp_with(|discovery| {
            discovery["authorization_endpoint"] = json!("javascript:alert(document.domain)//");
        })
        .await;
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        let body = r#"{"organizationSlug":"xorg"}"#;
        let res = request(&server, "POST", LOGIN, &[], Some(body)).await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (502, Some("idp_unreachable"))
        );
    })
    .await;
}

#[tokio::test]
async fn changing_the_connection_ends_its_sessions_and_tokens() {
    with_scratch(|app, migration| async move {
        let instance = start_idp().await;
        let (old, new) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &old, DOMAIN).await;
        let other = connected_org(&server, &root, "yorg", &old, "y.example.test").await;
        let email = format!("a@{DOMAIN}");
        let in_other = "a@y.example.test";
        let res = sign_in(&server, other, "yorg", &old, claims("sy", in_other)).await;
        let in_other = complete(&server, &res).await;

        let login = async || {
            let res = sign_in(&server, org, "xorg", &old, claims("s1", &email)).await;
            let s = complete(&server, &res).await;
            // 入口で発行したトークンがあることにする
            let token = yomi_server::auth::token::generate();
            sqlx::query(
                "INSERT INTO yomi.personal_tokens
                     (id, user_id, name, token_hash, display_prefix, scopes, workspace_ids, expires_at, entrance_organization_id)
                 SELECT $1, id, 't', $2, 'p', ARRAY['read'], '{}', now() + interval '1 day', $3
                 FROM yomi.users WHERE email = $4",
            )
            .bind(Uuid::new_v4())
            .bind(yomi_server::auth::token::digest(&token))
            .bind(org)
            .bind(&email)
            .execute(&server.pool)
            .await
            .unwrap();
            s
        };
        let live_tokens = async || -> i64 {
            sqlx::query_scalar(
                "SELECT count(*) FROM yomi.personal_tokens
                 WHERE entrance_organization_id = $1 AND revoked_at IS NULL",
            )
            .bind(org)
            .fetch_one(&server.pool)
            .await
            .unwrap()
        };
        let me = async |s: &Login| get(&server, "/api/admin/me", s).await.status;

        // 秘密の値だけの入れ替えでは、失効しない
        let s = login().await;
        connect(&server, &root, org, &connection(&old)).await;
        assert_eq!((me(&s).await, live_tokens().await), (200, 1));

        // クライアントIDを変えると失効する。途中のログインも続けられない
        let (browser, url) = begin(&server, &json!({"organizationSlug": "xorg"})).await;
        let (code, state) = old.authorize(&url, claims("s1", &email));
        let mut changed = connection(&old);
        changed["clientId"] = json!("another-client");
        connect(&server, &root, org, &changed).await;
        assert_eq!((me(&s).await, live_tokens().await), (401, 0));
        let res = back(&server, &org_callback(org), &browser, &state, &code).await;
        assert_refused(&res, "invalid_state");

        // 発行者を変えても失効する。ひも付けは発行者ごとなので、別のIdPの同じ `sub` ではログインできない
        connect(&server, &root, org, &connection(&old)).await;
        let s = login().await;
        connect(&server, &root, org, &connection(&new)).await;
        assert_eq!((me(&s).await, live_tokens().await), (401, 0));
        let res = sign_in(&server, org, "xorg", &new, claims("s1", &email)).await;
        assert_refused(&res, "not_registered");

        // 元のIdPに戻せば、残っていたひも付けでログインできる。消しても失効する
        connect(&server, &root, org, &connection(&old)).await;
        let s = login().await;
        let path = format!("/api/admin/organizations/{org}/oidc");
        assert_eq!(send(&server, "DELETE", &path, &root, None).await.status, 204);
        assert_eq!((me(&s).await, live_tokens().await), (401, 0));

        // ほかの組織の入口と、パスワードのセッションは、影響を受けない
        assert_eq!((me(&in_other).await, me(&root).await), (200, 200));
    })
    .await;
}

#[tokio::test]
async fn invitations_need_the_same_organization_and_an_assigned_domain() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        let y = connected_org(&server, &root, "yorg", &idp, "y.example.test").await;
        let invite = async |org: Uuid, email: &str| {
            let path = format!("/api/admin/organizations/{org}/invitations");
            let body = json!({ "email": email }).to_string();
            let res = send(&server, "POST", &path, &root, Some(&body)).await;
            assert_eq!(res.status, 201, "{}", res.body);
            let url = res.json_str("inviteUrl").unwrap();
            let token = invitation_token(&url);
            json!({"organizationSlug": "xorg", "invitationToken": token})
        };
        let accept = async |body: &Value, email: &str| {
            let (browser, url) = begin(&server, body).await;
            let (code, state) = idp.authorize(&url, claims(email, email));
            back(&server, &org_callback(x), &browser, &state, &code).await
        };

        // Y の招待は、X の入口では、ない招待と同じ応答
        let email = format!("a@{DOMAIN}");
        let other = invite(y, &email).await;
        let missing = json!({"organizationSlug": "xorg", "invitationToken": "missing"});
        let mut answers = Vec::new();
        for body in [&other, &missing] {
            let res = request(&server, "POST", LOGIN, &[], Some(&body.to_string())).await;
            assert_eq!(res.status, 400, "{}", res.body);
            answers.push(res.body);
        }
        assert_eq!(answers[0], answers[1]);

        // 割り当てていないドメインでは、アカウントがあってもなくても同じ理由で断る
        let (outsider, registered) = ("new@other.example.test", "old@other.example.test");
        create_user(&server.pool, registered, false).await;
        for address in [outsider, registered] {
            let body = invite(x, address).await;
            assert_refused(&accept(&body, address).await, "domain_not_assigned");
        }
        assert!(!user_exists(&server, outsider).await);

        // 割り当てたドメインなら承諾でき、X にだけ所属する
        let body = invite(x, &email).await;
        assert_refused(
            &accept(&body, &format!("b@{DOMAIN}")).await,
            "email_mismatch",
        );
        complete(&server, &accept(&body, &email).await).await;
        assert_eq!(organizations_of(&server, &email).await, [x]);
    })
    .await;
}

/// 組織の管理者が偽れるログインで登録した端末を、パスワードの総当たりの抜け道にさせない。
#[tokio::test]
async fn devices_seen_at_the_entrance_are_not_known_to_the_password_login() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        // パスワードを持つ人が、組織の入口のひも付けも持つ
        let email = format!("member@{DOMAIN}");
        let (id, password) = user(&server, &email, false, false).await;
        sqlx::query("INSERT INTO yomi.organization_members (organization_id, user_id) VALUES ($1, $2)")
            .bind(org)
            .bind(id)
            .execute(&server.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO yomi.external_identities (id, user_id, issuer, subject, entrance_organization_id)
             VALUES ($1, $2, $3, 's1', $4)",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(&idp.issuer)
        .bind(org)
        .execute(&server.pool)
        .await
        .unwrap();
        let res = sign_in(&server, org, "xorg", &idp, claims("s1", &email)).await;
        let device = cookie_value(&res, "__Host-yomi_device").expect("device cookie");
        let at_entrance = complete(&server, &res).await;

        // 本人には、新しい端末のログインとして残る。組織の入口の履歴には、その入口のログインだけが出る
        let history = async |s: &Login| parse(&get(&server, "/api/admin/me/login-history", s).await);
        let all = history(&password).await.to_string();
        assert_eq!(all.matches("\"newDevice\":true").count(), 2, "{all}");
        let shown = history(&at_entrance).await.to_string();
        assert_eq!(shown.matches("\"newDevice\"").count(), 1, "{shown}");

        // アカウントが待ち時間中なら、その端末からでもパスワードを試せない
        for i in 0..5 {
            let ip = format!("198.18.60.{i}");
            assert_eq!(login_raw(&server, &email, "wrong-password-0001", &ip).await.status, 401);
        }
        let body = json!({"email": email, "password": PASSWORD}).to_string();
        let cookie = format!("__Host-yomi_device={device}");
        let headers = [("X-Forwarded-For", "198.18.60.9"), ("Cookie", cookie.as_str())];
        let res = request(&server, "POST", "/api/admin/session", &headers, Some(&body)).await;
        assert_eq!(res.status, 401, "{}", res.body);
    })
    .await;
}

/// ログインの途中の状態が使われるまで待つ（戻り先の処理が、IdPとのやり取りに進んだ）。
async fn wait_until_flows_are_taken(server: &Server) {
    for _ in 0..200 {
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.oidc_logins")
            .fetch_one(&server.pool)
            .await
            .unwrap();
        if left == 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the callback did not start");
}

/// IdPとやり取りする間に接続先が変わったら、既にいる人も、自動の作成も、招待の承諾も、ログインさせない。
#[tokio::test]
async fn logins_in_flight_stop_when_the_connection_changes() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        let [member, fresh, invited] =
            ["member", "fresh", "invited"].map(|n| format!("{n}@{DOMAIN}"));
        let res = sign_in(&server, org, "xorg", &idp, claims(&member, &member)).await;
        complete(&server, &res).await;
        let path = format!("/api/admin/organizations/{org}/invitations");
        let body = json!({ "email": invited }).to_string();
        let res = send(&server, "POST", &path, &root, Some(&body)).await;
        let url = res.json_str("inviteUrl").unwrap();
        let token = invitation_token(&url);

        for (email, body, reason) in [
            (
                &member,
                json!({"organizationSlug": "xorg"}),
                "not_registered",
            ),
            (
                &fresh,
                json!({"organizationSlug": "xorg"}),
                "oidc_not_configured",
            ),
            (
                &invited,
                json!({"organizationSlug": "xorg", "invitationToken": token}),
                "oidc_not_configured",
            ),
        ] {
            let (browser, url) = begin(&server, &body).await;
            let (code, state) = idp.authorize(&url, claims(email, email));
            let hold = idp.hold_tokens.write().await;
            let callback_path = org_callback(org);
            let finish = back(&server, &callback_path, &browser, &state, &code);
            let change = async {
                wait_until_flows_are_taken(&server).await;
                let mut changed = connection(&idp);
                changed["clientId"] = json!("another-client");
                connect(&server, &root, org, &changed).await;
                drop(hold);
            };
            let (res, ()) = tokio::join!(finish, change);
            assert_refused(&res, reason);
            connect(&server, &root, org, &connection(&idp)).await;
        }
        for email in [&fresh, &invited] {
            assert!(!user_exists(&server, email).await, "{email}");
        }
    })
    .await;
}

/// 認証を通ってからトークンを作るまでの間にセッションが失効したら、失効の後に残るトークンを作らせない。
#[tokio::test]
async fn revoked_sessions_cannot_leave_a_token_behind() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (id, root) = user(&server, "root@example.test", true, true).await;
        let org = create_org(&server, &root, "xorg", "{}").await;
        let ws = create_ws_in(&server, &root, org, "Blog").await;
        let ws = ws.json_str("id").unwrap();
        let ws_id: Uuid = ws.parse().unwrap();
        common::insert_membership(&server.pool, ws_id, id, "editor").await;
        let body = json!({"name": "t", "scopes": ["read"], "workspaceIds": [ws]}).to_string();
        let issue = || send(&server, "POST", "/api/admin/me/tokens", &root, Some(&body));
        let ok = issue().await;
        assert_eq!(ok.status, 201, "{}", ok.body);

        // 失効を確定する前は、認証は通る。発行は失効の確定を待ち、断られる
        let mut tx = server.pool.begin().await.unwrap();
        sqlx::query("UPDATE yomi.sessions SET revoked_at = now() WHERE user_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .unwrap();
        let revoke = async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            tx.commit().await.unwrap();
        };
        let (res, ()) = tokio::join!(issue(), revoke);
        assert_eq!(res.status, 401, "{}", res.body);
        let tokens: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.personal_tokens")
            .fetch_one(&server.pool)
            .await
            .unwrap();
        assert_eq!(tokens, 1);
    })
    .await;
}

/// サーバー管理者がインスタンスのために開けた内部の宛先は、組織の接続先からは使えない。
#[tokio::test]
async fn organization_identity_providers_use_the_workspace_destination_rules() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let mut c = cfg(&app, &migration, &instance);
        c.egress.workspace_internal_destination_exceptions.clear();
        let server = start(c).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = create_org(&server, &root, "xorg", "{}").await;
        // 保存のときの検査を通った後に、例外が外された場合
        let aad = yomi_server::organization_oidc::secret_aad(org);
        let sealed = server
            .state
            .keys
            .encrypt(CLIENT_SECRET.as_bytes(), &aad)
            .unwrap();
        sqlx::query(
            "INSERT INTO yomi.organization_oidc (organization_id, issuer, client_id, client_secret)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(org)
        .bind(&idp.issuer)
        .bind(CLIENT_ID)
        .bind(sealed)
        .execute(&server.pool)
        .await
        .unwrap();
        let start = async |body: &str| request(&server, "POST", LOGIN, &[], Some(body)).await;
        assert_eq!(start("{}").await.status, 200);
        let res = start(r#"{"organizationSlug":"xorg"}"#).await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (502, Some("idp_unreachable"))
        );
    })
    .await;
}

/// 本人のセッション `s` で、ひも付けか再認証（`path`）を始める。
async fn start_as(server: &Server, s: &Login, path: &str, body: Option<&Value>) -> Resp {
    let body = body.map(Value::to_string);
    send(server, "POST", path, s, body.as_deref()).await
}

/// 始めたものを、IdPのクレームを使って、組織の入口の戻り先で終える。
async fn finish_as(server: &Server, org: Uuid, started: &Resp, idp: &Idp, claims: Value) -> Resp {
    assert_eq!(started.status, 200, "{}", started.body);
    let browser = cookie_value(started, "__Host-yomi_oidc").expect("flow cookie");
    let url = started.json_str("authorizationUrl").unwrap();
    let (code, state) = idp.authorize(&url, claims);
    back(server, &org_callback(org), &browser, &state, &code).await
}

#[track_caller]
fn assert_code(res: &Resp, expected: (u16, &str)) {
    assert_eq!(
        (res.status, res.json_str("error").as_deref()),
        (expected.0, Some(expected.1)),
        "{}",
        res.body
    );
}

async fn linked(server: &Server, user: Uuid) -> Vec<(Uuid, Option<Uuid>)> {
    sqlx::query_as(
        "SELECT id, entrance_organization_id FROM yomi.external_identities WHERE user_id = $1 ORDER BY linked_at",
    )
    .bind(user)
    .fetch_all(&server.pool)
    .await
    .unwrap()
}

async fn remove_from_org(server: &Server, root: &Login, org: Uuid, user: Uuid) {
    let path = format!("/api/admin/organizations/{org}/members/{user}");
    let res = send(server, "DELETE", &path, root, None).await;
    assert!(res.status < 300, "{} {}", res.status, res.body);
}

const LINK: &str = "/api/admin/me/identities/oidc/start";
const REAUTH: &str = "/api/admin/session/reauth/oidc";

#[tokio::test]
async fn members_link_their_account_at_the_entrance() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        create_org(&server, &root, "unconnected", "{}").await;
        // メールアドレスのドメインは、ひも付けには関係しない
        let email = "member@elsewhere.example.test";
        let (id, s) = join_org(&server, &root, org, email).await;
        let (_, outsider) = user(&server, "outsider@example.test", false, true).await;
        let at = |slug: &str| json!({ "organizationSlug": slug });

        // 所属していない組織、接続先のない組織、存在しない組織は、同じ応答
        for (who, slug) in [(&outsider, "xorg"), (&s, "unconnected"), (&s, "missing")] {
            let res = start_as(&server, who, LINK, Some(&at(slug))).await;
            assert_code(&res, (404, "oidc_not_configured"));
        }

        // 確認していないメールアドレスではひも付けない。確認済みなら、その入口だけにひも付ける
        let link = async |claims: Value| {
            let started = start_as(&server, &s, LINK, Some(&at("xorg"))).await;
            finish_as(&server, org, &started, &idp, claims).await
        };
        let mut unverified = claims("s1", email);
        unverified["email_verified"] = json!(false);
        assert_refused(&link(unverified).await, "email_not_verified");
        let res = link(claims("s1", email)).await;
        assert!(
            location(&res).ends_with("?purpose=link"),
            "{}",
            location(&res)
        );
        assert!(cookie_value(&res, "__Host-yomi_session").is_none());
        let entrances: Vec<_> = linked(&server, id)
            .await
            .into_iter()
            .map(|(_, e)| e)
            .collect();
        assert_eq!(entrances, [Some(org)]);
        assert_refused(&link(claims("s2", email)).await, "already_linked");

        // 組織の入口でログインでき、そのセッションからは、どの入口のひも付けも始められない
        let res = sign_in(&server, org, "xorg", &idp, claims("s1", email)).await;
        let sso = complete(&server, &res).await;
        for body in [None, Some(at("xorg"))] {
            let res = start_as(&server, &sso, LINK, body.as_ref()).await;
            assert_code(&res, (403, "organization_session_restricted"));
        }

        // 組織の入口で始めたひも付けは、インスタンスの戻り先では終えられない
        let started = start_as(&server, &s, LINK, Some(&at("xorg"))).await;
        let browser = cookie_value(&started, "__Host-yomi_oidc").unwrap();
        let url = started.json_str("authorizationUrl").unwrap();
        let (code, state) = idp.authorize(&url, claims("s3", email));
        let res = back(&server, INSTANCE_CALLBACK, &browser, &state, &code).await;
        assert_refused(&res, "invalid_state");

        // ひも付けには再認証が要る
        expire_reauth(&server.pool, email).await;
        let res = start_as(&server, &s, LINK, Some(&at("xorg"))).await;
        assert_code(&res, (403, "reauth_required"));
    })
    .await;
}

/// IdPとやり取りする間に、組織から外されるか、始めたセッションが失効したら、ひも付けを残さない。
#[tokio::test]
async fn links_in_flight_stop_when_the_person_loses_access() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        let body = json!({"organizationSlug": "xorg"});

        let email = format!("leaver@{DOMAIN}");
        let (id, s) = join_org(&server, &root, org, &email).await;
        let started = start_as(&server, &s, LINK, Some(&body)).await;
        remove_from_org(&server, &root, org, id).await;
        let res = finish_as(&server, org, &started, &idp, claims("s1", &email)).await;
        assert_refused(&res, "oidc_not_configured");
        assert!(linked(&server, id).await.is_empty());

        // 接続先が変わったときも同じ
        let email = format!("member@{DOMAIN}");
        let (id, s) = join_org(&server, &root, org, &email).await;
        let started = start_as(&server, &s, LINK, Some(&body)).await;
        let hold = idp.hold_tokens.write().await;
        let finish = finish_as(&server, org, &started, &idp, claims("s3", &email));
        let change = async {
            wait_until_flows_are_taken(&server).await;
            let mut changed = connection(&idp);
            changed["clientId"] = json!("another-client");
            connect(&server, &root, org, &changed).await;
            drop(hold);
        };
        let (res, ()) = tokio::join!(finish, change);
        assert_refused(&res, "oidc_not_configured");
        assert!(linked(&server, id).await.is_empty());
        connect(&server, &root, org, &connection(&idp)).await;

        let email = format!("stolen@{DOMAIN}");
        let (id, s) = join_org(&server, &root, org, &email).await;
        let started = start_as(&server, &s, LINK, Some(&body)).await;
        let hold = idp.hold_tokens.write().await;
        let finish = finish_as(&server, org, &started, &idp, claims("s2", &email));
        let revoke = async {
            wait_until_flows_are_taken(&server).await;
            sqlx::query("UPDATE yomi.sessions SET revoked_at = now() WHERE user_id = $1")
                .bind(id)
                .execute(&server.pool)
                .await
                .unwrap();
            drop(hold);
        };
        let (res, ()) = tokio::join!(finish, revoke);
        assert_refused(&res, "session_expired");
        assert!(linked(&server, id).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn entrance_sessions_reauthenticate_with_the_identity_provider_of_the_organization() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        let email = format!("a@{DOMAIN}");
        let res = sign_in(&server, org, "xorg", &idp, claims("s1", &email)).await;
        let s = complete(&server, &res).await;
        let other = format!("b@{DOMAIN}");
        let res = sign_in(&server, org, "xorg", &idp, claims("s2", &other)).await;
        complete(&server, &res).await;
        let me = async || parse(&get(&server, "/api/admin/me", &s).await);
        assert_eq!(me().await["idpReauthAllowed"], json!(true));

        expire_reauth(&server.pool, &email).await;
        let fresh = async || me().await["reauthSecondsLeft"].as_i64().unwrap() > 0;
        assert!(!fresh().await);
        let login_again = |sub: &str, email: &str, auth_time: i64| {
            let mut c = claims(sub, email);
            c["auth_time"] = json!(auth_time);
            c
        };
        let now = chrono_now();
        // ほかの人のアカウントと、前のログインのままの応答では、再認証にならない
        for (again, reason) in [
            (login_again("s2", &other, now + 5), "identity_mismatch"),
            (login_again("s1", &email, now - 3600), "invalid_id_token"),
        ] {
            let started = start_as(&server, &s, REAUTH, None).await;
            let res = finish_as(&server, org, &started, &idp, again).await;
            assert_refused(&res, reason);
            assert!(!fresh().await, "{reason}");
        }
        // 組織の IdP へ送る。インスタンスの IdP の戻り先では終えられない
        let started = start_as(&server, &s, REAUTH, None).await;
        let url = started.json_str("authorizationUrl").unwrap();
        assert!(url.starts_with(&idp.issuer), "{url}");
        let browser = cookie_value(&started, "__Host-yomi_oidc").unwrap();
        let (code, state) = idp.authorize(&url, login_again("s1", &email, now + 5));
        let res = back(&server, INSTANCE_CALLBACK, &browser, &state, &code).await;
        assert_refused(&res, "invalid_state");
        let res = back(&server, &org_callback(org), &browser, &state, &code).await;
        assert!(
            location(&res).ends_with("?purpose=reauth"),
            "{}",
            location(&res)
        );
        assert!(fresh().await);

        // IdPでの再認証だけでは、多要素認証は変えられない（ほかにログインする手段がない人の最初のパスキーを除く）
        let res = start_as(&server, &s, "/api/admin/me/mfa/totp", None).await;
        assert_eq!(res.status, 403, "{}", res.body);

        // 組織の管理者は、パスキーだけ
        sqlx::query(
            "INSERT INTO yomi.organization_admins (organization_id, user_id)
             SELECT $1, id FROM yomi.users WHERE email = $2",
        )
        .bind(org)
        .bind(&email)
        .execute(&server.pool)
        .await
        .unwrap();
        assert_eq!(me().await["idpReauthAllowed"], json!(false));
        let res = start_as(&server, &s, REAUTH, None).await;
        assert_code(&res, (422, "reauth_method_not_allowed"));
    })
    .await;
}

/// 組織の入口のひも付けは、その組織にしか届かないので、最後のログイン手段を消せる理由にならない。
#[tokio::test]
async fn organization_links_do_not_count_as_a_way_to_sign_in() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        // パスワードのない人が、インスタンスの入口でログインし、組織の入口にもひも付ける
        let email = format!("a@{INSTANCE_DOMAIN}");
        let res = run_flow(&server, &instance, LOGIN, "{}", &[], claims("i1", &email)).await;
        let s = complete(&server, &res).await;
        let id: Uuid = sqlx::query_scalar("SELECT id FROM yomi.users WHERE email = $1")
            .bind(&email)
            .fetch_one(&server.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO yomi.organization_members (organization_id, user_id) VALUES ($1, $2)",
        )
        .bind(org)
        .bind(id)
        .execute(&server.pool)
        .await
        .unwrap();
        let body = json!({"organizationSlug": "xorg"});
        let started = start_as(&server, &s, LINK, Some(&body)).await;
        let res = finish_as(&server, org, &started, &idp, claims("o1", &email)).await;
        assert!(
            location(&res).ends_with("?purpose=link"),
            "{}",
            location(&res)
        );

        let links = linked(&server, id).await;
        let of = |entrance| links.iter().find(|(_, e)| *e == entrance).unwrap().0;
        let unlink = async |identity: Uuid| {
            let path = format!("/api/admin/me/identities/{identity}");
            send(&server, "DELETE", &path, &s, None).await
        };
        assert_code(&unlink(of(None)).await, (409, "last_sign_in_method"));
        assert_eq!(unlink(of(Some(org))).await.status, 204);
        assert_eq!(linked(&server, id).await.len(), 1);
    })
    .await;
}

/// 本人に見えるのは、所属している組織だけ。招待のリンクは、接続先のある組織のものだけに短い名前を入れる。
#[tokio::test]
async fn people_see_their_own_organizations_and_where_to_accept_invitations() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        let y = create_org(&server, &root, "yorg", "{}").await;
        create_org(&server, &root, "hidden", "{}").await;
        let (id, member) = user(&server, "member@example.test", false, false).await;
        for org in [x, y] {
            sqlx::query(
                "INSERT INTO yomi.organization_members (organization_id, user_id) VALUES ($1, $2)",
            )
            .bind(org)
            .bind(id)
            .execute(&server.pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO yomi.organization_admins (organization_id, user_id) VALUES ($1, $2)",
        )
        .bind(y)
        .bind(id)
        .execute(&server.pool)
        .await
        .unwrap();
        let path = "/api/admin/me/organizations";
        let res = get(&server, path, &member).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(
            parse(&res),
            json!([
                {"id": x, "slug": "xorg", "name": "Org xorg", "isAdmin": false, "ssoEnabled": true, "ssoSignInRequired": false, "ssoExempt": false},
                {"id": y, "slug": "yorg", "name": "Org yorg", "isAdmin": true, "ssoEnabled": false, "ssoSignInRequired": false, "ssoExempt": false},
            ])
        );
        // サーバー管理者でも、所属していない組織は出ない
        let res = get(&server, path, &root).await;
        assert_eq!((res.status, res.body.as_str()), (200, "[]"));
        let res = request(&server, "GET", path, &[], None).await;
        assert_eq!(res.status, 401, "{}", res.body);

        // ワークスペースへの招待も、その組織のものとして扱う
        let ws = create_ws_in(&server, &root, x, "ws").await;
        assert_eq!(ws.status, 201, "{}", ws.body);
        let ws = ws.json_str("id").unwrap();
        let email = "invited@example.test";
        for (path, body, slug) in [
            (
                format!("organizations/{x}"),
                json!({"email": email}),
                Some("xorg"),
            ),
            (format!("organizations/{y}"), json!({"email": email}), None),
            (
                format!("workspaces/{ws}"),
                json!({"email": email, "role": "editor"}),
                Some("xorg"),
            ),
        ] {
            let path = format!("/api/admin/{path}/invitations");
            let res = send(&server, "POST", &path, &root, Some(&body.to_string())).await;
            assert_eq!(res.status, 201, "{}", res.body);
            let url = res.json_str("inviteUrl").unwrap();
            let suffix = slug.map(|s| format!("&org={s}")).unwrap_or_default();
            let expected = format!("#token={}{suffix}", invitation_token(&url));
            assert!(url.ends_with(&expected), "{url}");
        }

        // 削除を始めた組織は出さない
        sqlx::query("UPDATE yomi.organizations SET deleting_at = now() WHERE id = $1")
            .bind(y)
            .execute(&server.state.migration)
            .await
            .unwrap();
        let own = parse(&get(&server, "/api/admin/me/organizations", &member).await);
        assert_eq!(own.as_array().map(Vec::len), Some(1), "{own}");
        assert_eq!(own[0]["id"], json!(x));
    })
    .await;
}

const ACCEPT: &str = "/api/admin/invitations/accept";
const ACCEPT_AS_MEMBER: &str = "/api/admin/me/invitations/accept";

/// 組織に招待する。`exempt_days` があれば、その日数だけSSO必須の例外にする招待。
async fn invite_to(
    server: &Server,
    s: &Login,
    org: Uuid,
    email: &str,
    exempt_days: Option<i32>,
) -> Resp {
    let mut body = json!({ "email": email });
    if let Some(days) = exempt_days {
        let until: String = sqlx::query_scalar(
            r#"SELECT to_char((now() + make_interval(days => $1)) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')"#,
        )
        .bind(days)
        .fetch_one(&server.pool)
        .await
        .unwrap();
        body["ssoExemptUntil"] = json!(until);
    }
    let path = format!("/api/admin/organizations/{org}/invitations");
    send(server, "POST", &path, s, Some(&body.to_string())).await
}

async fn token_to(
    server: &Server,
    s: &Login,
    org: Uuid,
    email: &str,
    exempt: Option<i32>,
) -> String {
    let res = invite_to(server, s, org, email, exempt).await;
    assert_eq!(res.status, 201, "{}", res.body);
    invitation_token(&res.json_str("inviteUrl").unwrap())
}

/// SSO必須を切り替える（切り替えの条件は `sso_required.rs` で確かめる）。
async fn require_sso(server: &Server, org: Uuid, required: bool) {
    sqlx::query(
        "UPDATE yomi.organization_oidc SET sso_required_since = CASE WHEN $2 THEN now() END WHERE organization_id = $1",
    )
    .bind(org)
    .bind(required)
    .execute(&server.pool)
    .await
    .unwrap();
}

async fn accept_as_new(server: &Server, token: &str) -> Resp {
    let body = json!({"token": token, "newPassword": PASSWORD}).to_string();
    request(server, "POST", ACCEPT, &[], Some(&body)).await
}

async fn accept_as(server: &Server, s: &Login, token: &str) -> Resp {
    let body = json!({ "token": token }).to_string();
    send(server, "POST", ACCEPT_AS_MEMBER, s, Some(&body)).await
}

/// 既にアカウントがある人は、元のアカウントでログインしてから、組織の入口のひも付けと承諾を同時に済ませる（INV-ORG-18）。
#[tokio::test]
async fn invited_people_link_and_accept_at_once() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        connected_org(&server, &root, "yorg", &idp, "y.example.test").await;
        require_sso(&server, org, true).await;
        let email = "invited@example.test";
        let (id, s) = user(&server, email, false, true).await;
        let (_, other) = user(&server, "other@example.test", false, true).await;
        let token = token_to(&server, &root, org, email, None).await;
        let with = |slug: Option<&str>, token: &str| {
            let mut body = json!({ "invitationToken": token });
            if let Some(slug) = slug {
                body["organizationSlug"] = json!(slug);
            }
            body
        };

        // パスワードのセッションだけでは承諾できない
        assert_code(
            &accept_as(&server, &s, &token).await,
            (403, "organization_sso_required"),
        );

        // 宛先でない人、ほかの組織の入口、組織を選ばないもの、ないトークンは、すべて同じ応答
        let body = with(Some("xorg"), &token);
        for (who, body) in [
            (&other, &body),
            (&s, &with(Some("yorg"), &token)),
            (&s, &with(None, &token)),
            (&s, &with(Some("xorg"), "missing")),
        ] {
            assert_code(
                &start_as(&server, who, LINK, Some(body)).await,
                (400, "invalid_token"),
            );
        }

        // 途中で招待が取り消されたら、所属もひも付けも残さない
        let started = start_as(&server, &s, LINK, Some(&body)).await;
        let token = token_to(&server, &root, org, email, None).await;
        let res = finish_as(&server, org, &started, &idp, claims("s1", email)).await;
        assert_refused(&res, "invitation_invalid");
        assert!(linked(&server, id).await.is_empty());
        assert!(organizations_of(&server, email).await.is_empty());

        // 誰かのひも付けが既にあるアカウントでは、承諾も残さない
        let (taken_by, _) = join_with_link(&server, org, &idp.issuer, "taken").await;
        let body = with(Some("xorg"), &token);
        let started = start_as(&server, &s, LINK, Some(&body)).await;
        let res = finish_as(&server, org, &started, &idp, claims("taken", email)).await;
        assert_refused(&res, "already_linked");
        assert!(organizations_of(&server, email).await.is_empty());
        assert_eq!(linked(&server, taken_by).await.len(), 1);

        let link = async |token: &str| {
            let started = start_as(&server, &s, LINK, Some(&with(Some("xorg"), token))).await;
            finish_as(&server, org, &started, &idp, claims("s1", email)).await
        };
        let res = link(&token).await;
        assert!(
            location(&res).ends_with("?purpose=link"),
            "{}",
            location(&res)
        );
        assert_eq!(organizations_of(&server, email).await, [org]);
        complete(
            &server,
            &sign_in(&server, org, "xorg", &idp, claims("s1", email)).await,
        )
        .await;

        // 外された後に招待し直されたら、残っているひも付けのまま承諾できる
        remove_from_org(&server, &root, org, id).await;
        let token = token_to(&server, &root, org, email, None).await;
        let res = link(&token).await;
        assert!(
            location(&res).ends_with("?purpose=link"),
            "{}",
            location(&res)
        );
        assert_eq!(organizations_of(&server, email).await, [org]);
        assert_eq!(linked(&server, id).await.len(), 1);
    })
    .await;
}

/// 組織の入口のひも付けを持つ所属者。
async fn join_with_link(server: &Server, org: Uuid, issuer: &str, subject: &str) -> (Uuid, Login) {
    let (id, s) = user(server, &format!("{subject}@example.test"), false, false).await;
    sqlx::query("INSERT INTO yomi.organization_members (organization_id, user_id) VALUES ($1, $2)")
        .bind(org)
        .bind(id)
        .execute(&server.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO yomi.external_identities (id, user_id, issuer, subject, entrance_organization_id)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(Uuid::new_v4())
    .bind(id)
    .bind(issuer)
    .bind(subject)
    .bind(org)
    .execute(&server.pool)
    .await
    .unwrap();
    (id, s)
}

/// 例外に指定した招待だけが、SSO必須の組織でもパスワードで承諾でき、所属と同時に例外になる（INV-ORG-16・18）。
#[tokio::test]
async fn only_exempt_invitations_are_accepted_without_the_entrance() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let server = start(cfg(&app, &migration, &instance)).await;
        let (root_id, root) = user(&server, "root@example.test", true, true).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        let (admin, password) = join_org(&server, &root, org, "admin@example.test").await;
        let admins = format!("/api/admin/organizations/{org}/admins/{admin}");
        assert!(send(&server, "PUT", &admins, &root, None).await.status < 300);
        // 有効にする前に送った、例外でない招待も断る
        let plain = token_to(&server, &root, org, "plain@example.test", None).await;
        require_sso(&server, org, true).await;

        assert_code(&accept_as_new(&server, &plain).await, (403, "organization_sso_required"));
        let body = json!({ "invitationToken": plain }).to_string();
        let res = request(&server, "POST", LOGIN, &[], Some(&body)).await;
        assert_code(&res, (403, "organization_sso_required"));
        assert!(!user_exists(&server, "plain@example.test").await);

        // インスタンスの入口で始めた後に有効になったときも、承諾させない
        require_sso(&server, org, false).await;
        let (browser, url) = begin(&server, &json!({ "invitationToken": plain })).await;
        require_sso(&server, org, true).await;
        let (code, state) = instance.authorize(&url, claims("p1", "plain@example.test"));
        let res = back(&server, INSTANCE_CALLBACK, &browser, &state, &code).await;
        assert_refused(&res, "organization_sso_required");
        assert!(!user_exists(&server, "plain@example.test").await);

        // 例外の招待を出せる人と期限は、例外の指定と同じ。自分宛には出せない
        require_sso(&server, org, false).await;
        let res = invite_to(&server, &password, org, "guest@example.test", Some(30)).await;
        assert_code(&res, (403, "organization_sign_in_needed"));
        require_sso(&server, org, true).await;
        for days in [-1, 366] {
            let res = invite_to(&server, &root, org, "guest@example.test", Some(days)).await;
            assert_eq!(res.status, 400, "{}", res.body);
        }
        let res = invite_to(&server, &root, org, "root@example.test", Some(30)).await;
        assert_code(&res, (403, "self_exemption_not_allowed"));

        let guest = token_to(&server, &root, org, "guest@example.test", Some(30)).await;
        let path = format!("/api/admin/organizations/{org}/invitations");
        let pending = parse(&get(&server, &path, &root).await);
        let of = |email: &str| {
            let all = pending.as_array().unwrap();
            all.iter().find(|i| i["email"] == json!(email)).unwrap()["ssoExemptUntil"].clone()
        };
        assert!(of("guest@example.test").is_string());
        assert!(of("plain@example.test").is_null());
        let exemptions = async || {
            let path = format!("/api/admin/organizations/{org}/sso-exemptions");
            parse(&get(&server, &path, &root).await)["exemptions"].as_array().unwrap().clone()
        };
        assert!(exemptions().await.is_empty(), "not before the acceptance");
        let res = accept_as_new(&server, &guest).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let now = exemptions().await;
        assert_eq!(now.len(), 1);
        assert_eq!(now[0]["email"], json!("guest@example.test"));
        assert_eq!(now[0]["expiresAt"], of("guest@example.test"));
        assert_eq!(now[0]["designatedBy"], json!(root_id), "the inviter");

        // 既にアカウントがある人も、例外の招待ならパスワードのセッションで承諾できる
        let (existing, s) = user(&server, "existing@example.test", false, true).await;
        let token = token_to(&server, &root, org, "existing@example.test", Some(30)).await;
        let res = accept_as(&server, &s, &token).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert!(exemptions().await.iter().any(|e| e["userId"] == json!(existing)));

        // 承諾の前に所属していた人は、例外の招待を承諾しても例外にならない
        let (joined, s) = user(&server, "joined@example.test", false, true).await;
        let token = token_to(&server, &root, org, "joined@example.test", Some(30)).await;
        sqlx::query("INSERT INTO yomi.organization_members (organization_id, user_id) VALUES ($1, $2)")
            .bind(org)
            .bind(joined)
            .execute(&server.pool)
            .await
            .unwrap();
        assert_eq!(accept_as(&server, &s, &token).await.status, 200);
        assert!(!exemptions().await.iter().any(|e| e["userId"] == json!(joined)));

        // ワークスペースへの招待も、パスワードでは承諾できない
        let ws = create_ws_in(&server, &root, org, "ws").await.json_str("id").unwrap();
        let path = format!("/api/admin/workspaces/{ws}/invitations");
        for email in ["joined@example.test", "new@example.test"] {
            let body = json!({"email": email, "role": "editor"}).to_string();
            let res = send(&server, "POST", &path, &root, Some(&body)).await;
            let token = invitation_token(&res.json_str("inviteUrl").unwrap());
            let res = if email == "new@example.test" {
                accept_as_new(&server, &token).await
            } else {
                accept_as(&server, &s, &token).await
            };
            assert_code(&res, (403, "organization_sso_required"));
        }

        // 例外の期限を過ぎた招待は、例外でない招待と同じ
        let late = token_to(&server, &root, org, "late@example.test", Some(1)).await;
        sqlx::query("UPDATE yomi.invitations SET sso_exempt_until = now() - interval '1 second' WHERE email = 'late@example.test'")
            .execute(&server.pool)
            .await
            .unwrap();
        assert_code(&accept_as_new(&server, &late).await, (403, "organization_sso_required"));

        // 管理者から外された人が出した招待は使えない
        let theirs = token_to(&server, &root, org, "theirs@example.test", Some(30)).await;
        sqlx::query("UPDATE yomi.invitations SET invited_by = $1 WHERE email = 'theirs@example.test'")
            .bind(admin)
            .execute(&server.pool)
            .await
            .unwrap();
        let second = token_to(&server, &root, org, "second@example.test", Some(30)).await;
        let res = accept_as_new(&server, &second).await;
        let other = res.json_str("userId").unwrap();
        let path = format!("/api/admin/organizations/{org}/admins/{other}");
        assert!(send(&server, "PUT", &path, &root, None).await.status < 300);
        let res = send(&server, "DELETE", &admins, &root, None).await;
        assert!(res.status < 300, "{}", res.body);
        assert_code(&accept_as_new(&server, &theirs).await, (400, "invalid_token"));
    })
    .await;
}

/// 招待の途中で組織の管理者から外されたら、招待を残さない。組織から外された人・止められた人が出した招待も使えない。
#[tokio::test]
async fn invitations_do_not_outlive_the_standing_of_the_inviter() {
    with_scratch(|app, migration| async move {
        let (instance, idp) = (start_idp().await, start_idp().await);
        let (port, _smtp) = fake_smtp().await;
        let (_, root) = {
            let server = start(cfg(&app, &migration, &instance)).await;
            user(&server, "root@example.test", true, true).await
        };
        let mut with_mail = cfg(&app, &migration, &instance);
        with_mail.smtp = Some(smtp_config(port));
        let server = start(with_mail).await;
        let org = connected_org(&server, &root, "xorg", &idp, DOMAIN).await;
        require_sso(&server, org, true).await;
        let mut inviters = Vec::new();
        for name in ["demoted", "removed", "disabled", "remaining"] {
            let (id, _) = join_with_link(&server, org, &idp.issuer, name).await;
            sqlx::query("INSERT INTO yomi.organization_admins (organization_id, user_id) VALUES ($1, $2)")
                .bind(org)
                .bind(id)
                .execute(&server.pool)
                .await
                .unwrap();
            pretend_passkey(&server, id).await;
            inviters.push((id, entrance_session(&server, id, org, "passkey").await));
        }
        let usable = async || -> Vec<String> {
            sqlx::query_scalar(
                "SELECT email FROM yomi.invitations WHERE accepted_at IS NULL AND revoked_at IS NULL ORDER BY email",
            )
            .fetch_all(&server.pool)
            .await
            .unwrap()
        };
        for (i, (_, s)) in inviters.iter().enumerate() {
            let res = invite_to(&server, s, org, &format!("guest{i}@example.test"), Some(30)).await;
            assert_eq!(res.status, 201, "{}", res.body);
        }
        assert_eq!(usable().await.len(), 4);

        // 外す操作が確定するまで招待は待たされ、確定した後に断られる
        let (demoted, s) = &inviters[0];
        let mut tx = server.pool.begin().await.unwrap();
        yomi_server::organizations::lock_admins(&mut tx, org).await.unwrap();
        yomi_server::organizations::revoke_admin(&mut *tx, org, *demoted).await.unwrap();
        let invite = invite_to(&server, s, org, "late@example.test", Some(30));
        let demote = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            tx.commit().await.unwrap();
        };
        let (res, ()) = tokio::join!(invite, demote);
        assert_code(&res, (404, "not_found"));
        assert!(!usable().await.contains(&"late@example.test".to_owned()));

        remove_from_org(&server, &root, org, inviters[1].0).await;
        yomi_server::auth::users::set_disabled(&server.pool, inviters[2].0, true).await.unwrap();
        assert_eq!(usable().await, ["guest0@example.test", "guest3@example.test"]);
    })
    .await;
}
