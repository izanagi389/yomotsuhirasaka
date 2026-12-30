//! 組織のSSO必須（INV-ORG-14〜17）の結合テスト（本物のPostgreSQL。13-security.md「OIDC/SSO」の「SSO必須」）。
//! 組織の入口でログインしたセッションは、DBに直接作る。本物の IdP でのログインからの約束は
//! `tests/invariants/sso-required.test.ts` で確かめる。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::content::*;
use common::organizations::*;
use common::server::*;
use common::{insert_membership, with_scratch};
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::auth::session;

const NOT_FOUND: (u16, Option<&str>) = (404, Some("not_found"));

#[track_caller]
fn assert_error(res: &Resp, expected: (u16, Option<&str>), what: &str) {
    assert_eq!(
        (res.status, res.json_str("error").as_deref()),
        expected,
        "{what}: {}",
        res.body
    );
}

#[track_caller]
fn assert_ok(res: &Resp, what: &str) {
    assert!(res.status < 300, "{what}: {} {}", res.status, res.body);
}

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

async fn call(server: &Server, s: &Login, method: &str, path: &str, body: Option<Value>) -> Resp {
    let body = body.map(|b| b.to_string());
    let path = format!("/api/admin{path}");
    send(server, method, &path, s, body.as_deref()).await
}

async fn read(server: &Server, s: &Login, path: &str) -> Resp {
    call(server, s, "GET", path, None).await
}

async fn read_with_token(server: &Server, secret: &str, path: &str) -> Resp {
    let authorization = format!("Bearer {secret}");
    let headers = [("Authorization", authorization.as_str())];
    request(server, "GET", &format!("/api/admin{path}"), &headers, None).await
}

async fn switch(server: &Server, s: &Login, org: Uuid, required: bool) -> Resp {
    let path = format!("/organizations/{org}/sso-required");
    call(server, s, "PUT", &path, Some(json!({"required": required}))).await
}

/// 接続先を設定した組織。
struct Org {
    id: Uuid,
    ws: Uuid,
}

async fn organization(server: &Server, root: &Login, slug: &str) -> Org {
    let id = create_org(server, root, slug, "{}").await;
    let res = create_ws_in(server, root, id, &format!("ws-{slug}")).await;
    assert_ok(&res, "create a workspace");
    connect(server, id).await;
    Org {
        id,
        ws: res.json_str("id").unwrap().parse().unwrap(),
    }
}

/// 接続先があることにする（このテストでは IdP と通信しないので、秘密の値は使わない）。
async fn connect(server: &Server, org: Uuid) {
    sqlx::query(
        "INSERT INTO yomi.organization_oidc (organization_id, issuer, client_id, client_secret)
         VALUES ($1, 'https://idp.example.test', 'cms', 'sealed')",
    )
    .bind(org)
    .execute(&server.pool)
    .await
    .unwrap();
}

/// 組織とそのワークスペースの管理者にする（パスキーも登録済み）。
async fn administers(server: &Server, org: &Org, person: Uuid) {
    insert_membership(&server.pool, org.ws, person, "admin").await;
    sqlx::query("INSERT INTO yomi.organization_admins (organization_id, user_id) VALUES ($1, $2)")
        .bind(org.id)
        .bind(person)
        .execute(&server.pool)
        .await
        .unwrap();
}

async fn issue_token(server: &Server, s: &Login, workspaces: &[Uuid]) -> String {
    let body = json!({"scopes": ["read"], "workspaceIds": workspaces});
    let res = call(server, s, "POST", "/me/tokens", Some(body)).await;
    assert_ok(&res, "issue a personal token");
    res.json_str("token").unwrap()
}

