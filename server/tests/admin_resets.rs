//! パスワードと多要素認証のリセットの結合テスト（本物のPostgreSQLとHTTPを使う）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::server::*;
use common::smtp::*;
use common::with_scratch;
use sqlx::PgPool;
use uuid::Uuid;
use yomi_server::worker;

const NEW_PASSWORD: &str = "a fresh long passphrase";

async fn user(server: &Server, email: &str, server_admin: bool, mfa: bool) -> (Uuid, Login) {
    create_user(&server.pool, email, server_admin).await;
    let s = login(server, email, PASSWORD).await;
    if mfa {
        enroll(server, &s).await;
    }
    let id = sqlx::query_scalar("SELECT id FROM yomi.users WHERE email = $1")
        .bind(email)
        .fetch_one(&server.pool)
        .await
        .unwrap();
    (id, s)
}

async fn add_member(pool: &PgPool, ws: Uuid, user: Uuid, role: &str) {
    common::insert_membership(pool, ws, user, role).await;
}

async fn create_ws(server: &Server, s: &Login, name: &str) -> Uuid {
    let res = send(
        server,
        "POST",
        "/api/admin/workspaces",
        s,
        Some(&format!("{{\"name\":\"{name}\"}}")),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.body);
    res.json_str("id").unwrap().parse().unwrap()
}

async fn post_anon(server: &Server, path: &str, body: &str) -> Resp {
    request(
        server,
        "POST",
        path,
        &[("X-Forwarded-For", "198.18.40.1")],
        Some(body),
    )
    .await
}

async fn request_reset(server: &Server, email: &str) -> Resp {
    post_anon(
        server,
        "/api/admin/password-resets",
        &format!("{{\"email\":\"{email}\"}}"),
    )
    .await
}

async fn complete_password(server: &Server, token: &str, password: &str) -> Resp {
    post_anon(
        server,
        "/api/admin/password-resets/complete",
        &format!("{{\"token\":\"{token}\",\"newPassword\":\"{password}\"}}"),
    )
    .await
}

async fn complete_mfa(server: &Server, token: &str) -> Resp {
    post_anon(
        server,
        "/api/admin/mfa-resets/complete",
        &format!("{{\"token\":\"{token}\"}}"),
    )
    .await
}

