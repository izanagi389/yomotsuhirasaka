//! 組織の入口でログインしたセッションの範囲（INV-ORG-12）の結合テスト（本物のPostgreSQL。13-security.md「組織のセッション」）。
//! 組織の入口でのログインの処理はまだないので、入口の組織を記録したセッションをDBに直接作る。
//! 本物の IdP でのログインからの約束は `tests/invariants/organizations.test.ts` で確かめる。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::organizations::*;
use common::server::*;
use common::smtp::*;
use common::{insert_membership, with_scratch};
use serde_json::{Value, json};
use uuid::Uuid;

const RESTRICTED: (u16, Option<&str>) = (403, Some("organization_session_restricted"));
const REAUTH: (u16, Option<&str>) = (403, Some("reauth_required"));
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
    send(
        server,
        method,
        &format!("/api/admin{path}"),
        s,
        body.as_deref(),
    )
    .await
}

async fn bearer(server: &Server, secret: &str, path: &str) -> Resp {
    request(
        server,
        "GET",
        &format!("/api/admin{path}"),
        &[("Authorization", &format!("Bearer {secret}"))],
        None,
    )
    .await
}

/// パスワードのない人にする（IdPでだけログインする人）。
async fn forget_password(server: &Server, user: Uuid) {
    sqlx::query("UPDATE yomi.users SET password_hash = NULL WHERE id = $1")
        .bind(user)
        .execute(&server.pool)
        .await
        .unwrap();
}