#[tokio::test]
async fn only_the_entrance_reaches_an_organization_that_requires_sso() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (person, password) = user(&server, "admin@example.test", false, true).await;
        let x = organization(&server, &root, "xorg").await;
        let y = organization(&server, &root, "yorg").await;
        administers(&server, &x, person).await;
        administers(&server, &y, person).await;
        pretend_passkey(&server, person).await;
        let entrance = entrance_session(&server, person, x.id, "passkey").await;
        let token = issue_token(&server, &password, &[x.ws, y.ws]).await;
        let entrance_token = issue_token(&server, &entrance, &[x.ws]).await;

        let of = |org: &Org| {
            [
                format!("/workspaces/{}", org.ws),
                format!("/workspaces/{}/members", org.ws),
                format!("/organizations/{}/members", org.id),
                format!("/organizations/{}/sso-required", org.id),
            ]
        };
        for path in of(&x) {
            assert_ok(&read(&server, &password, &path).await, "before the switch");
        }
        assert_ok(&switch(&server, &entrance, x.id, true).await, "turn on");

        // パスワードのセッションとトークンは X に届かず、Y には今までどおり届く。サーバー管理者は対象外
        for path in of(&x) {
            assert_error(&read(&server, &password, &path).await, NOT_FOUND, &path);
            assert_ok(&read(&server, &entrance, &path).await, "the entrance");
            assert_ok(&read(&server, &root, &path).await, "a server administrator");
        }
        for path in of(&y) {
            assert_ok(
                &read(&server, &password, &path).await,
                "another organization",
            );
        }
        let media = |org: &Org| format!("/workspaces/{}/media", org.ws);
        assert_error(
            &read_with_token(&server, &token, &media(&x)).await,
            NOT_FOUND,
            "a token",
        );
        assert_ok(
            &read_with_token(&server, &token, &media(&y)).await,
            "a token in Y",
        );
        assert_ok(
            &read_with_token(&server, &entrance_token, &media(&x)).await,
            "a token of the entrance",
        );

        // 一覧にも X のものは出ない。本人の組織の一覧にだけ、SSOでのログインが必要なことを出す
        for path in ["/workspaces", "/organizations", "/me/tokens"] {
            let seen = read(&server, &password, path).await;
            assert_ok(&seen, path);
            assert!(
                !seen.body.contains(&x.ws.to_string()),
                "{path}: {}",
                seen.body
            );
            assert!(
                seen.body.contains(&y.id.to_string()) || seen.body.contains(&y.ws.to_string()),
                "{path}: {}",
                seen.body
            );
        }
        let organizations = read(&server, &password, "/organizations").await;
        assert!(
            !organizations.body.contains(&x.id.to_string()),
            "{}",
            organizations.body
        );
        let states = async |s: &Login| {
            parse(&read(&server, s, "/me/organizations").await)
                .as_array()
                .unwrap()
                .iter()
                .map(|o| {
                    (
                        o["id"].clone(),
                        o["isAdmin"] == json!(true),
                        o["ssoSignInRequired"] == json!(true),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            states(&password).await,
            [(json!(x.id), false, true), (json!(y.id), true, false)]
        );
        assert_eq!(states(&entrance).await, [(json!(x.id), true, false)]);

        // X の招待も、パスワードのセッションでは承諾できない
        let invited = json!({"email": "guest@example.test"});
        let res = call(
            &server,
            &root,
            "POST",
            &format!("/organizations/{}/invitations", x.id),
            Some(invited),
        )
        .await;
        assert_ok(&res, "invite");
        let secret = invitation_token(&res.json_str("inviteUrl").unwrap());
        let (_, guest) = user(&server, "guest@example.test", false, false).await;
        let res = call(
            &server,
            &guest,
            "POST",
            "/me/invitations/accept",
            Some(json!({"token": secret})),
        )
        .await;
        assert_error(
            &res,
            (403, Some("organization_sso_required")),
            "accept with a password session",
        );

        // 無効にすれば、同じセッションとトークンが、また届く
        assert_ok(&switch(&server, &entrance, x.id, false).await, "turn off");
        for path in of(&x) {
            assert_ok(&read(&server, &password, &path).await, "after turning off");
        }
        assert_ok(
            &read_with_token(&server, &token, &media(&x)).await,
            "a token after turning off",
        );
    })
    .await;
}

