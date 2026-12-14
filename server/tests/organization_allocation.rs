//! 組織の管理者による、ワークスペースの天井の割り振りの結合テスト（本物のPostgreSQL。
//! 11-permissions-and-audit.md「組織の上限と予算」、2026-12-12 の持ち主の判断）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::organizations::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::config::LlmConfig;

/// 設定ファイルの既定値（回答の入力の月ごとだけ）。ほかの予算は既定値がないので 0。
const DEFAULT_ANSWER_INPUT: u64 = 100;

fn llm() -> LlmConfig {
    LlmConfig {
        base_url: "https://llm.example.test/v1".into(),
        api_key: "test-key".into(),
        embedding_model: "m".into(),
        embedding_dimensions: 8,
        embedding_price_per_million_tokens: None,
        default_workspace_embedding_tokens_per_month: None,
        default_workspace_embedding_tokens_per_day: None,
        chat_model: Some("chat".into()),
        vision_model: None,
        chat_input_price_per_million_tokens: None,
        chat_output_price_per_million_tokens: None,
        default_workspace_answer_input_tokens_per_month: Some(DEFAULT_ANSWER_INPUT),
        default_workspace_answer_input_tokens_per_day: None,
        default_workspace_answer_output_tokens_per_month: None,
        default_workspace_answer_output_tokens_per_day: None,
        default_workspace_assist_input_tokens_per_month: None,
        default_workspace_assist_input_tokens_per_day: None,
        default_workspace_assist_output_tokens_per_month: None,
        default_workspace_assist_output_tokens_per_day: None,
        next_embedding: None,
        allowed_endpoints: Vec::new(),
        allowed_embedding_models: Vec::new(),
        callable_embeddings: Vec::new(),
    }
}

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

async fn ws_in(server: &Server, root: &Login, org: Uuid, name: &str) -> Uuid {
    let res = create_ws_in(server, root, org, name).await;
    assert_eq!(res.status, 201, "{}", res.body);
    res.json_str("id").unwrap().parse().unwrap()
}

/// 組織に入れて、その組織の管理者にする。
async fn organization_admin(server: &Server, root: &Login, org: Uuid, email: &str) -> Login {
    let (id, s) = join_org(server, root, org, email).await;
    let res = send(
        server,
        "PUT",
        &format!("/api/admin/organizations/{org}/admins/{id}"),
        root,
        None,
    )
    .await;
    assert!(res.status < 300, "{}", res.body);
    s
}

async fn set(server: &Server, s: &Login, ws: Uuid, body: &Value) -> Resp {
    let path = format!("/api/admin/workspaces/{ws}/limits");
    send(server, "PUT", &path, s, Some(&body.to_string())).await
}

#[track_caller]
fn assert_ok(res: &Resp) {
    assert_eq!(res.status, 200, "{}", res.body);
}

#[track_caller]
fn assert_refused(res: &Resp, max: i64) {
    assert_eq!(
        (res.status, res.json_str("error").as_deref()),
        (400, Some("ceiling_exceeds_allocation")),
        "{}",
        res.body
    );
    assert!(
        res.body.contains(&format!("raised to {max} at most")),
        "{}",
        res.body
    );
}

/// 1つの予算（`answer/input` など）の天井（月・日）。
async fn ceiling(server: &Server, s: &Login, ws: Uuid, budget: &str, part: &str) -> (i64, i64) {
    let path = format!("/api/admin/workspaces/{ws}/budgets/{budget}");
    let res = get(server, &path, s).await;
    assert_ok(&res);
    let all = parse(&res);
    let view = if part.is_empty() { &all } else { &all[part] };
    (
        view["ceilingTokensPerMonth"].as_i64().unwrap(),
        view["ceilingTokensPerDay"].as_i64().unwrap(),
    )
}