/// 外部のアカウントをひも付ける。`entrance` は組織の入口なら、その組織。
async fn link(server: &Server, user: Uuid, entrance: Option<Uuid>) {
    sqlx::query(
        "INSERT INTO yomi.external_identities (id, user_id, issuer, subject, entrance_organization_id)
         VALUES ($1, $2, 'https://idp.example.test', $3, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(user)
    .bind(user.to_string())
    .bind(entrance)
    .execute(&server.pool)
    .await
    .unwrap();
}

struct Org {
    id: Uuid,
    slug: &'static str,
    ws: Uuid,
}

async fn organization(server: &Server, root: &Login, slug: &'static str) -> Org {
    let id = create_org(server, root, slug, "{}").await;
    let res = create_ws_in(server, root, id, &format!("ws-{slug}")).await;
    assert_ok(&res, "create a workspace");
    Org {
        id,
        slug,
        ws: res.json_str("id").unwrap().parse().unwrap(),
    }
}

async fn make_organization_admin(server: &Server, org: &Org, user: Uuid) {
    sqlx::query("INSERT INTO yomi.organization_admins (organization_id, user_id) VALUES ($1, $2)")
        .bind(org.id)
        .bind(user)
        .execute(&server.pool)
        .await
        .unwrap();
}

/// X と Y の両方で、組織とワークスペースの管理者である人（権限が最も強い場合）。
async fn admin_of_both(server: &Server, x: &Org, y: &Org, user: Uuid) {
    for org in [x, y] {
        insert_membership(&server.pool, org.ws, user, "admin").await;
        make_organization_admin(server, org, user).await;
    }
}

#[tokio::test]
async fn the_session_reaches_only_its_organization() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root_id, root) = user(&server, "root@example.test", true, true).await;
        let (plain_id, plain) = user(&server, "plain@example.test", false, true).await;
        let x = organization(&server, &root, "xorg").await;
        let y = organization(&server, &root, "yorg").await;
        for (who, id, password) in [
            ("server admin", root_id, &root),
            ("admin", plain_id, &plain),
        ] {
            admin_of_both(&server, &x, &y, id).await;
            pretend_passkey(&server, id).await;
            let s = entrance_session(&server, id, x.id, "passkey").await;

            // X には届き、Y は存在しないものと同じ。パスワードのセッションなら Y にも届く
            for path in ["", "/members", "/media", "/audit-log"] {
                let of = |org: &Org| format!("/workspaces/{}{path}", org.ws);
                assert_ok(&call(&server, &s, "GET", &of(&x), None).await, who);
                assert_error(
                    &call(&server, &s, "GET", &of(&y), None).await,
                    NOT_FOUND,
                    who,
                );
                assert_ok(&call(&server, password, "GET", &of(&y), None).await, who);
            }
            for path in ["/workspaces", "/members", "/audit-log", "/oidc"] {
                let of = |org: &Org| format!("/organizations/{}{path}", org.id);
                assert_ok(&call(&server, &s, "GET", &of(&x), None).await, who);
                assert_error(
                    &call(&server, &s, "GET", &of(&y), None).await,
                    NOT_FOUND,
                    who,
                );
                assert_ok(&call(&server, password, "GET", &of(&y), None).await, who);
            }
            // ワークスペースの削除は、所属していれば 403 になるが、届かない組織のものは所属を知らせず 404
            let path = format!("/workspaces/{}", y.ws);
            let res = call(
                &server,
                &s,
                "DELETE",
                &path,
                Some(json!({"confirmName": "ws-yorg"})),
            )
            .await;
            assert_error(&res, NOT_FOUND, who);

            // 一覧にも Y は出ない
            for path in ["/workspaces", "/organizations", "/me/organizations", "/me"] {
                let res = call(&server, &s, "GET", path, None).await;
                assert_ok(&res, path);
                for hidden in [y.id.to_string(), y.ws.to_string(), y.slug.to_owned()] {
                    assert!(!res.body.contains(&hidden), "{who} {path}: {}", res.body);
                }
            }
            let organizations = call(&server, &s, "GET", "/organizations", None).await;
            assert!(organizations.body.contains(&x.id.to_string()));
            let own = parse(&call(&server, &s, "GET", "/me/organizations", None).await);
            assert_eq!(own.as_array().map(Vec::len), Some(1), "{who}: {own}");
            assert_eq!(own[0]["id"], json!(x.id), "{who}");

            // サーバー管理者の操作は、サーバー管理者かどうかによらず同じに断る
            let me = parse(&call(&server, &s, "GET", "/me", None).await);
            assert_eq!(me["isServerAdmin"], json!(false), "{who}");
            assert_eq!(me["idpReauthAllowed"], json!(false), "{who}");
            assert_error(
                &call(&server, &s, "GET", "/users", None).await,
                RESTRICTED,
                who,
            );
            let new = json!({"slug": "new", "name": "New"});
            assert_error(
                &call(&server, &s, "POST", "/organizations", Some(new)).await,
                RESTRICTED,
                who,
            );
            let path = format!("/users/{plain_id}/mfa-reset");
            assert_error(
                &call(&server, &s, "POST", &path, None).await,
                RESTRICTED,
                who,
            );
            // ひも付けの解除は、いつも断る
            let path = format!("/me/identities/{}", Uuid::new_v4());
            assert_error(
                &call(&server, &s, "DELETE", &path, None).await,
                RESTRICTED,
                who,
            );
            assert_error(
                &call(&server, &s, "POST", "/me/identities/oidc/start", None).await,
                RESTRICTED,
                who,
            );
        }
        assert_ok(
            &call(&server, &root, "GET", "/users", None).await,
            "password session",
        );
    })
    .await;
}