fn token_from(text: &str) -> String {
    let start = text.find("#token=").expect("link with token") + "#token=".len();
    text[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

async fn job_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM yomi.jobs")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn audit_count(pool: &PgPool, ws: Option<Uuid>, action: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM yomi.audit_log WHERE workspace_id IS NOT DISTINCT FROM $1 AND action = $2",
    )
    .bind(ws)
    .bind(action)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn self_service_reset_by_email() {
    with_scratch(|app, migration| async move {
        let (port, smtp) = fake_smtp().await;
        let mut cfg = config(&app, &migration);
        cfg.smtp = Some(smtp_config(port));
        let server = start(cfg).await;
        let (_, old_session) = user(&server, "forgot@example.test", false, false).await;
        user(&server, "root@example.test", true, false).await;
        while worker::run_once(&server.state).await.unwrap() {}
        let before = job_count(&server.pool).await;

        // 応答は登録の有無で変わらない（INV-AUTH-16）
        let registered = request_reset(&server, "Forgot@Example.test").await;
        let unregistered = request_reset(&server, "nobody@example.test").await;
        assert_eq!(registered.status, 202);
        assert_eq!((registered.status, &registered.body), (unregistered.status, &unregistered.body));
        // 登録済みのアドレスにだけメールが積まれる。直後の再要求では積まない（連打の防止）
        assert_eq!(job_count(&server.pool).await, before + 1);
        let again = request_reset(&server, "forgot@example.test").await;
        assert_eq!((again.status, &again.body), (registered.status, &registered.body));
        assert_eq!(job_count(&server.pool).await, before + 1);
        // サーバー管理者には送らない（INV-AUTH-10）
        assert_eq!(request_reset(&server, "root@example.test").await.status, 202);
        assert_eq!(job_count(&server.pool).await, before + 1);

        assert!(worker::run_once(&server.state).await.unwrap());
        let mail = smtp.lock().unwrap().received.last().unwrap().clone();
        assert!(mail.contains("To: forgot@example.test"), "{mail}");
        let body = decoded_body(&mail);
        assert!(body.contains("https://yomi.example.test/admin/reset-password#token="), "{body}");
        let token = token_from(&body);

        // 弱いパスワードではトークンを使わずに断る
        assert_eq!(complete_password(&server, &token, "qwertyuiop12").await.status, 422);
        // 完了すると、セッションはすべて失効し、新しいパスワードで入れる
        assert_eq!(complete_password(&server, &token, NEW_PASSWORD).await.status, 204);
        assert_eq!(get(&server, "/api/admin/me", &old_session).await.status, 401);
        assert_eq!(login_raw(&server, "forgot@example.test", PASSWORD, "198.18.40.2").await.status, 401);
        login(&server, "forgot@example.test", NEW_PASSWORD).await;
        // 二度目は使えない（INV-AUTH-15）
        let reused = complete_password(&server, &token, "yet another passphrase").await;
        assert_eq!((reused.status, reused.json_str("error").as_deref()), (400, Some("invalid_token")));
        assert_eq!(audit_count(&server.pool, None, "password_reset.completed").await, 1);
        // パスワードの変更の通知と、新しい端末からのログインの通知（テストのクライアントは端末のCookieを持たない）が積まれる
        assert!(worker::run_once(&server.state).await.unwrap());
        assert!(worker::run_once(&server.state).await.unwrap());
        assert!(!worker::run_once(&server.state).await.unwrap());

        // 期限切れのトークンは使えない
        sqlx::query("UPDATE yomi.reset_tokens SET created_at = now() - interval '2 minutes'")
            .execute(&server.pool)
            .await
            .unwrap();
        request_reset(&server, "forgot@example.test").await;
        assert!(worker::run_once(&server.state).await.unwrap());
        let mail = smtp.lock().unwrap().received.last().unwrap().clone();
        let expired = token_from(&decoded_body(&mail));
        sqlx::query("UPDATE yomi.reset_tokens SET expires_at = now() - interval '1 second' WHERE used_at IS NULL")
            .execute(&server.pool)
            .await
            .unwrap();
        assert_eq!(complete_password(&server, &expired, "yet another passphrase").await.status, 400);
    })
    .await;
}

#[tokio::test]
async fn self_service_reset_needs_smtp() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        user(&server, "nosmtp@example.test", false, false).await;
        let res = request_reset(&server, "nosmtp@example.test").await;
        assert_eq!(res.status, 202);
        assert_eq!(job_count(&server.pool).await, 0);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.reset_tokens")
            .fetch_one(&server.pool)
            .await
            .unwrap();
        assert_eq!(
            count, 0,
            "no token should be issued without a way to deliver it"
        );
    })
    .await;
}

