//! OIDC/SSO の結合テスト（本物のPostgreSQLとHTTPを使う。IdPはこのテストの中の擬似IdP）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::idp::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use yomi_server::config::OidcConfig;

const JIT_DOMAIN: &str = "jit.example.test";

fn oidc_config(
    app: &yomi_server::config::DatabaseConfig,
    migration: &yomi_server::config::DatabaseConfig,
    idp: &Idp,
) -> yomi_server::config::Config {
    let mut c = config(app, migration);
    c.auth.oidc = Some(OidcConfig {
        issuer: idp.issuer.clone(),
        client_id: CLIENT_ID.into(),
        client_secret: CLIENT_SECRET.into(),
        display_name: "Example SSO".into(),
        jit_domains: vec![JIT_DOMAIN.into()],
    });
    c.egress.internal_destination_exceptions = vec!["127.0.0.1".into()];
    c
}

#[tokio::test]
async fn jit_requires_verified_email_and_matching_domain() {
    with_scratch(|app, migration| async move {
        let idp = start_idp().await;
        let server = start(oidc_config(&app, &migration, &idp)).await;

        let info = request(&server, "GET", "/api/admin/session/oidc", &[], None).await;
        assert_eq!(info.status, 200);
        assert!(
            info.body.contains("\"enabled\":true") && info.body.contains("Example SSO"),
            "{}",
            info.body
        );

        // email_verified がない・false・文字列の "true" なら作らない
        for verified in [Value::Null, json!(false), json!("true")] {
            let email = format!("u{}@{JIT_DOMAIN}", uuid::Uuid::new_v4().simple());
            let mut claims = json!({"sub": uuid::Uuid::new_v4().to_string(), "email": email});
            if !verified.is_null() {
                claims["email_verified"] = verified.clone();
            }
            let res = run_flow(&server, &idp, LOGIN, "{}", &[], claims).await;
            assert_eq!(res.status, 303);
            assert!(
                location(&res).ends_with("/admin/sso/complete?purpose=login&error=not_registered"),
                "{verified}: {}",
                location(&res)
            );
            assert!(cookie_value(&res, "__Host-yomi_session").is_none());
            assert!(!user_exists(&server, &email).await, "{verified}");
        }

        // ドメインが違えば作らない（サブドメインも）
        let email = format!("u@sub.{JIT_DOMAIN}");
        let res = run_flow(
            &server,
            &idp,
            LOGIN,
            "{}",
            &[],
            json!({"sub": "s-sub", "email": email, "email_verified": true}),
        )
        .await;
        assert!(location(&res).contains("error=not_registered"));
        assert!(!user_exists(&server, &email).await);

        // 確認済みで、ドメインが一致すれば作る。2回目は同じ利用者でログインする
        let email = format!("new@{JIT_DOMAIN}");
        let claims = json!({"sub": "s-new", "email": email, "email_verified": true});
        let s = complete(
            &server,
            &run_flow(&server, &idp, LOGIN, "{}", &[], claims.clone()).await,
        )
        .await;
        let me = get(&server, "/api/admin/me", &s).await;
        assert_eq!(me.status, 200, "{}", me.body);
        assert!(
            me.body.contains("\"sso\":true") && me.body.contains(&email),
            "{}",
            me.body
        );
        assert!(me.body.contains("\"idpReauthAllowed\":true"), "{}", me.body);
        let s2 = complete(
            &server,
            &run_flow(&server, &idp, LOGIN, "{}", &[], claims).await,
        )
        .await;
        assert_eq!(get(&server, "/api/admin/me", &s2).await.status, 200);
        let users: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.users WHERE email = $1")
            .bind(&email)
            .fetch_one(&server.pool)
            .await
            .unwrap();
        assert_eq!(users, 1);
        // SSOのセッションでは、パスワードでの再認証はできない
        let r = send(
            &server,
            "POST",
            "/api/admin/session/reauth",
            &s,
            Some(r#"{"password":"x"}"#),
        )
        .await;
        assert_eq!(r.status, 422, "{}", r.body);
    })
    .await;
}

#[tokio::test]
async fn existing_accounts_are_not_linked_by_email() {
    with_scratch(|app, migration| async move {
        let idp = start_idp().await;
        let server = start(oidc_config(&app, &migration, &idp)).await;
        let email = format!("existing@{JIT_DOMAIN}");
        create_user(&server.pool, &email, false).await;
        let res = run_flow(
            &server,
            &idp,
            LOGIN,
            "{}",
            &[],
            json!({"sub": "attacker", "email": email, "email_verified": true}),
        )
        .await;
        assert!(
            location(&res).contains("error=not_registered"),
            "{}",
            location(&res)
        );
        let linked: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.external_identities")
            .fetch_one(&server.pool)
            .await
            .unwrap();
        assert_eq!(linked, 0);
    })
    .await;
}

#[tokio::test]
async fn state_is_bound_to_the_browser_and_used_once() {
    with_scratch(|app, migration| async move {
        let idp = start_idp().await;
        let server = start(oidc_config(&app, &migration, &idp)).await;
        let claims =
            json!({"sub": "s1", "email": format!("a@{JIT_DOMAIN}"), "email_verified": true});
        let res = request(&server, "POST", LOGIN, &[], Some("{}")).await;
        let browser = cookie_value(&res, "__Host-yomi_oidc").unwrap();
        let (code, state) = idp.authorize(&res.json_str("authorizationUrl").unwrap(), claims);

        // 別のブラウザ（Cookieが違う・ない）では使えない
        let other = callback(&server, "someone-else", &state, &code).await;
        assert!(
            location(&other).ends_with("?error=invalid_state"),
            "{}",
            location(&other)
        );
        let none = request(
            &server,
            "GET",
            &format!("/api/admin/session/oidc/callback?code={code}&state={state}"),
            &[],
            None,
        )
        .await;
        assert!(location(&none).contains("error=invalid_state"));
        // 戻り先は、短命のCookieを消す
        assert!(
            none.set_cookies()
                .iter()
                .any(|c| c.starts_with("__Host-yomi_oidc=;") && c.contains("Max-Age=0"))
        );

        let ok = callback(&server, &browser, &state, &code).await;
        complete(&server, &ok).await;
        // 2回目は使えない
        let replay = callback(&server, &browser, &state, &code).await;
        assert!(
            location(&replay).contains("error=invalid_state"),
            "{}",
            location(&replay)
        );
    })
    .await;
}

#[tokio::test]
async fn id_tokens_are_verified() {
    with_scratch(|app, migration| async move {
        let idp = start_idp().await;
        let server = start(oidc_config(&app, &migration, &idp)).await;
        let base =
            || json!({"sub": "s-v", "email": format!("v@{JIT_DOMAIN}"), "email_verified": true});
        let mut cases = Vec::new();
        let mut c = base();
        c["nonce"] = json!("another-nonce");
        cases.push(("nonce", c));
        let mut c = base();
        c["aud"] = json!("someone-else");
        cases.push(("aud", c));
        let mut c = base();
        c["iss"] = json!("https://evil.example.test");
        cases.push(("iss", c));
        let mut c = base();
        c["exp"] = json!(chrono_now() - 3600);
        cases.push(("exp", c));
        let mut c = base();
        c["aud"] = json!([CLIENT_ID, "other"]);
        cases.push(("azp", c));
        for (what, claims) in cases {
            let res = run_flow(&server, &idp, LOGIN, "{}", &[], claims).await;
            assert!(
                location(&res).contains("error=invalid_id_token"),
                "{what}: {}",
                location(&res)
            );
            assert!(
                cookie_value(&res, "__Host-yomi_session").is_none(),
                "{what}"
            );
        }
        assert!(!user_exists(&server, &format!("v@{JIT_DOMAIN}")).await);
        // 複数の aud でも、azp がこのクライアントなら通す
        let mut c = base();
        c["aud"] = json!([CLIENT_ID, "other"]);
        c["azp"] = json!(CLIENT_ID);
        complete(&server, &run_flow(&server, &idp, LOGIN, "{}", &[], c).await).await;
    })
    .await;
}

#[tokio::test]
async fn sso_admins_need_a_passkey_for_admin_operations() {
    with_scratch(|app, migration| async move {
        let idp = start_idp().await;
        let server = start(oidc_config(&app, &migration, &idp)).await;
        let email = "admin@example.test";
        create_user(&server.pool, email, true).await;
        let pw = login(&server, email, PASSWORD).await;

        // 本人の操作でひも付ける（email_verified が必要）
        let link = "/api/admin/me/identities/oidc/start";
        let headers = [
            ("Cookie", pw.cookie_header()),
            ("X-CSRF-Token", pw.csrf.clone()),
        ];
        let h: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let res = run_flow(
            &server,
            &idp,
            link,
            "{}",
            &h,
            json!({"sub": "admin-sub", "email": email, "email_verified": false}),
        )
        .await;
        assert!(
            location(&res).ends_with("?purpose=link&error=email_not_verified"),
            "{}",
            location(&res)
        );
        let res = run_flow(
            &server,
            &idp,
            link,
            "{}",
            &h,
            json!({"sub": "admin-sub", "email": email, "email_verified": true}),
        )
        .await;
        assert!(
            location(&res).ends_with("?purpose=link"),
            "{}",
            location(&res)
        );
        assert!(cookie_value(&res, "__Host-yomi_session").is_none());
        // 同じ発行者の2つ目はひも付けない
        let res = run_flow(
            &server,
            &idp,
            link,
            "{}",
            &h,
            json!({"sub": "admin-sub-2", "email": email, "email_verified": true}),
        )
        .await;
        assert!(
            location(&res).contains("error=already_linked"),
            "{}",
            location(&res)
        );

        // SSOでログインした管理者: パスキーがないので管理操作はできない
        let sso = complete(
            &server,
            &run_flow(
                &server,
                &idp,
                LOGIN,
                "{}",
                &[],
                json!({"sub": "admin-sub", "email": email, "email_verified": true}),
            )
            .await,
        )
        .await;
        let me = get(&server, "/api/admin/me", &sso).await;
        assert!(me.body.contains("\"passkeyRequired\":true"), "{}", me.body);
        assert!(
            me.body.contains("\"idpReauthAllowed\":false"),
            "{}",
            me.body
        );
        let res = send(
            &server,
            "POST",
            "/api/admin/workspaces",
            &sso,
            Some(r#"{"name":"sso-admin-ws"}"#),
        )
        .await;
        assert_eq!(res.status, 403, "{}", res.body);
        assert!(res.body.contains("mfa_required"), "{}", res.body);
        // 管理者は、IdPでの再ログインでは再認証できない
        let res = send(
            &server,
            "POST",
            "/api/admin/session/reauth/oidc",
            &sso,
            None,
        )
        .await;
        assert_eq!(res.status, 422, "{}", res.body);
        // パスキーの登録は、ログインの直後なら始められる
        let res = send(
            &server,
            "POST",
            "/api/admin/me/mfa/passkeys",
            &sso,
            Some(r#"{"name":"key"}"#),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);

        let audit: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM yomi.audit_log WHERE action = 'auth.identity_linked'",
        )
        .fetch_one(&server.pool)
        .await
        .unwrap();
        assert_eq!(audit, 1);
    })
    .await;
}

#[tokio::test]
async fn invitations_can_be_accepted_with_sso() {
    with_scratch(|app, migration| async move {
        let idp = start_idp().await;
        let server = start(oidc_config(&app, &migration, &idp)).await;
        create_user(&server.pool, "root@example.test", true).await;
        let root = login(&server, "root@example.test", PASSWORD).await;
        enroll(&server, &root).await;
        let res = send(
            &server,
            "POST",
            "/api/admin/workspaces",
            &root,
            Some(r#"{"name":"Blog"}"#),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);
        let ws = res.json_str("id").unwrap();
        let invited = "invited@corp.example.test";
        let res = send(
            &server,
            "POST",
            &format!("/api/admin/workspaces/{ws}/invitations"),
            &root,
            Some(&format!(r#"{{"email":"{invited}","role":"editor"}}"#)),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);
        let at = res.body.find("#token=").expect("link") + "#token=".len();
        let token: String = res.body[at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let body = format!(r#"{{"invitationToken":"{token}"}}"#);
        // 宛先と違うメールアドレス、未確認のメールアドレスでは承諾しない
        let res = run_flow(
            &server,
            &idp,
            LOGIN,
            &body,
            &[],
            json!({"sub": "inv", "email": "other@corp.example.test", "email_verified": true}),
        )
        .await;
        assert!(
            location(&res).ends_with("?purpose=invite&error=email_mismatch"),
            "{}",
            location(&res)
        );
        let res = run_flow(
            &server,
            &idp,
            LOGIN,
            &body,
            &[],
            json!({"sub": "inv", "email": invited, "email_verified": false}),
        )
        .await;
        assert!(
            location(&res).contains("error=email_not_verified"),
            "{}",
            location(&res)
        );
        assert!(!user_exists(&server, invited).await);
        // JITの対象外のドメインでも、招待なら作る
        let s = complete(
            &server,
            &run_flow(
                &server,
                &idp,
                LOGIN,
                &body,
                &[],
                json!({"sub": "inv", "email": invited, "email_verified": true}),
            )
            .await,
        )
        .await;
        let res = get(&server, "/api/admin/workspaces", &s).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert!(res.body.contains(&ws), "{}", res.body);
        // 使った招待は、もう使えない
        let res = request(&server, "POST", LOGIN, &[], Some(&body)).await;
        assert_eq!(res.status, 400, "{}", res.body);
    })
    .await;
}

/// SSOのログインでも、ログインの前に持っていたセッションは失効させる（Q107。パスワードのログインと同じ）。
/// 失敗したSSOでは、持っていたセッションを失効させない。
#[tokio::test]
async fn sso_login_replaces_the_session_presented_before() {
    with_scratch(|app, migration| async move {
        let idp = start_idp().await;
        let server = start(oidc_config(&app, &migration, &idp)).await;
        let claims =
            json!({"sub": "s-fix", "email": format!("fix@{JIT_DOMAIN}"), "email_verified": true});
        let before = complete(
            &server,
            &run_flow(&server, &idp, LOGIN, "{}", &[], claims.clone()).await,
        )
        .await;

        // 戻り先に、前のセッションのCookieも付けて戻る
        let flow_with_session = |claims: Value| {
            let (server, idp, before) = (&server, &idp, &before);
            async move {
                let res = request(server, "POST", LOGIN, &[], Some("{}")).await;
                assert_eq!(res.status, 200, "{}", res.body);
                let browser = cookie_value(&res, "__Host-yomi_oidc").unwrap();
                let (code, state) =
                    idp.authorize(&res.json_str("authorizationUrl").unwrap(), claims);
                let path = format!("/api/admin/session/oidc/callback?code={code}&state={state}");
                let cookie = format!(
                    "__Host-yomi_oidc={browser}; __Host-yomi_session={}",
                    before.cookie
                );
                request(server, "GET", &path, &[("Cookie", &cookie)], None).await
            }
        };

        // 失敗（登録のない人）: 前のセッションはそのまま
        let failed = flow_with_session(
            json!({"sub": "s-none", "email": "none@elsewhere.test", "email_verified": true}),
        )
        .await;
        assert!(
            location(&failed).contains("error=not_registered"),
            "{}",
            location(&failed)
        );
        assert_eq!(get(&server, "/api/admin/me", &before).await.status, 200);

        // 成功: 新しいセッションになり、前のセッションは使えない
        let res = flow_with_session(claims).await;
        let after = complete(&server, &res).await;
        assert_ne!(after.cookie, before.cookie);
        assert_eq!(get(&server, "/api/admin/me", &after).await.status, 200);
        assert_eq!(get(&server, "/api/admin/me", &before).await.status, 401);
    })
    .await;
}

/// 組織の入口のひも付けとセッションは、インスタンスのIdPの入口では使えない（INV-ORG-12）。
#[tokio::test]
async fn organization_entrances_are_separate_from_the_instance_entrance() {
    with_scratch(|app, migration| async move {
        let idp = start_idp().await;
        let server = start(oidc_config(&app, &migration, &idp)).await;
        let email = format!("entrance@{JIT_DOMAIN}");
        let claims = json!({"sub": "s-entrance", "email": email, "email_verified": true});
        let login = async || run_flow(&server, &idp, LOGIN, "{}", &[], claims.clone()).await;
        let s = complete(&server, &login().await).await;

        // 既定の組織の入口でログインしたセッションは、インスタンスのIdPでは再認証できない
        // （その組織の接続先がないので、再認証の手段がない）
        let reauth = async || {
            send(
                &server,
                "POST",
                "/api/admin/session/reauth/oidc",
                &s,
                Some("{}"),
            )
            .await
        };
        assert_eq!(reauth().await.status, 200);
        for table in ["sessions", "external_identities"] {
            let sql = format!(
                "UPDATE yomi.{table} SET entrance_organization_id =
                     (SELECT id FROM yomi.organizations WHERE is_default)"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&server.pool)
                .await
                .unwrap();
        }
        let res = reauth().await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (404, Some("oidc_not_configured"))
        );

        // 発行者と sub が同じでも、組織の入口のひも付けでは、インスタンスの入口からログインできない
        let res = login().await;
        assert!(
            location(&res).contains("error=not_registered"),
            "{}",
            location(&res)
        );
        assert!(cookie_value(&res, "__Host-yomi_session").is_none());
    })
    .await;
}