/// 表示名はほかの組織でも見えるので、組織の入口のセッションでは、最初に決めることだけができる。
/// 断るかどうかは、ほかの組織に所属しているかどうかで変えない。
#[tokio::test]
async fn the_display_name_can_be_chosen_but_not_changed() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = organization(&server, &root, "xorg").await;
        let y = organization(&server, &root, "yorg").await;
        for (email, orgs) in [
            ("only-x@example.test", vec![&x]),
            ("both@example.test", vec![&x, &y]),
        ] {
            let (id, password) = user(&server, email, false, false).await;
            for org in orgs {
                insert_membership(&server.pool, org.ws, id, "editor").await;
            }
            sqlx::query("UPDATE yomi.users SET display_name = NULL WHERE id = $1")
                .bind(id)
                .execute(&server.pool)
                .await
                .unwrap();
            let s = entrance_session(&server, id, x.id, "oidc").await;
            let me = async |s: &Login| parse(&call(&server, s, "GET", "/me", None).await);
            let patch =
                async |s: &Login, body: Value| call(&server, s, "PATCH", "/me", Some(body)).await;
            assert_eq!(me(&s).await["displayNameLocked"], json!(false), "{email}");

            assert_ok(&patch(&s, json!({"displayName": "First"})).await, email);
            assert_eq!(me(&s).await["displayNameLocked"], json!(true), "{email}");
            // 変えられず、一緒に送った言語も変わらない
            let res = patch(&s, json!({"displayName": "Second", "locale": "ja"})).await;
            assert_error(&res, RESTRICTED, email);
            let now = me(&s).await;
            assert_eq!(
                (&now["displayName"], &now["locale"]),
                (&json!("First"), &Value::Null),
                "{email}"
            );
            // 同じ名前を送り直すことと、言語だけの変更はできる
            assert_ok(
                &patch(&s, json!({"displayName": "First", "locale": "ja"})).await,
                email,
            );
            assert_eq!(me(&s).await["locale"], json!("ja"), "{email}");
            // この入口で発行した個人トークンでも変えられない
            let token = json!({"scopes": ["read", "write"], "workspaceIds": [x.ws]});
            let res = call(&server, &s, "POST", "/me/tokens", Some(token)).await;
            let secret = res.json_str("token").unwrap();
            let res = request(
                &server,
                "PATCH",
                "/api/admin/me",
                &[
                    ("Authorization", &format!("Bearer {secret}")),
                    ("Content-Type", "application/json"),
                ],
                Some("{\"displayName\":\"Second\"}"),
            )
            .await;
            assert_error(&res, RESTRICTED, email);

            // ほかの方法でログインすれば変えられる
            assert_eq!(me(&password).await["displayNameLocked"], json!(false));
            assert_ok(
                &patch(&password, json!({"displayName": "Second"})).await,
                email,
            );
            assert_eq!(me(&s).await["displayName"], json!("Second"), "{email}");
        }
    })
    .await;
}