#[tokio::test]
async fn admins_issue_resets_within_their_scope() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let a = create_ws(&server, &root, "A").await;
        let b = create_ws(&server, &root, "B").await;
        let (admin_id, admin) = user(&server, "admin-a@example.test", false, true).await;
        let (only_a, only_a_session) = user(&server, "only-a@example.test", false, true).await;
        let (also_b, _) = user(&server, "also-b@example.test", false, false).await;
        let (other_root, _) = user(&server, "root2@example.test", true, true).await;
        let (outsider, _) = user(&server, "outsider@example.test", false, false).await;
        add_member(&server.pool, a, admin_id, "admin").await;
        add_member(&server.pool, a, only_a, "editor").await;
        add_member(&server.pool, a, also_b, "editor").await;
        add_member(&server.pool, b, also_b, "viewer").await;
        add_member(&server.pool, a, other_root, "editor").await;
        let in_a =
            |user: Uuid, kind: &str| format!("/api/admin/workspaces/{a}/members/{user}/{kind}");

        // 他のワークスペースにも所属する人には発行できない（INV-AUTH-14）。SMTPがなければ、範囲の内外を問わず同じ拒否
        let res = send(
            &server,
            "POST",
            &in_a(also_b, "password-reset"),
            &admin,
            None,
        )
        .await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (403, Some("smtp_required"))
        );
        assert_eq!(
            send(&server, "POST", &in_a(also_b, "mfa-reset"), &admin, None)
                .await
                .status,
            403
        );
        // サーバー管理者には、どの経路でも発行できない（INV-AUTH-10）
        assert_eq!(
            send(
                &server,
                "POST",
                &in_a(other_root, "password-reset"),
                &admin,
                None
            )
            .await
            .status,
            403
        );
        let res = send(
            &server,
            "POST",
            &format!("/api/admin/users/{other_root}/mfa-reset"),
            &root,
            None,
        )
        .await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (403, Some("server_admin_target"))
        );
        // 所属していない人は、存在しないものと同じ
        let res = send(
            &server,
            "POST",
            &in_a(outsider, "password-reset"),
            &admin,
            None,
        )
        .await;
        let nobody = send(
            &server,
            "POST",
            &in_a(Uuid::new_v4(), "password-reset"),
            &admin,
            None,
        )
        .await;
        assert_eq!((res.status, &res.body), (404, &nobody.body));
        // ワークスペースの管理者はインスタンスの経路を使えない
        assert_eq!(
            send(
                &server,
                "POST",
                &format!("/api/admin/users/{only_a}/password-reset"),
                &admin,
                None
            )
            .await
            .status,
            403
        );

        // Aにしか所属していない人でも、SMTPがなければワークスペースの管理者は発行できない
        // （リンクが発行した人に渡り、なりすませるため）
        let res = send(
            &server,
            "POST",
            &in_a(only_a, "password-reset"),
            &admin,
            None,
        )
        .await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (403, Some("smtp_required"))
        );
        assert_eq!(
            audit_count(&server.pool, Some(a), "password_reset.issued").await,
            0
        );
        // サーバー管理者は、SMTPがなくても発行でき、リンクを受け取る
        let res = send(
            &server,
            "POST",
            &in_a(only_a, "password-reset"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);
        assert_eq!(res.json_str("delivery").as_deref(), Some("link"));
        let password_token = token_from(&res.json_str("resetUrl").unwrap());
        assert_eq!(
            audit_count(&server.pool, Some(a), "password_reset.issued").await,
            1
        );
        // 再認証の有効時間を過ぎていれば発行できない
        expire_reauth(&server.pool, "admin-a@example.test").await;
        let res = send(&server, "POST", &in_a(only_a, "mfa-reset"), &admin, None).await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (403, Some("reauth_required"))
        );
        // サーバー管理者は、所属していないワークスペースの経路でも、インスタンスの経路でも発行できる
        let res = send(&server, "POST", &in_a(only_a, "mfa-reset"), &root, None).await;
        assert_eq!(res.status, 201, "{}", res.body);
        assert_eq!(
            audit_count(&server.pool, Some(a), "mfa_reset.issued").await,
            1
        );
        let mfa_token = token_from(&res.json_str("resetUrl").unwrap());
        let res = send(
            &server,
            "POST",
            &format!("/api/admin/users/{also_b}/password-reset"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 201);

        // 種類の違うトークンは使えない
        assert_eq!(complete_mfa(&server, &password_token).await.status, 400);
        assert_eq!(
            complete_password(&server, &mfa_token, NEW_PASSWORD)
                .await
                .status,
            400
        );

        // 多要素認証のリセット: 解除され、セッションは失効し、パスワードだけでログインできる
        assert_eq!(complete_mfa(&server, &mfa_token).await.status, 204);
        assert_eq!(
            get(&server, "/api/admin/me", &only_a_session).await.status,
            401
        );
        let res = login_raw(&server, "only-a@example.test", PASSWORD, "198.18.40.3").await;
        assert!(res.body.contains("csrfToken"), "{}", res.body);
        assert_eq!(complete_mfa(&server, &mfa_token).await.status, 400);

        // 発行の後にサーバー管理者になった人のトークンは使えない
        sqlx::query("UPDATE yomi.users SET is_server_admin = true WHERE id = $1")
            .bind(only_a)
            .execute(&server.pool)
            .await
            .unwrap();
        assert_eq!(
            complete_password(&server, &password_token, NEW_PASSWORD)
                .await
                .status,
            400
        );
    })
    .await;
}