#[tokio::test]
async fn the_switch_needs_the_entrance_and_a_passkey() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (person, password) = user(&server, "admin@example.test", false, true).await;
        let (member, _) = user(&server, "member@example.test", false, true).await;
        let x = organization(&server, &root, "xorg").await;
        administers(&server, &x, person).await;
        insert_membership(&server.pool, x.ws, member, "admin").await;
        for id in [person, member] {
            pretend_passkey(&server, id).await;
        }
        let needs_sign_in = (403, Some("organization_sign_in_needed"));
        let needs_reauth = (403, Some("reauth_required"));
        let entrance = entrance_session(&server, person, x.id, "passkey").await;
        let just_signed_in = entrance_session(&server, person, x.id, "oidc").await;
        let by_code = entrance_session(&server, person, x.id, "totp").await;
        let member_entrance = entrance_session(&server, member, x.id, "passkey").await;

        for (s, expected, who) in [
            (&password, needs_sign_in, "password session"),
            (&root, needs_sign_in, "server administrator"),
            (&just_signed_in, needs_reauth, "without a passkey check"),
            (&by_code, needs_reauth, "confirmed with a code"),
            (&member_entrance, NOT_FOUND, "not an administrator"),
        ] {
            assert_error(&switch(&server, s, x.id, true).await, expected, who);
        }

        // 有効にする前に、使えなくなるものの数を見せる（ほかの入口と、サーバー管理者のものは数えない）
        issue_token(&server, &password, &[x.ws]).await;
        issue_token(&server, &entrance, &[x.ws]).await;
        let path = format!("/organizations/{}/sso-required", x.id);
        let seen = parse(&read(&server, &entrance, &path).await);
        assert_eq!(
            seen,
            json!({"required": false, "since": null,
                   "impact": {"sessions": 2, "personalTokens": 1, "unlinkedMembers": 2, "apiKeys": 0}})
        );

        // 秘密の値を入れ替えたら、新しい値でログインし直すまで有効にできない
        sqlx::query("UPDATE yomi.organization_oidc SET updated_at = now() WHERE organization_id = $1")
            .bind(x.id)
            .execute(&server.pool)
            .await
            .unwrap();
        assert_error(&switch(&server, &entrance, x.id, true).await, needs_sign_in, "an unproven secret");
        let entrance = entrance_session(&server, person, x.id, "passkey").await;

        let on = parse(&switch(&server, &entrance, x.id, true).await);
        assert_eq!(on["required"], json!(true));
        // もう一度有効にしても、時刻も記録も変わらない
        let again = parse(&switch(&server, &entrance, x.id, true).await);
        assert_eq!(again["since"], on["since"]);

        for (s, expected, who) in [
            (&password, NOT_FOUND, "password session"),
            (&just_signed_in, needs_reauth, "without a passkey check"),
            (&member_entrance, NOT_FOUND, "not an administrator"),
        ] {
            assert_error(&switch(&server, s, x.id, false).await, expected, who);
        }
        // 必須の間は、サーバー管理者でも接続先を消せない
        let oidc = format!("/organizations/{}/oidc", x.id);
        let locked = (409, Some("sso_required"));
        assert_error(&call(&server, &root, "DELETE", &oidc, None).await, locked, "remove the connection");
        assert_ok(&switch(&server, &root, x.id, false).await, "a server administrator turns it off");
        assert_ok(&call(&server, &root, "DELETE", &oidc, None).await, "remove the connection");

        let actions: Vec<String> = sqlx::query_scalar(
            "SELECT action FROM yomi.audit_log WHERE organization_id = $1 AND action LIKE 'organization.sso_required%'
             ORDER BY created_at",
        )
        .bind(x.id)
        .fetch_all(&server.pool)
        .await
        .unwrap();
        assert_eq!(actions, ["organization.sso_required_enabled", "organization.sso_required_disabled"]);
    })
    .await;
}