#[tokio::test]
async fn personal_lists_show_only_what_the_entrance_made() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = organization(&server, &root, "xorg").await;
        let y = organization(&server, &root, "yorg").await;
        let (id, password) = user(&server, "both@example.test", false, true).await;
        admin_of_both(&server, &x, &y, id).await;
        pretend_passkey(&server, id).await;
        let in_x = entrance_session(&server, id, x.id, "passkey").await;
        let in_y = entrance_session(&server, id, y.id, "passkey").await;
        for (org, marker) in [(None, "198.51.100.1"), (Some(x.id), "198.51.100.2"), (Some(y.id), "198.51.100.3")] {
            sqlx::query(
                "INSERT INTO yomi.login_history (id, user_id, ip, browser, new_device, entrance_organization_id)
                 VALUES ($1, $2, $3::inet, 'Other', false, $4)",
            )
            .bind(Uuid::new_v4())
            .bind(id)
            .bind(marker)
            .bind(org)
            .execute(&server.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO yomi.external_identities (id, user_id, issuer, subject, entrance_organization_id)
                 VALUES ($1, $2, $3, 'sub', $4)",
            )
            .bind(Uuid::new_v4())
            .bind(id)
            .bind(format!("https://{marker}/"))
            .bind(org)
            .execute(&server.pool)
            .await
            .unwrap();
        }
        // ひも付けには、どの入口のものかが付く（インスタンスの入口なら null）
        let seen = parse(&call(&server, &password, "GET", "/me/identities", None).await);
        let owners: Vec<_> = seen.as_array().unwrap().iter().map(|i| i["organizationId"].clone()).collect();
        assert_eq!(owners.len(), 3, "{seen}");
        for expected in [Value::Null, json!(x.id), json!(y.id)] {
            assert!(owners.contains(&expected), "{seen}");
        }
        for path in ["/me/login-history", "/me/identities"] {
            let seen = call(&server, &in_x, "GET", path, None).await;
            assert_ok(&seen, path);
            assert_eq!(parse(&seen).as_array().unwrap().len(), 1, "{}", seen.body);
            assert!(seen.body.contains("198.51.100.2"), "{}", seen.body);
            let all = call(&server, &password, "GET", path, None).await;
            assert!(all.body.contains("198.51.100.1") && all.body.contains("198.51.100.3"), "{}", all.body);
        }

        // セッション: 同じ入口のものだけが見え、失効させられる
        let sessions = async |s: &Login| parse(&call(&server, s, "GET", "/me/sessions", None).await).as_array().unwrap().clone();
        assert_eq!(sessions(&in_x).await.len(), 1);
        assert_eq!(sessions(&password).await.len(), 3);
        let other = sessions(&in_y).await[0]["id"].as_str().unwrap().to_owned();
        let path = format!("/me/sessions/{other}");
        assert_error(&call(&server, &in_x, "DELETE", &path, None).await, NOT_FOUND, "another entrance");
        assert_ok(&call(&server, &in_y, "GET", "/me", None).await, "still signed in");
        assert_ok(&call(&server, &password, "DELETE", &path, None).await, "password session");
        assert_eq!(call(&server, &in_y, "GET", "/me", None).await.status, 401);

        // 個人トークン: X の入口では X のワークスペースだけを選べ、発行したトークンも X の中だけで使える
        let token = |ws: &[Uuid]| json!({"scopes": ["read"], "workspaceIds": ws});
        let res = call(&server, &in_x, "POST", "/me/tokens", Some(token(&[x.ws, y.ws]))).await;
        assert_error(&res, NOT_FOUND, "a workspace of another organization");
        let res = call(&server, &in_x, "POST", "/me/tokens", Some(token(&[x.ws]))).await;
        assert_ok(&res, "a token for X");
        let (x_token, x_token_id) = (res.json_str("token").unwrap(), res.json_str("id").unwrap());
        let reads = |org: &Org| format!("/workspaces/{}/media", org.ws);
        assert_ok(&bearer(&server, &x_token, &reads(&x)).await, "X with its token");
        assert_error(&bearer(&server, &x_token, &reads(&y)).await, NOT_FOUND, "Y with the token of X");
        // 選んだワークスペースの記録に Y が混ざっていても、入口の組織の外には届かない
        sqlx::query("UPDATE yomi.personal_tokens SET workspace_ids = $2 WHERE id = $1::uuid")
            .bind(&x_token_id)
            .bind(vec![x.ws, y.ws])
            .execute(&server.pool)
            .await
            .unwrap();
        assert_error(&bearer(&server, &x_token, &reads(&y)).await, NOT_FOUND, "Y with the token of X");
        let listed = bearer(&server, &x_token, "/workspaces").await;
        assert!(listed.body.contains(&x.ws.to_string()) && !listed.body.contains(&y.ws.to_string()), "{}", listed.body);

        // ほかの入口で発行したトークンは見えず、失効もできない
        let res = call(&server, &password, "POST", "/me/tokens", Some(token(&[x.ws, y.ws]))).await;
        assert_ok(&res, "a token from the password session");
        let wide_id = res.json_str("id").unwrap();
        let ids = async |s: &Login| {
            parse(&call(&server, s, "GET", "/me/tokens", None).await)
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&in_x).await, vec![x_token_id.clone()]);
        assert_eq!(ids(&password).await.len(), 2);
        let path = format!("/me/tokens/{wide_id}");
        assert_error(&call(&server, &in_x, "DELETE", &path, None).await, NOT_FOUND, "another entrance");

        // デプロイの範囲: 組織を省略すると入口の組織。ほかの組織は、管理者であっても選べない
        let deploy = |org: Option<Uuid>| {
            let mut v = json!({"scopes": ["deploy"]});
            if let Some(org) = org {
                v["organizationId"] = json!(org);
            }
            v
        };
        let res = call(&server, &in_x, "POST", "/me/tokens", Some(deploy(None))).await;
        assert_eq!(res.json_str("organizationId"), Some(x.id.to_string()), "{}", res.body);
        let res = call(&server, &in_x, "POST", "/me/tokens", Some(deploy(Some(y.id)))).await;
        assert_error(&res, (403, Some("deploy_scope_forbidden")), "deploy to another organization");

        // 組織から外されたら、セッションもトークンも直ちに使えなくなる。ほかの手段のセッションは続く
        sqlx::query("DELETE FROM yomi.organization_members WHERE organization_id = $1 AND user_id = $2")
            .bind(x.id)
            .bind(id)
            .execute(&server.pool)
            .await
            .unwrap();
        assert_eq!(call(&server, &in_x, "GET", "/me", None).await.status, 401);
        assert_eq!(bearer(&server, &x_token, "/workspaces").await.status, 401);
        assert_ok(&call(&server, &password, "GET", "/me", None).await, "password session");

        // 管理者が外した人は、もう一度所属しても、前のセッションとトークンは生き返らない
        let (again, _) = user(&server, "again@example.test", false, false).await;
        insert_membership(&server.pool, x.ws, again, "editor").await;
        let s = entrance_session(&server, again, x.id, "oidc").await;
        let res = call(&server, &s, "POST", "/me/tokens", Some(token(&[x.ws]))).await;
        let secret = res.json_str("token").unwrap();
        let path = format!("/organizations/{}/members/{again}", x.id);
        assert_ok(&call(&server, &root, "DELETE", &path, None).await, "remove from the organization");
        insert_membership(&server.pool, x.ws, again, "editor").await;
        assert_eq!(call(&server, &s, "GET", "/me", None).await.status, 401);
        assert_eq!(bearer(&server, &secret, "/workspaces").await.status, 401);
    })
    .await;
}