#[tokio::test]
async fn server_admins_recover_with_the_cli() {
    use std::io::Write as _;
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let dir = std::env::temp_dir().join(format!("yomi-cli-reset-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("encryption.key");
        std::fs::write(&key, yomi_server::keys::generate_key_file()).unwrap();
        let mut cfg = config(&app, &migration);
        cfg.trusted_proxies = Vec::new();
        cfg.encryption_key_file = Some(key);
        let path = dir.join("config.toml");
        std::fs::write(&path, toml::to_string(&cfg).unwrap()).unwrap();
        let run = |args: &[&str], stdin: &str| {
            let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_yomi-server"))
                .args(args)
                .arg("--config")
                .arg(&path)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(stdin.as_bytes())
                .unwrap();
            child.wait_with_output().unwrap()
        };

        let out = run(&["reset-mfa", "--email", "root@example.test"], "");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(get(&server, "/api/admin/me", &root).await.status, 401);
        let weak = run(
            &[
                "reset-password",
                "--email",
                "root@example.test",
                "--password-stdin",
            ],
            "aaaaaaaaaaaaaa\n",
        );
        assert!(!weak.status.success());
        let out = run(
            &[
                "reset-password",
                "--email",
                "root@example.test",
                "--password-stdin",
            ],
            &format!("{NEW_PASSWORD}\n"),
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!String::from_utf8_lossy(&out.stdout).contains(NEW_PASSWORD));
        let res = login_raw(&server, "root@example.test", NEW_PASSWORD, "198.18.40.4").await;
        assert!(
            res.body.contains("csrfToken"),
            "password only after the MFA reset: {}",
            res.body
        );
        assert!(
            !run(&["reset-mfa", "--email", "nobody@example.test"], "")
                .status
                .success()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    })
    .await;
}

/// 本人の要求を重ねても、先に届いたリンクは無効にならない。どれかを使えば残りは使えない（R28）。
#[tokio::test]
async fn later_requests_do_not_cancel_a_link_already_sent() {
    with_scratch(|app, migration| async move {
        let (port, smtp) = fake_smtp().await;
        let mut cfg = config(&app, &migration);
        cfg.smtp = Some(smtp_config(port));
        let server = start(cfg).await;
        user(&server, "forgot@example.test", false, false).await;
        while worker::run_once(&server.state).await.unwrap() {}
        let mut tokens = Vec::new();
        for _ in 0..2 {
            assert_eq!(
                request_reset(&server, "forgot@example.test").await.status,
                202
            );
            while worker::run_once(&server.state).await.unwrap() {}
            let mail = smtp.lock().unwrap().received.last().unwrap().clone();
            tokens.push(token_from(&decoded_body(&mail)));
            // 1分に1通の制限を越えて、次の要求を通す
            sqlx::query(
                "UPDATE yomi.reset_tokens SET created_at = created_at - interval '2 minutes'",
            )
            .execute(&server.pool)
            .await
            .unwrap();
        }
        assert_ne!(tokens[0], tokens[1]);
        let res = complete_password(&server, &tokens[0], "a-brand-new-long-passphrase-1").await;
        assert!(res.status < 300, "{}", res.body);
        let res = complete_password(&server, &tokens[1], "a-brand-new-long-passphrase-2").await;
        assert!(res.status >= 400, "{}", res.body);
    })
    .await;
}

/// SSOだけでログインする人には、パスワードのリセットを本人にもワークスペースの管理者にも発行させない。
/// IdPから外された後に、メールを読めるだけでパスワードのログインを得させないため。
#[tokio::test]
async fn sso_only_people_recover_through_the_identity_provider() {
    with_scratch(|app, migration| async move {
        let (port, _smtp) = fake_smtp().await;
        let mut cfg = config(&app, &migration);
        cfg.smtp = Some(smtp_config(port));
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let a = create_ws(&server, &root, "A").await;
        let (admin_id, admin) = user(&server, "admin-a@example.test", false, true).await;
        let (sso_only, _) = user(&server, "sso-only@example.test", false, false).await;
        let (both, _) = user(&server, "both@example.test", false, false).await;
        add_member(&server.pool, a, admin_id, "admin").await;
        add_member(&server.pool, a, sso_only, "editor").await;
        add_member(&server.pool, a, both, "editor").await;
        for (id, sub) in [(sso_only, "sso-only"), (both, "both")] {
            sqlx::query(
                "INSERT INTO yomi.external_identities (id, user_id, issuer, subject)
                 VALUES (gen_random_uuid(), $1, 'https://idp.example.test', $2)",
            )
            .bind(id)
            .bind(sub)
            .execute(&server.pool)
            .await
            .unwrap();
        }
        sqlx::query("UPDATE yomi.users SET password_hash = NULL WHERE id = $1")
            .bind(sso_only)
            .execute(&server.pool)
            .await
            .unwrap();
        let in_a =
            |user: Uuid, kind: &str| format!("/api/admin/workspaces/{a}/members/{user}/{kind}");
        let tokens = |user: Uuid| {
            let pool = server.pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM yomi.reset_tokens WHERE user_id = $1",
                )
                .bind(user)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };

        // 本人の申し込み: 応答は同じで、トークンは発行しない
        let res = request_reset(&server, "sso-only@example.test").await;
        let unregistered = request_reset(&server, "nobody@example.test").await;
        assert_eq!(
            (res.status, &res.body),
            (unregistered.status, &unregistered.body)
        );
        assert_eq!(tokens(sso_only).await, 0);
        // 対照: パスワードも持つ人には発行する
        assert_eq!(
            request_reset(&server, "both@example.test").await.status,
            202
        );
        assert_eq!(tokens(both).await, 1);

        // ワークスペースの管理者: パスワードのリセットは断る。多要素認証のリセットは今までどおり
        let res = send(
            &server,
            "POST",
            &in_a(sso_only, "password-reset"),
            &admin,
            None,
        )
        .await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (403, Some("sso_only_user"))
        );
        assert_eq!(tokens(sso_only).await, 0);
        let res = send(&server, "POST", &in_a(sso_only, "mfa-reset"), &admin, None).await;
        assert_eq!(res.status, 201, "{}", res.body);
        // ほかのワークスペースにも所属していても、同じ応答にする（所属を推測させない）
        let b = create_ws(&server, &root, "B").await;
        add_member(&server.pool, b, sso_only, "viewer").await;
        let path = in_a(sso_only, "password-reset");
        let res = send(&server, "POST", &path, &admin, None).await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (403, Some("sso_only_user"))
        );

        // サーバー管理者は発行できる
        let res = send(
            &server,
            "POST",
            &in_a(sso_only, "password-reset"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);
        let res = send(
            &server,
            "POST",
            &format!("/api/admin/users/{sso_only}/password-reset"),
            &root,
            None,
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);
    })
    .await;
}