#[tokio::test]
async fn preview_tokens_from_before_the_switch_stop_working() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, deploy_token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &deploy_token, "blog", &blog_manifest(), "").await;
        assert_ok(&res, "deploy");
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let org: Uuid =
            sqlx::query_scalar("SELECT organization_id FROM yomi.workspaces WHERE id = $1")
                .bind(ws)
                .fetch_one(&server.pool)
                .await
                .unwrap();
        connect(&server, org).await;
        let (person, _) = user(&server, "admin@example.test", false, true).await;
        administers(&server, &Org { id: org, ws }, person).await;
        pretend_passkey(&server, person).await;
        let entrance = entrance_session(&server, person, org, "passkey").await;

        let body = json!({"name": "site", "scopes": ["read"], "purpose": "server"});
        let res = call(
            &server,
            &root,
            "POST",
            &format!("/workspaces/{ws}/api-keys"),
            Some(body),
        )
        .await;
        assert_ok(&res, "create an API key");
        let key = format!("Bearer {}", res.json_str("key").unwrap());
        let body = json!({"contentType": "post", "fields": {}});
        let res = call(
            &server,
            &root,
            "POST",
            &format!("/workspaces/{ws}/entries"),
            Some(body),
        )
        .await;
        assert_ok(&res, "create an entry");
        let path = format!(
            "/workspaces/{ws}/entries/{}/preview-tokens",
            res.json_str("id").unwrap()
        );
        let issue = async || {
            let res = call(&server, &root, "POST", &path, Some(json!({}))).await;
            assert_ok(&res, "issue a preview token");
            res.json_str("token").unwrap()
        };
        let preview = async |token: &str| {
            let headers = [
                ("Authorization", key.as_str()),
                ("X-Yomi-Preview-Token", token),
            ];
            request(&server, "GET", &format!("/ws/{ws}/preview"), &headers, None).await
        };

        let before = issue().await;
        assert_ok(&preview(&before).await, "before the switch");
        assert_ok(&switch(&server, &entrance, org, true).await, "turn on");
        let refused = (401, Some("invalid_preview_token"));
        assert_error(&preview(&before).await, refused, "issued before the switch");
        assert_ok(&preview(&issue().await).await, "issued after the switch");
    })
    .await;
}

/// このセッションで、CMS側のパスキーで再認証したことにする（署名の照合はこのテストでは使わない）。
async fn confirm_with_passkey(server: &Server, s: &Login) {
    let id: Uuid = sqlx::query_scalar("SELECT id FROM yomi.sessions WHERE token_hash = $1")
        .bind(yomi_server::auth::token::digest(&s.cookie))
        .fetch_one(&server.pool)
        .await
        .unwrap();
    session::mark_reauthenticated(&server.pool, id, session::Method::Passkey)
        .await
        .unwrap();
    // 後からコードで再認証しても、確かめたことは消えない
    session::mark_reauthenticated(&server.pool, id, session::Method::Totp)
        .await
        .unwrap();
}

/// 今から `days` 日後（RFC 3339）。
async fn in_days(server: &Server, days: i32) -> String {
    sqlx::query_scalar(
        r#"SELECT to_char((now() + make_interval(days => $1)) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')"#,
    )
    .bind(days)
    .fetch_one(&server.pool)
    .await
    .unwrap()
}

async fn exempt(server: &Server, s: &Login, org: Uuid, user: Uuid, days: i32) -> Resp {
    let body = json!({"expiresAt": in_days(server, days).await});
    let path = format!("/organizations/{org}/sso-exemptions/{user}");
    call(server, s, "PUT", &path, Some(body)).await
}