#[tokio::test]
async fn changing_mfa_needs_a_factor_held_by_the_cms() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = organization(&server, &root, "xorg").await;
        let begin = Some(json!({"name": "laptop"}));

        // ほかにログインする手段（パスワードか、インスタンスの入口でのひも付け）がある人は、最初のパスキーも登録できない
        let (bare, _) = user(&server, "bare@example.test", false, false).await;
        insert_membership(&server.pool, x.ws, bare, "editor").await;
        let s = entrance_session(&server, bare, x.id, "oidc").await;
        let passkeys = "/me/mfa/passkeys";
        let res = call(&server, &s, "POST", passkeys, begin.clone()).await;
        assert_error(&res, RESTRICTED, "the first passkey with a password");
        let (linked, _) = user(&server, "linked@example.test", false, false).await;
        insert_membership(&server.pool, x.ws, linked, "editor").await;
        forget_password(&server, linked).await;
        link(&server, linked, None).await;
        let linked = entrance_session(&server, linked, x.id, "oidc").await;
        let res = call(&server, &linked, "POST", passkeys, begin.clone()).await;
        assert_error(&res, RESTRICTED, "the first passkey with an instance link");

        // 組織の入口でしかログインできない人は、最初のパスキーだけを登録できる
        let (only, _) = user(&server, "only@example.test", false, false).await;
        insert_membership(&server.pool, x.ws, only, "editor").await;
        forget_password(&server, only).await;
        link(&server, only, Some(x.id)).await;
        let only_session = entrance_session(&server, only, x.id, "oidc").await;
        let res = call(&server, &only_session, "POST", "/me/mfa/totp", None).await;
        assert_error(&res, RESTRICTED, "TOTP first");
        let res = call(&server, &only_session, "POST", passkeys, begin.clone()).await;
        assert_ok(&res, "the first passkey");
        // 始めた後にほかの手段ができたら、確定も断る
        link(&server, only, None).await;
        let confirm = Some(json!({"credential": {
            "id": "AA", "rawId": "AA", "type": "public-key",
            "response": {"attestationObject": "AA", "clientDataJSON": "AA"},
        }}));
        let path = "/me/mfa/passkeys/confirm";
        let res = call(&server, &only_session, "POST", path, confirm).await;
        assert_error(&res, RESTRICTED, "confirm after another way appeared");

        // 今のパスワードを知っていても、パスワードは変えられない
        let change =
            json!({"currentPassword": PASSWORD, "newPassword": "another long passphrase 42"});
        let res = call(&server, &s, "POST", "/me/password", Some(change)).await;
        assert_error(&res, RESTRICTED, "change the password");

        // 設定した人は、IdPでのログインや再認証だけでは、何も変えられない
        let (id, password) = user(&server, "totp@example.test", false, false).await;
        insert_membership(&server.pool, x.ws, id, "editor").await;
        let (secret, _) = enroll(&server, &password).await;
        let s = entrance_session(&server, id, x.id, "oidc").await;
        for (method, path, body) in [
            ("POST", "/me/mfa/passkeys".to_owned(), begin.clone()),
            ("POST", "/me/mfa/passkeys/confirm".to_owned(), None),
            ("POST", "/me/mfa/totp".to_owned(), None),
            ("DELETE", "/me/mfa/totp".to_owned(), None),
            ("POST", "/me/mfa/recovery-codes".to_owned(), None),
            (
                "DELETE",
                format!("/me/mfa/passkeys/{}", Uuid::new_v4()),
                None,
            ),
        ] {
            let res = call(&server, &s, method, &path, body).await;
            // パスキーの確定は本文の検査が先
            if path.ends_with("/confirm") {
                assert_eq!(res.status, 400, "{}", res.body);
            } else {
                assert_error(&res, REAUTH, &path);
            }
        }

        // CMS側のTOTPで確かめれば変えられる
        forget_used_steps(&server.pool, "totp@example.test").await;
        let confirm = Some(json!({"totpCode": code(&secret, 0)}));
        assert_ok(
            &call(&server, &s, "POST", "/session/reauth", confirm).await,
            "reauth with TOTP",
        );
        assert_ok(
            &call(&server, &s, "POST", "/me/mfa/passkeys", begin).await,
            "another passkey",
        );
        assert_ok(
            &call(&server, &s, "POST", "/me/mfa/recovery-codes", None).await,
            "recovery codes",
        );
        assert_ok(
            &call(&server, &s, "DELETE", "/me/mfa/totp", None).await,
            "remove TOTP",
        );
    })
    .await;
}

