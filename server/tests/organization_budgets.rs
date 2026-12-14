//! 組織の予算の上限の結合テスト（本物のPostgreSQL。INV-ORG-07、10-llm-and-budget.md「組織の上限」）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::organizations::*;
use common::server::*;
use common::with_scratch;
use uuid::Uuid;
use yomi_server::budget::{self, Direction, Kind, Reserved};
use yomi_server::config::{Config, LlmConfig};

/// ワークスペースの天井を十分に大きくした LLM の設定（組織の上限で止まることを確かめるため）。
fn llm() -> LlmConfig {
    let big = Some(1_000_000);
    LlmConfig {
        base_url: "https://llm.example.test/v1".into(),
        api_key: "test-key".into(),
        embedding_model: "m".into(),
        embedding_dimensions: 8,
        embedding_price_per_million_tokens: None,
        default_workspace_embedding_tokens_per_month: big,
        default_workspace_embedding_tokens_per_day: big,
        chat_model: None,
        vision_model: None,
        chat_input_price_per_million_tokens: None,
        chat_output_price_per_million_tokens: None,
        default_workspace_answer_input_tokens_per_month: big,
        default_workspace_answer_input_tokens_per_day: big,
        default_workspace_answer_output_tokens_per_month: big,
        default_workspace_answer_output_tokens_per_day: big,
        default_workspace_assist_input_tokens_per_month: big,
        default_workspace_assist_input_tokens_per_day: big,
        default_workspace_assist_output_tokens_per_month: big,
        default_workspace_assist_output_tokens_per_day: big,
        next_embedding: None,
        allowed_endpoints: Vec::new(),
        allowed_embedding_models: Vec::new(),
        callable_embeddings: Vec::new(),
    }
}

async fn ws_in(server: &Server, root: &Login, org: Uuid, name: &str) -> Uuid {
    let res = create_ws_in(server, root, org, name).await;
    assert_eq!(res.status, 201, "{}", res.body);
    res.json_str("id").unwrap().parse().unwrap()
}

async fn reserve(
    cfg: &Config,
    server: &Server,
    ws: Uuid,
    kind: Kind,
    direction: Direction,
    tokens: i64,
) -> Reserved {
    budget::reserve(&server.pool, cfg, ws, kind, direction, tokens)
        .await
        .unwrap()
}

/// 組織の記録（ワークスペースに属さない）の数。
async fn organization_records(server: &Server, org: Uuid, action: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM yomi.audit_log
         WHERE organization_id = $1 AND workspace_id IS NULL AND action = $2 AND notify",
    )
    .bind(org)
    .bind(action)
    .fetch_one(&server.state.migration)
    .await
    .unwrap()
}

async fn usage(server: &Server, s: &Login, org: Uuid) -> Resp {
    send(
        server,
        "GET",
        &format!("/api/admin/organizations/{org}/usage"),
        s,
        None,
    )
    .await
}