#[tokio::test]
async fn exempt_people_need_a_passkey_and_tokens_issued_after_the_designation() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (admin, _) = user(&server, "admin@example.test", false, true).await;
        let (guest, by_code) = user(&server, "guest@example.test", false, true).await;
        let x = organization(&server, &root, "xorg").await;
        administers(&server, &x, admin).await;
        insert_membership(&server.pool, x.ws, guest, "editor").await;
        for id in [admin, guest] {
            pretend_passkey(&server, id).await;
        }
        let entrance = entrance_session(&server, admin, x.id, "passkey").await;
        let ws = format!("/workspaces/{}", x.ws);
        let media = format!("{ws}/media");
        let own = async |s: &Login| {
            let all = parse(&read(&server, s, "/me/organizations").await);
            (
                all[0]["ssoSignInRequired"].clone(),
                all[0]["ssoExempt"].clone(),
            )
        };

        // 指定される前に発行したトークン（1つは、パスキーで確かめた後に発行したことにする）
        let old = issue_token(&server, &by_code, &[x.ws]).await;
        let old_with_passkey = issue_token(&server, &by_code, &[x.ws]).await;
        sqlx::query(
            "UPDATE yomi.personal_tokens SET passkey_confirmed = true WHERE token_hash = $1",
        )
        .bind(yomi_server::auth::token::digest(&old_with_passkey))
        .execute(&server.pool)
        .await
        .unwrap();
        assert_ok(&switch(&server, &entrance, x.id, true).await, "turn on");
        assert_ok(
            &exempt(&server, &entrance, x.id, guest, 30).await,
            "designate",
        );

        // 指定されただけでは届かない
        assert_error(
            &read(&server, &by_code, &ws).await,
            NOT_FOUND,
            "confirmed with a code",
        );
        assert_eq!(own(&by_code).await, (json!(true), json!(true)));
        // パスキーで確かめると届き、そこで発行したトークンも届く。前からあるトークンは届かないまま
        confirm_with_passkey(&server, &by_code).await;
        assert_ok(
            &read(&server, &by_code, &ws).await,
            "confirmed with a passkey",
        );
        assert_eq!(own(&by_code).await, (json!(false), json!(true)));
        let new = issue_token(&server, &by_code, &[x.ws]).await;
        assert_ok(&read_with_token(&server, &new, &media).await, "a new token");
        for (token, what) in [
            (&old, "an old token"),
            (
                &old_with_passkey,
                "an old token issued after a passkey check",
            ),
        ] {
            assert_error(
                &read_with_token(&server, token, &media).await,
                NOT_FOUND,
                what,
            );
        }
        // 使えるままのものは、影響の件数に数えない
        let path = format!("/organizations/{}/sso-required", x.id);
        let impact = parse(&read(&server, &entrance, &path).await)["impact"].clone();
        assert_eq!(
            impact,
            json!({"sessions": 1, "personalTokens": 2, "unlinkedMembers": 1, "apiKeys": 0})
        );

        // 延長しても、指定の後に発行したトークンは使える。期限が切れた後の指定では、その前のトークンは使えない
        assert_ok(&exempt(&server, &entrance, x.id, guest, 60).await, "extend");
        assert_ok(
            &read_with_token(&server, &new, &media).await,
            "after extending",
        );
        sqlx::query("UPDATE yomi.sso_exemptions SET expires_at = now() - interval '1 second'")
            .execute(&server.pool)
            .await
            .unwrap();
        assert_error(
            &read(&server, &by_code, &ws).await,
            NOT_FOUND,
            "after the expiry",
        );
        assert_error(
            &read_with_token(&server, &new, &media).await,
            NOT_FOUND,
            "a token after the expiry",
        );
        assert_eq!(own(&by_code).await, (json!(true), json!(false)));
        assert_ok(
            &exempt(&server, &entrance, x.id, guest, 30).await,
            "designate again",
        );
        assert_ok(&read(&server, &by_code, &ws).await, "designated again");
        assert_error(
            &read_with_token(&server, &new, &media).await,
            NOT_FOUND,
            "a token of the ended designation",
        );

        // 組織から外れると指定も消え、入り直しても例外に戻らない
        let member = format!("/organizations/{}/members/{guest}", x.id);
        assert_ok(
            &call(&server, &entrance, "DELETE", &member, None).await,
            "remove the member",
        );
        insert_membership(&server.pool, x.ws, guest, "editor").await;
        assert_error(
            &read(&server, &by_code, &ws).await,
            NOT_FOUND,
            "after rejoining",
        );
    })
    .await;
}