#[tokio::test]
async fn invitations_of_other_organizations_are_refused() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = organization(&server, &root, "xorg").await;
        let y = organization(&server, &root, "yorg").await;
        let email = "member@example.test";
        let (id, password) = user(&server, email, false, false).await;
        insert_membership(&server.pool, x.ws, id, "editor").await;
        let s = entrance_session(&server, id, x.id, "oidc").await;
        let invite = async |path: String, body: Value| {
            let res = call(&server, &root, "POST", &path, Some(body)).await;
            assert_ok(&res, "invite");
            let url = res.json_str("inviteUrl").unwrap();
            json!({"token": invitation_token(&url)})
        };
        let to_y = invite(
            format!("/organizations/{}/invitations", y.id),
            json!({"email": email}),
        )
        .await;
        let accept = "/me/invitations/accept";
        assert_error(
            &call(&server, &s, "POST", accept, Some(to_y.clone())).await,
            RESTRICTED,
            "invited to Y",
        );
        // 断った招待は使われていない。ほかの手段でログインすれば承諾できる
        assert_ok(
            &call(&server, &password, "POST", accept, Some(to_y)).await,
            "password session",
        );

        // 入口の組織の招待は承諾できる
        let res = create_ws_in(&server, &root, x.id, "second").await;
        let second = res.json_str("id").unwrap();
        let body = json!({"email": email, "role": "viewer"});
        let to_x = invite(format!("/workspaces/{second}/invitations"), body).await;
        assert_ok(
            &call(&server, &s, "POST", accept, Some(to_x)).await,
            "invited to X",
        );
        assert_ok(
            &call(&server, &s, "GET", &format!("/workspaces/{second}"), None).await,
            "the new workspace",
        );
    })
    .await;
}