#[tokio::test]
async fn organization_admins_allocate_ceilings_within_the_organization_caps() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.llm = Some(llm());
        let media_default = i64::try_from(cfg.media.default_workspace_quota_bytes).unwrap();
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let caps = r#"{"embeddingTokensPerMonth":500,"assistTokensPerMonth":700}"#;
        let org = create_org(&server, &root, "capped", caps).await;
        let a = ws_in(&server, &root, org, "a").await;
        let b = ws_in(&server, &root, org, "b").await;
        // ワークスペースのロールは持たない
        let admin = organization_admin(&server, &root, org, "org@example.test").await;

        // 組織の上限がある項目: 月・日とも、その値まで。2つのワークスペースの合計が上限を超えてもよい
        for ws in [a, b] {
            let body = json!({"embeddingTokensPerMonth": 500, "embeddingTokensPerDay": 500});
            assert_ok(&set(&server, &admin, ws, &body).await);
            assert_eq!(
                ceiling(&server, &admin, ws, "embedding", "").await,
                (500, 500)
            );
        }
        for field in ["embeddingTokensPerMonth", "embeddingTokensPerDay"] {
            assert_refused(&set(&server, &admin, a, &json!({field: 501})).await, 500);
        }
        // 入力と出力は、それぞれ組織の上限まで
        for field in [
            "assistInputTokensPerMonth",
            "assistInputTokensPerDay",
            "assistOutputTokensPerMonth",
            "assistOutputTokensPerDay",
        ] {
            assert_ok(&set(&server, &admin, a, &json!({field: 700})).await);
            assert_refused(&set(&server, &admin, a, &json!({field: 701})).await, 700);
        }

        // 1つでも範囲を超えていれば、どれも変えない
        let body = json!({"assistInputTokensPerMonth": 1, "embeddingTokensPerMonth": 501});
        assert_refused(&set(&server, &admin, a, &body).await, 500);
        assert_eq!(
            ceiling(&server, &admin, a, "assist", "input").await,
            (700, 700)
        );

        // 組織の上限がない項目: 設定ファイルの既定値まで（なければ 0 のまま）
        let body = json!({"answerInputTokensPerMonth": 30});
        assert_ok(&set(&server, &admin, a, &body).await);
        let body = json!({"answerInputTokensPerMonth": 101});
        assert_refused(&set(&server, &admin, a, &body).await, 100);
        for field in [
            "answerInputTokensPerDay",
            "answerOutputTokensPerMonth",
            "answerOutputTokensPerDay",
        ] {
            assert_refused(&set(&server, &admin, a, &json!({field: 1})).await, 0);
        }
        assert_eq!(
            ceiling(&server, &admin, a, "answer", "input").await,
            (30, 0)
        );
        // null で既定値に戻せる
        let body = json!({"answerInputTokensPerMonth": null});
        assert_ok(&set(&server, &admin, a, &body).await);
        assert_eq!(
            ceiling(&server, &admin, a, "answer", "input").await,
            (100, 0)
        );

        // サーバー管理者が範囲より高く決めた天井は、途中まで下げられるが、上げ直せない
        let body = json!({"answerOutputTokensPerMonth": 1000});
        assert_ok(&set(&server, &root, a, &body).await);
        let body = json!({"answerOutputTokensPerMonth": 900});
        assert_ok(&set(&server, &admin, a, &body).await);
        let body = json!({"answerOutputTokensPerMonth": 950});
        assert_refused(&set(&server, &admin, a, &body).await, 0);

        // メディアの容量: 上限がなければ既定値まで、あればその値まで
        let media = |bytes: i64| json!({"mediaBytes": bytes});
        assert_refused(
            &set(&server, &admin, a, &media(media_default + 1)).await,
            media_default,
        );
        let res = send(
            &server,
            "PATCH",
            &format!("/api/admin/organizations/{org}"),
            &root,
            Some(&json!({"caps": {"mediaBytes": media_default + 10}}).to_string()),
        )
        .await;
        assert_ok(&res);
        let res = set(&server, &admin, a, &media(media_default + 10)).await;
        assert_ok(&res);
        assert_eq!(parse(&res)["mediaBytes"], media_default + 10);
        assert_refused(
            &set(&server, &admin, a, &media(media_default + 11)).await,
            media_default + 10,
        );
        // 上限と使用量も、ロールなしで見られる
        let path = format!("/api/admin/workspaces/{a}/limits");
        let res = get(&server, &path, &admin).await;
        assert_ok(&res);
        assert_eq!(parse(&res)["mediaBytes"], media_default + 10);
    })
    .await;
}