/// 多要素認証のリセットの後も、パスワードのない人は最初にひも付けたSSOのアカウントでログインでき、
/// メールだけでパスワードを作ることはできない。後から足されたひも付けは残さない。
#[tokio::test]
async fn mfa_reset_keeps_the_oldest_link_of_people_without_a_password() {
    with_scratch(|app, migration| async move {
        let (port, smtp) = fake_smtp().await;
        let mut cfg = config(&app, &migration);
        cfg.smtp = Some(smtp_config(port));
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (sso_only, _) = user(&server, "sso-only@example.test", false, false).await;
        let (both, _) = user(&server, "both@example.test", false, false).await;
        for id in [sso_only, both] {
            for (issuer, age) in [("added-later", 1), ("first", 10)] {
                sqlx::query(
                    "INSERT INTO yomi.external_identities (id, user_id, issuer, subject, linked_at)
                     VALUES (gen_random_uuid(), $1, $2, $1::text, now() - make_interval(days => $3))",
                )
                .bind(id)
                .bind(issuer)
                .bind(age)
                .execute(&server.pool)
                .await
                .unwrap();
            }
        }
        sqlx::query("UPDATE yomi.users SET password_hash = NULL WHERE id = $1")
            .bind(sso_only)
            .execute(&server.pool)
            .await
            .unwrap();

        for (id, kept) in [(sso_only, vec!["first"]), (both, vec![])] {
            let path = format!("/api/admin/users/{id}/mfa-reset");
            let res = send(&server, "POST", &path, &root, None).await;
            assert_eq!(res.status, 201, "{}", res.body);
            while worker::run_once(&server.state).await.unwrap() {}
            let mail = smtp.lock().unwrap().received.last().unwrap().clone();
            let token = token_from(&decoded_body(&mail));
            assert_eq!(complete_mfa(&server, &token).await.status, 204);
            let links: Vec<String> =
                sqlx::query_scalar("SELECT issuer FROM yomi.external_identities WHERE user_id = $1")
                    .bind(id)
                    .fetch_all(&server.pool)
                    .await
                    .unwrap();
            assert_eq!(links, kept);
        }

        // ひも付けが1つも残っていなくても、パスワードのない人には本人の申し込みで発行しない
        sqlx::query("DELETE FROM yomi.external_identities")
            .execute(&server.pool)
            .await
            .unwrap();
        for (email, id, issued) in [
            ("sso-only@example.test", sso_only, 0),
            ("both@example.test", both, 1),
        ] {
            assert_eq!(request_reset(&server, email).await.status, 202);
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM yomi.reset_tokens WHERE user_id = $1 AND used_at IS NULL",
            )
            .bind(id)
            .fetch_one(&server.pool)
            .await
            .unwrap();
            assert_eq!(count, issued, "{email}");
        }
    })
    .await;
}