#[tokio::test]
async fn exemptions_are_set_from_the_entrance_and_always_expire() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root_id, root) = user(&server, "root@example.test", true, true).await;
        let (admin, password) = user(&server, "admin@example.test", false, true).await;
        let (guest, by_code) = user(&server, "guest@example.test", false, true).await;
        let (outsider, _) = user(&server, "outsider@example.test", false, false).await;
        let x = organization(&server, &root, "xorg").await;
        administers(&server, &x, admin).await;
        insert_membership(&server.pool, x.ws, guest, "editor").await;
        pretend_passkey(&server, admin).await;
        let entrance = entrance_session(&server, admin, x.id, "passkey").await;
        let just_signed_in = entrance_session(&server, admin, x.id, "oidc").await;
        let list = format!("/organizations/{}/sso-exemptions", x.id);
        let of_guest = format!("{list}/{guest}");
        let needs_sign_in = (403, Some("organization_sign_in_needed"));

        // 有効にする前から指定できる。パスワードの管理者と、パスキーで確かめていない管理者は指定できない
        assert_error(&exempt(&server, &password, x.id, guest, 30).await, needs_sign_in, "password session");
        assert_error(&exempt(&server, &just_signed_in, x.id, guest, 30).await, (403, Some("reauth_required")), "no passkey check");
        assert_error(&exempt(&server, &by_code, x.id, guest, 30).await, NOT_FOUND, "not an administrator");
        assert_error(&exempt(&server, &entrance, x.id, outsider, 30).await, NOT_FOUND, "not a member");
        for body in [json!({}), json!({"expiresAt": null}), json!({"expiresAt": "infinity"})] {
            let res = call(&server, &entrance, "PUT", &of_guest, Some(body)).await;
            assert_eq!(res.status, 400, "{}", res.body);
        }
        for days in [-1, 366] {
            assert_eq!(exempt(&server, &entrance, x.id, guest, days).await.status, 400, "{days} days");
        }
        assert_ok(&exempt(&server, &entrance, x.id, guest, 365).await, "designate");
        let seen = parse(&read(&server, &entrance, &list).await);
        assert_eq!((&seen["defaultDays"], &seen["maxDays"]), (&json!(90), &json!(365)));
        assert_eq!(seen["exemptions"].as_array().unwrap().len(), 1);
        assert_eq!(seen["exemptions"][0]["userId"], json!(guest));
        assert_eq!(seen["exemptions"][0]["hasPasskey"], json!(false));
        assert_eq!(seen["exemptions"][0]["designatedBy"], json!(admin));
        // 期限を変えた人が、最後に決めた人になる
        assert_ok(&exempt(&server, &root, x.id, guest, 200).await, "change the expiry");
        let seen = parse(&read(&server, &entrance, &list).await);
        assert_eq!(seen["exemptions"][0]["designatedBy"], json!(root_id));

        // 例外の管理者は、パスキーで確かめても、自分の期限を延ばせない
        assert_ok(&switch(&server, &entrance, x.id, true).await, "turn on");
        assert_error(
            &exempt(&server, &entrance, x.id, admin, 30).await,
            (403, Some("self_exemption_not_allowed")),
            "oneself",
        );
        assert_ok(&exempt(&server, &root, x.id, admin, 30).await, "exempt the administrator");
        confirm_with_passkey(&server, &password).await;
        assert_ok(&read(&server, &password, &list).await, "an exempt administrator reads the list");
        assert_error(&exempt(&server, &password, x.id, admin, 60).await, needs_sign_in, "an exempt administrator");

        // 取り消しは1回だけ。サーバー管理者も取り消せる
        assert_ok(&call(&server, &root, "DELETE", &of_guest, None).await, "remove");
        assert_error(&call(&server, &root, "DELETE", &of_guest, None).await, NOT_FOUND, "remove again");
        let records: Vec<(String, Vec<Uuid>)> = sqlx::query_as(
            "SELECT action, target_ids::uuid[] FROM yomi.audit_log
             WHERE organization_id = $1 AND action LIKE 'organization.sso_exemption%' ORDER BY created_at",
        )
        .bind(x.id)
        .fetch_all(&server.pool)
        .await
        .unwrap();
        let set = "organization.sso_exemption_set".to_owned();
        assert_eq!(
            records,
            [
                (set.clone(), vec![x.id, guest]),
                (set.clone(), vec![x.id, guest]),
                (set, vec![x.id, admin]),
                ("organization.sso_exemption_removed".to_owned(), vec![x.id, guest]),
            ]
        );
    })
    .await;
}