#[tokio::test]
async fn only_admins_of_the_organization_and_server_admins_set_ceilings() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.llm = Some(llm());
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let caps = r#"{"embeddingTokensPerMonth":500}"#;
        let org = create_org(&server, &root, "one", caps).await;
        let other_org = create_org(&server, &root, "two", caps).await;
        let ws = ws_in(&server, &root, org, "one").await;
        let admin = organization_admin(&server, &root, org, "org@example.test").await;
        let other = organization_admin(&server, &root, other_org, "other@example.test").await;
        let (_, ws_admin) = join_org(&server, &root, org, "ws@example.test").await;
        common::content::add_member(&server, ws, "ws@example.test", "admin").await;
        let body = json!({"embeddingTokensPerMonth": 10});

        // ほかの組織の管理者には、存在しないワークスペースと同じ応答
        let refused = set(&server, &other, ws, &body).await;
        let missing = set(&server, &other, Uuid::new_v4(), &body).await;
        assert_eq!(refused.status, 404);
        assert_eq!(
            (refused.status, refused.body),
            (missing.status, missing.body)
        );
        let path = format!("/api/admin/workspaces/{ws}/limits");
        assert_eq!(get(&server, &path, &other).await.status, 404);

        // ワークスペースの管理者（組織の管理者ではない）は変えられない
        assert_eq!(set(&server, &ws_admin, ws, &body).await.status, 403);

        // LLM の接続設定の上書きを許すかは、サーバー管理者だけが決める（ほかの項目と一緒に送っても、何も変えない）
        for allow in [true, false] {
            let both = json!({"llmOverride": allow, "embeddingTokensPerMonth": 10});
            assert_eq!(set(&server, &admin, ws, &both).await.status, 403);
        }
        assert_eq!(ceiling(&server, &root, ws, "embedding", "").await, (0, 0));

        // 変更は、ワークスペースと組織の両方の監査ログに残る
        assert_ok(&set(&server, &admin, ws, &body).await);
        for log in [
            format!("/api/admin/workspaces/{ws}/audit-log"),
            format!("/api/admin/organizations/{org}/audit-log"),
        ] {
            let res = get(&server, &log, &root).await;
            assert_ok(&res);
            assert_eq!(
                res.body.matches("workspace.limits_changed").count(),
                1,
                "{log}: {}",
                res.body
            );
        }

        // ワークスペースの管理者のロールも持つ組織の管理者は、組織の管理者の範囲のまま
        common::content::add_member(&server, ws, "org@example.test", "admin").await;
        assert_ok(
            &set(
                &server,
                &admin,
                ws,
                &json!({"embeddingTokensPerMonth": 500}),
            )
            .await,
        );
        let over = json!({"embeddingTokensPerMonth": 501});
        assert_refused(&set(&server, &admin, ws, &over).await, 500);
        // サーバー管理者は、ワークスペースの管理者のロールを持っていても、範囲に縛られない
        common::content::add_member(&server, ws, "root@example.test", "admin").await;
        assert_ok(&set(&server, &root, ws, &over).await);

        // 直前の本人の確認を求める
        expire_reauth(&server.pool, "org@example.test").await;
        let res = set(&server, &admin, ws, &body).await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (403, Some("reauth_required"))
        );

        // 取り上げたら、すぐに変えられなくなる
        let id: Uuid = sqlx::query_scalar("SELECT id FROM yomi.users WHERE email = $1")
            .bind("org@example.test")
            .fetch_one(&server.pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM yomi.organization_admins WHERE user_id = $1")
            .bind(id)
            .execute(&server.state.migration)
            .await
            .unwrap();
        let res = set(&server, &admin, ws, &body).await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (403, Some("forbidden"))
        );
    })
    .await;
}

#[tokio::test]
async fn tokens_and_admins_without_mfa_cannot_set_ceilings() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.llm = Some(llm());
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let caps = r#"{"embeddingTokensPerMonth":500}"#;
        let org = create_org(&server, &root, "one", caps).await;
        let ws = ws_in(&server, &root, org, "one").await;
        let body = json!({"embeddingTokensPerMonth": 10});

        // 多要素認証を設定していない組織の管理者
        let (id, no_mfa) = user(&server, "no-mfa@example.test", false, false).await;
        for sql in [
            "INSERT INTO yomi.organization_members (organization_id, user_id) VALUES ($1, $2)",
            "INSERT INTO yomi.organization_admins (organization_id, user_id) VALUES ($1, $2)",
        ] {
            sqlx::query(sql)
                .bind(org)
                .bind(id)
                .execute(&server.state.migration)
                .await
                .unwrap();
        }
        let res = set(&server, &no_mfa, ws, &body).await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (403, Some("mfa_required"))
        );

        // 個人トークンは、組織の管理者でワークスペースの管理者でもある人のものでも使えない
        let admin = organization_admin(&server, &root, org, "org@example.test").await;
        common::content::add_member(&server, ws, "org@example.test", "admin").await;
        let issue = json!({"name": "ci", "scopes": ["read", "write"], "workspaceIds": [ws]});
        let res = send(
            &server,
            "POST",
            "/api/admin/me/tokens",
            &admin,
            Some(&issue.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);
        let authorization = format!("Bearer {}", res.json_str("token").unwrap());
        let path = format!("/api/admin/workspaces/{ws}/limits");
        let headers = [("Authorization", authorization.as_str())];
        // 対照: 同じトークンで見ることはでき、本人のセッションなら変えられる
        assert_ok(&request(&server, "GET", &path, &headers, None).await);
        let res = request(&server, "PUT", &path, &headers, Some(&body.to_string())).await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (403, Some("forbidden"))
        );
        assert_eq!(ceiling(&server, &root, ws, "embedding", "").await, (0, 0));
        assert_ok(&set(&server, &admin, ws, &body).await);
    })
    .await;
}