/// 利用者を対象にした、ワークスペースと組織の監査ログの記録（古い順）。対象の利用者のIDは「対象」に置き換える。
async fn records_outside_the_instance_log(pool: &PgPool, user: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT replace((to_jsonb(a) - 'id' - 'created_at')::text, $1, 'target')
         FROM yomi.audit_log a
         WHERE organization_id IS NOT NULL AND action LIKE '%reset%' AND $1 = ANY (target_ids)
         ORDER BY created_at, id",
    )
    .bind(user.to_string())
    .fetch_all(pool)
    .await
    .unwrap()
}

/// 範囲の外の人（ほかのワークスペースにも所属する人、サーバー管理者）へのワークスペースの管理者のリセットは、
/// 発行せずに本人に知らせ、管理者には発行したときと同じ形で応答する（他のワークスペースへの所属を推測させない。R27）。
#[tokio::test]
async fn outside_scope_resets_get_the_same_reply() {
    with_scratch(|app, migration| async move {
        let (port, smtp) = fake_smtp().await;
        let mut cfg = config(&app, &migration);
        cfg.smtp = Some(smtp_config(port));
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let a = create_ws(&server, &root, "A").await;
        let b = create_ws(&server, &root, "B").await;
        let (admin_id, admin) = user(&server, "admin-a@example.test", false, true).await;
        let (only_a, _) = user(&server, "only-a@example.test", false, false).await;
        let (also_b, _) = user(&server, "also-b@example.test", false, false).await;
        let (other_root, _) = user(&server, "root2@example.test", true, true).await;
        // このワークスペースにだけ所属する、組織の管理者
        let (org_admin, _) = user(&server, "org-admin@example.test", false, true).await;
        add_member(&server.pool, a, admin_id, "admin").await;
        add_member(&server.pool, a, only_a, "editor").await;
        add_member(&server.pool, a, also_b, "editor").await;
        add_member(&server.pool, b, also_b, "viewer").await;
        add_member(&server.pool, a, other_root, "editor").await;
        add_member(&server.pool, a, org_admin, "editor").await;
        // 管理者のパスワードのリセットは、ワークスペースの管理者に通知される
        let (admin_only_a, _) = user(&server, "admin-only-a@example.test", false, false).await;
        let (admin_also_b, _) = user(&server, "admin-also-b@example.test", false, false).await;
        add_member(&server.pool, a, admin_only_a, "admin").await;
        add_member(&server.pool, a, admin_also_b, "admin").await;
        add_member(&server.pool, b, admin_also_b, "viewer").await;
        let make_organization_admin = |user: Uuid| {
            let pool = server.pool.clone();
            async move {
                sqlx::query(
                    "INSERT INTO yomi.organization_admins (organization_id, user_id)
                     SELECT organization_id, $2 FROM yomi.workspaces WHERE id = $1",
                )
                .bind(a)
                .bind(user)
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        make_organization_admin(org_admin).await;
        while worker::run_once(&server.state).await.unwrap() {}
        let in_a =
            |user: Uuid, kind: &str| format!("/api/admin/workspaces/{a}/members/{user}/{kind}");
        let shape = |body: &str| {
            let mut v: serde_json::Value = serde_json::from_str(body).unwrap();
            v.as_object_mut().unwrap().remove("expiresAt");
            v
        };
        let tokens = |user: Uuid| {
            let pool = server.pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM yomi.reset_tokens WHERE user_id = $1",
                )
                .bind(user)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };

        let inside = send(
            &server,
            "POST",
            &in_a(only_a, "password-reset"),
            &admin,
            None,
        )
        .await;
        assert_eq!(inside.status, 201, "{}", inside.body);
        assert_eq!(tokens(only_a).await, 1);
        for (target, kind) in [
            (also_b, "password-reset"),
            (also_b, "mfa-reset"),
            (other_root, "password-reset"),
            (other_root, "mfa-reset"),
            (org_admin, "password-reset"),
            (org_admin, "mfa-reset"),
        ] {
            let res = send(&server, "POST", &in_a(target, kind), &admin, None).await;
            assert_eq!(res.status, inside.status, "{kind}: {}", res.body);
            assert_eq!(shape(&res.body), shape(&inside.body), "{kind}");
            assert!(res.json_str("expiresAt").is_some());
            assert_eq!(tokens(target).await, 0, "{kind}");
        }
        // ワークスペースの監査ログも、発行したときと見分けられない。発行しなかったことは、インスタンスの記録にだけ残る
        let res = send(&server, "POST", &in_a(only_a, "mfa-reset"), &admin, None).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let issued = records_outside_the_instance_log(&server.pool, only_a).await;
        assert_eq!(issued.len(), 2);
        for target in [also_b, other_root, org_admin] {
            assert_eq!(
                records_outside_the_instance_log(&server.pool, target).await,
                issued
            );
        }
        assert_eq!(
            audit_count(&server.pool, Some(a), "reset.declined_outside_scope").await,
            0
        );
        assert_eq!(
            audit_count(&server.pool, None, "reset.declined_outside_scope").await,
            6
        );
        // 相手が管理者のときの通知の有無でも、見分けられない
        for target in [admin_only_a, admin_also_b] {
            let res = send(
                &server,
                "POST",
                &in_a(target, "password-reset"),
                &admin,
                None,
            )
            .await;
            assert_eq!(res.status, 201, "{}", res.body);
        }
        assert_eq!(tokens(admin_only_a).await, 1);
        assert_eq!(tokens(admin_also_b).await, 0);
        let issued = records_outside_the_instance_log(&server.pool, admin_only_a).await;
        assert_eq!(issued.len(), 1);
        assert!(issued[0].contains(r#""notify": true"#), "{}", issued[0]);
        assert_eq!(
            records_outside_the_instance_log(&server.pool, admin_also_b).await,
            issued
        );
        // 同じ組織の管理者なら、組織の管理者のリセットも発行できる
        make_organization_admin(admin_id).await;
        let res = send(
            &server,
            "POST",
            &in_a(org_admin, "password-reset"),
            &admin,
            None,
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);
        assert_eq!(tokens(org_admin).await, 1);
        // 組織の操作でも、組織とそのワークスペースの監査ログの記録は、発行したときと同じになる
        let organization: Uuid =
            sqlx::query_scalar("SELECT organization_id FROM yomi.workspaces WHERE id = $1")
                .bind(a)
                .fetch_one(&server.pool)
                .await
                .unwrap();
        for target in [only_a, other_root] {
            for kind in ["password-reset", "mfa-reset"] {
                let path =
                    format!("/api/admin/organizations/{organization}/members/{target}/{kind}");
                let res = send(&server, "POST", &path, &admin, None).await;
                assert_eq!(res.status, 201, "{kind}: {}", res.body);
            }
        }
        assert_eq!(tokens(other_root).await, 0);
        let issued = records_outside_the_instance_log(&server.pool, only_a).await;
        assert_eq!(issued.len(), 6);
        assert_eq!(
            records_outside_the_instance_log(&server.pool, other_root).await,
            issued
        );
        assert_eq!(
            audit_count(&server.pool, None, "reset.declined_outside_scope").await,
            9
        );
        // 本人には、リンクのない知らせが届く
        while worker::run_once(&server.state).await.unwrap() {}
        let received = smtp.lock().unwrap().received.clone();
        let to_also_b: Vec<_> = received
            .iter()
            .filter(|m| m.contains("To: also-b@example.test"))
            .collect();
        assert_eq!(to_also_b.len(), 2);
        for m in to_also_b {
            let body = decoded_body(m);
            assert!(!body.contains("token="), "{body}");
            assert!(body.contains("server administrator"), "{body}");
        }
    })
    .await;
}

/// 乗っ取った人が出した招待は、本人がリセットで取り戻した後は使えない。
#[tokio::test]
async fn resets_revoke_the_invitations_sent_by_the_account() {
    with_scratch(|app, migration| async move {
        let (port, smtp) = fake_smtp().await;
        let mut cfg = config(&app, &migration);
        cfg.smtp = Some(smtp_config(port));
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let ws = create_ws(&server, &root, "Blog").await;
        let (admin_id, admin) = user(&server, "admin@example.test", false, true).await;
        add_member(&server.pool, ws, admin_id, "admin").await;
        let path = format!("/api/admin/workspaces/{ws}/invitations");
        for (s, email) in [
            (&admin, "thief@example.test"),
            (&root, "guest@example.test"),
        ] {
            let body = format!("{{\"email\":\"{email}\",\"role\":\"admin\"}}");
            assert_eq!(
                send(&server, "POST", &path, s, Some(&body)).await.status,
                201
            );
        }
        while worker::run_once(&server.state).await.unwrap() {}

        request_reset(&server, "admin@example.test").await;
        assert!(worker::run_once(&server.state).await.unwrap());
        let mail = smtp.lock().unwrap().received.last().unwrap().clone();
        let token = token_from(&decoded_body(&mail));
        assert_eq!(
            complete_password(&server, &token, NEW_PASSWORD)
                .await
                .status,
            204
        );

        let usable: Vec<String> = sqlx::query_scalar(
            "SELECT email FROM yomi.invitations WHERE accepted_at IS NULL AND revoked_at IS NULL",
        )
        .fetch_all(&server.pool)
        .await
        .unwrap();
        assert_eq!(usable, ["guest@example.test"]);
    })
    .await;
}