#[tokio::test]
async fn the_organization_cap_stops_every_workspace_in_it() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.llm = Some(llm());
        let server = start(cfg.clone()).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = create_org(
            &server,
            &root,
            "capped",
            "{\"embeddingTokensPerMonth\":100}",
        )
        .await;
        let a = ws_in(&server, &root, org, "a").await;
        let b = ws_in(&server, &root, org, "b").await;

        // 組織の2つのワークスペースから同時に 30 トークンずつ 10 回確保しても、通るのは 3 回まで
        let mut set = tokio::task::JoinSet::new();
        for i in 0..10 {
            let (pool, cfg) = (server.pool.clone(), cfg.clone());
            let ws = if i % 2 == 0 { a } else { b };
            set.spawn(async move {
                budget::reserve(&pool, &cfg, ws, Kind::Embedding, Direction::Input, 30).await
            });
        }
        let mut granted = Vec::new();
        while let Some(r) = set.join_next().await {
            if let Reserved::Ok(r) = r.unwrap().unwrap() {
                granted.push(r);
            }
        }
        assert_eq!(granted.len(), 3);

        // 組織の上限で断ったことを、月に1回だけ組織の管理者に知らせる
        assert!(matches!(
            reserve(&cfg, &server, a, Kind::Embedding, Direction::Input, 30).await,
            Reserved::Exhausted { .. }
        ));
        assert_eq!(
            organization_records(&server, org, "budget.organization_exhausted").await,
            1
        );
        let res = usage(&server, &root, org).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let body: serde_json::Value = serde_json::from_str(&res.body).unwrap();
        assert_eq!(body["embedding"]["tokens"], 90);
        assert_eq!(body["embedding"]["cap"], 100);
        assert!(body["embedding"]["exhaustedAt"].is_string(), "{body}");

        // 精算で余りを返すと、組織の使用量も減る
        budget::settle(&server.pool, &granted[0], 10).await.unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&usage(&server, &root, org).await.body).unwrap();
        assert_eq!(body["embedding"]["tokens"], 70);

        // 訪問者の検索語と質問文の埋め込みは、同じ上限で別に数える
        assert!(matches!(
            reserve(
                &cfg,
                &server,
                b,
                Kind::VisitorEmbedding,
                Direction::Input,
                100
            )
            .await,
            Reserved::Ok(_)
        ));

        // 回答は入力と出力を合わせて数える（上限のない組織の予算は止めない）
        assert!(matches!(
            reserve(
                &cfg,
                &server,
                a,
                Kind::VisitorAnswers,
                Direction::Output,
                5000
            )
            .await,
            Reserved::Ok(_)
        ));

        // 上限を上げると「断った」の印が消え、また確保できる。次に断ったら、また知らせる
        let res = send(
            &server,
            "PATCH",
            &format!("/api/admin/organizations/{org}"),
            &root,
            Some("{\"caps\":{\"embeddingTokensPerMonth\":130,\"answerTokensPerMonth\":40}}"),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        let body: serde_json::Value = serde_json::from_str(&res.body).unwrap();
        assert_eq!(body["caps"]["embeddingTokensPerMonth"], 130);
        assert_eq!(body["caps"]["answerTokensPerMonth"], 40);
        let body: serde_json::Value =
            serde_json::from_str(&usage(&server, &root, org).await.body).unwrap();
        assert!(body["embedding"]["exhaustedAt"].is_null(), "{body}");
        assert!(matches!(
            reserve(&cfg, &server, b, Kind::Embedding, Direction::Input, 60).await,
            Reserved::Ok(_)
        ));
        assert!(matches!(
            reserve(&cfg, &server, b, Kind::Embedding, Direction::Input, 1).await,
            Reserved::Exhausted { .. }
        ));
        assert_eq!(
            organization_records(&server, org, "budget.organization_exhausted").await,
            2
        );

        // 使った量が上限を超えていれば、回答も止まる（入力と出力の合計。ワークスペースの予算は残っている）
        assert!(matches!(
            reserve(&cfg, &server, a, Kind::VisitorAnswers, Direction::Input, 1).await,
            Reserved::Exhausted { .. }
        ));
        assert_eq!(
            organization_records(&server, org, "budget.organization_answer_exhausted").await,
            1
        );

        // 対照: 上限のない組織（既定の組織）のワークスペースは止まらない
        let default_org: Uuid =
            sqlx::query_scalar("SELECT id FROM yomi.organizations WHERE is_default")
                .fetch_one(&server.pool)
                .await
                .unwrap();
        let free = ws_in(&server, &root, default_org, "free").await;
        assert!(matches!(
            reserve(&cfg, &server, free, Kind::Embedding, Direction::Input, 500).await,
            Reserved::Ok(_)
        ));
    })
    .await;
}

#[tokio::test]
async fn organization_caps_are_set_by_server_admins_and_read_by_organization_admins() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let x = create_org(&server, &root, "x", "{\"assistTokensPerMonth\":5}").await;
        let y = create_org(&server, &root, "y", "{}").await;

        // 負の数は断る
        let res = send(
            &server,
            "PATCH",
            &format!("/api/admin/organizations/{x}"),
            &root,
            Some("{\"caps\":{\"answerTokensPerMonth\":-1}}"),
        )
        .await;
        assert_eq!(res.status, 400, "{}", res.body);

        // 組織の管理者は、自分の組織の使用量を読めるが、上限は変えられない。ほかの組織は存在しないのと同じ
        let (admin_id, admin) = join_org(&server, &root, x, "admin@example.test").await;
        let res = send(&server, "PUT", &format!("/api/admin/organizations/{x}/admins/{admin_id}"), &root, None).await;
        assert_eq!(res.status / 100, 2, "{}", res.body);
        let res = usage(&server, &admin, x).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let body: serde_json::Value = serde_json::from_str(&res.body).unwrap();
        assert_eq!(body["assist"]["cap"], 5);
        assert_eq!(body["assist"]["tokens"], 0);
        assert!(body["answer"]["cap"].is_null(), "{body}");
        assert_eq!(usage(&server, &admin, y).await.status, 404);
        let res = send(
            &server,
            "PATCH",
            &format!("/api/admin/organizations/{x}"),
            &admin,
            Some("{\"caps\":{\"assistTokensPerMonth\":null}}"),
        )
        .await;
        assert_eq!(res.status, 403, "{}", res.body);

        // 上限の変更は組織の監査ログに残る（変えた項目の名前）
        let res = send(
            &server,
            "PATCH",
            &format!("/api/admin/organizations/{x}"),
            &root,
            Some("{\"caps\":{\"assistTokensPerMonth\":null}}"),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        let details: Option<String> = sqlx::query_scalar(
            "SELECT details::text FROM yomi.audit_log
             WHERE organization_id = $1 AND action = 'organization.updated' ORDER BY created_at DESC LIMIT 1",
        )
        .bind(x)
        .fetch_one(&server.state.migration)
        .await
        .unwrap();
        assert!(details.unwrap().contains("caps.assistTokensPerMonth"));
    })
    .await;
}