#[tokio::test]
async fn resets_do_not_reach_people_of_other_organizations() {
    with_scratch(|app, migration| async move {
        let (port, _smtp) = fake_smtp().await;
        let mut cfg = config(&app, &migration);
        cfg.smtp = Some(smtp_config(port));
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = organization(&server, &root, "xorg").await;
        let y = organization(&server, &root, "yorg").await;
        let (admin, password) = user(&server, "admin@example.test", false, true).await;
        admin_of_both(&server, &x, &y, admin).await;
        pretend_passkey(&server, admin).await;
        let s = entrance_session(&server, admin, x.id, "passkey").await;
        let (only_x, _) = user(&server, "only-x@example.test", false, false).await;
        let (both, _) = user(&server, "both@example.test", false, false).await;
        insert_membership(&server.pool, x.ws, only_x, "editor").await;
        insert_membership(&server.pool, x.ws, both, "editor").await;
        insert_membership(&server.pool, y.ws, both, "editor").await;
        // Y に所属するだけ（ワークスペースなし）の人も、範囲の外
        let (y_member, _) = user(&server, "y-member@example.test", false, false).await;
        insert_membership(&server.pool, x.ws, y_member, "editor").await;
        sqlx::query(
            "INSERT INTO yomi.organization_members (organization_id, user_id) VALUES ($1, $2)",
        )
        .bind(y.id)
        .bind(y_member)
        .execute(&server.pool)
        .await
        .unwrap();
        let issued = async |user: Uuid| -> i64 {
            sqlx::query_scalar("SELECT count(*) FROM yomi.reset_tokens WHERE user_id = $1")
                .bind(user)
                .fetch_one(&server.pool)
                .await
                .unwrap()
        };
        let paths = |user: Uuid| {
            [
                format!("/workspaces/{}/members/{user}/password-reset", x.ws),
                format!("/organizations/{}/members/{user}/mfa-reset", x.id),
            ]
        };
        // 応答は、発行したときと同じ形（範囲の外の所属を知らせない）。実際には発行しない
        for user in [both, y_member] {
            for path in paths(user) {
                assert_ok(&call(&server, &s, "POST", &path, None).await, &path);
            }
            assert_eq!(issued(user).await, 0);
        }
        for path in paths(only_x) {
            assert_ok(&call(&server, &s, "POST", &path, None).await, &path);
        }
        assert!(issued(only_x).await > 0);
        // 同じ人のパスワードのセッションなら、両方の組織の管理者として発行できる
        for path in paths(both) {
            assert_ok(&call(&server, &password, "POST", &path, None).await, &path);
        }
        assert!(issued(both).await > 0);
        // Y がSSO必須になると、パスワードのセッションでは Y の管理者として数えない（INV-ORG-14）
        sqlx::query(
            "INSERT INTO yomi.organization_oidc (organization_id, issuer, client_id, client_secret, sso_required_since)
             VALUES ($1, 'https://idp.example.test', 'cms', 'sealed', now())",
        )
        .bind(y.id)
        .execute(&server.pool)
        .await
        .unwrap();
        for user in [both, y_member] {
            let before = issued(user).await;
            for path in paths(user) {
                assert_ok(&call(&server, &password, "POST", &path, None).await, &path);
            }
            assert_eq!(issued(user).await, before);
        }
    })
    .await;
}

#[tokio::test]
async fn failed_reauth_is_counted_per_entrance() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = organization(&server, &root, "xorg").await;
        let y = organization(&server, &root, "yorg").await;
        let email = "victim@example.test";
        let (id, password) = user(&server, email, false, false).await;
        insert_membership(&server.pool, x.ws, id, "editor").await;
        insert_membership(&server.pool, y.ws, id, "editor").await;
        let (secret, _) = enroll(&server, &password).await;
        let reauth = async |s: &Login, code: String| {
            forget_used_steps(&server.pool, email).await;
            let body = Some(json!({ "totpCode": code }));
            call(&server, s, "POST", "/session/reauth", body)
                .await
                .status
        };
        // 遠い過去のコード（形は正しいが通らない）
        let wrong = || code(&secret, -100_000);

        // X の入口で失敗を続けると、正しいコードも通らなくなる。新しいセッションにしても同じ（総当たりを止める）
        let s = entrance_session(&server, id, x.id, "oidc").await;
        for _ in 0..5 {
            assert_eq!(reauth(&s, wrong()).await, 403);
        }
        assert_eq!(reauth(&s, code(&secret, 0)).await, 403);
        let s2 = entrance_session(&server, id, x.id, "oidc").await;
        assert_eq!(reauth(&s2, code(&secret, 0)).await, 403);

        // 本人のログインと再認証、ほかの組織の入口は止まらない
        let own = login_with_totp(&server, email, &secret).await;
        assert_eq!(reauth(&own, code(&secret, 0)).await, 204);
        let in_y = entrance_session(&server, id, y.id, "oidc").await;
        assert_eq!(reauth(&in_y, code(&secret, 0)).await, 204);
        // 本人の成功で、X の入口の待ち時間は消えない
        assert_eq!(reauth(&s2, code(&secret, 0)).await, 403);

        // 待ち時間を過ぎれば通り、失敗の記録が消える
        sqlx::query("UPDATE yomi.entrance_second_factor_failures SET blocked_until = now()")
            .execute(&server.pool)
            .await
            .unwrap();
        assert_eq!(reauth(&s2, code(&secret, 0)).await, 204);
        assert_eq!(reauth(&s2, wrong()).await, 403);
        assert_eq!(reauth(&s2, code(&secret, 0)).await, 204);

        // 逆に、アカウントの失敗は、入口での成功では消えない（今までどおり、ログインも止まる）
        for _ in 0..5 {
            assert_eq!(reauth(&own, wrong()).await, 403);
        }
        assert_eq!(reauth(&s2, code(&secret, 0)).await, 204);
        assert_eq!(reauth(&own, code(&secret, 0)).await, 403);
        let res = login_raw(&server, email, PASSWORD, "198.18.50.1").await;
        assert_eq!(res.status, 401, "{}", res.body);
    })
    .await;
}

#[tokio::test]
async fn admin_requests_are_counted_per_entrance() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.limits.admin_requests_per_user_per_minute = 30;
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = organization(&server, &root, "xorg").await;
        let y = organization(&server, &root, "yorg").await;
        let (id, own) = user(&server, "victim@example.test", false, false).await;
        insert_membership(&server.pool, x.ws, id, "editor").await;
        insert_membership(&server.pool, y.ws, id, "editor").await;
        let status = async |s: &Login| call(&server, s, "GET", "/me", None).await.status;

        // X の入口で上限まで送ると、その入口では、新しいセッションにしても断られる
        let in_x = entrance_session(&server, id, x.id, "oidc").await;
        for _ in 0..30 {
            assert_eq!(status(&in_x).await, 200);
        }
        assert_eq!(status(&in_x).await, 429);
        let again = entrance_session(&server, id, x.id, "oidc").await;
        assert_eq!(status(&again).await, 429);

        // 本人のパスワードのセッションと、ほかの組織の入口は止まらない
        assert_eq!(status(&own).await, 200);
        let in_y = entrance_session(&server, id, y.id, "oidc").await;
        assert_eq!(status(&in_y).await, 200);
    })
    .await;
}
