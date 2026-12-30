//! 回答が使う枠の結合テスト（13-security.md「ワークスペースごとの上限」）: 同時に進める回答の数と、DBを読む間だけ取る
//! 配信のクエリの実行枠。
//!
//! 環境変数 `YOMI_TEST_PG_BIGM_URL`（`pg_bigm` と pgvector の入った PostgreSQL）があるときだけ実行する。

mod common;

use std::time::{Duration, Instant};

use common::content::*;
use common::questions::{Provider, with_llm};
use common::server::*;
use common::with_scratch_at;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::config::Config;
use yomi_server::worker;

const ANSWER: &str = "query($q: String!) { answer(question: $q, locale: \"ja\") { status text } }";
const LIST: &str = "{ postList(locale: \"ja\") { id } }";

/// クエリの枠も回答の枠も、ワークスペースに1つだけの設定。
fn one_slot_each(config: Config, provider: &Provider) -> Config {
    let mut config = with_llm(config, provider, 100_000);
    config.delivery.max_concurrent_queries_per_workspace = 1;
    config.answer.max_concurrent_answers_per_workspace = 1;
    let llm = config.llm.as_mut().unwrap();
    llm.chat_model = Some("mock-chat".into());
    for tokens in [
        &mut llm.default_workspace_answer_input_tokens_per_month,
        &mut llm.default_workspace_answer_input_tokens_per_day,
        &mut llm.default_workspace_answer_output_tokens_per_month,
        &mut llm.default_workspace_answer_output_tokens_per_day,
    ] {
        *tokens = Some(100_000);
    }
    config
}

/// 検索に当たる記事が1つあるワークスペースと、登録したクエリ。
struct Site {
    server: Server,
    ws: Uuid,
    key: String,
    answer: String,
    list: String,
}

impl Site {
    async fn new(config: Config) -> Self {
        let server = start(config).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let manifest = blog_manifest().replace(
            r#"{"name": "body", "type": "richtext"}"#,
            r#"{"name": "body", "type": "richtext", "searchable": true}"#,
        );
        let res = deploy(&server, &token, "blog", &manifest, "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;

        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "料金は月額で500円です。"}
        ]}]});
        let entry = json!({"contentType": "post", "fields": {"title": "料金", "slug": "price", "body": body}});
        let res = send(&server, "POST", &entries, &root, Some(&entry.to_string())).await;
        let id = res.json_str("id").unwrap();
        let publish = format!("{entries}/{id}/publish");
        let res = send(&server, "POST", &publish, &root, Some(r#"{"revision":1}"#)).await;
        assert_eq!(res.status, 200, "{}", res.body);
        while worker::run_once(&server.state).await.unwrap() {}

        // 登録用のキーと、読み取りと回答のキー
        let mut keys = Vec::new();
        for scopes in [json!(["register"]), json!(["read", "answer"])] {
            let path = format!("/api/admin/workspaces/{ws}/api-keys");
            let body = json!({ "scopes": scopes }).to_string();
            let res = send(&server, "POST", &path, &root, Some(&body)).await;
            assert_eq!(res.status, 201, "{}", res.body);
            keys.push(res.json_str("key").unwrap());
        }
        let mut queries = Vec::new();
        for query in [ANSWER, LIST] {
            let path = format!("/ws/{ws}/graphql/queries");
            let body = json!({ "query": query }).to_string();
            let authorization = format!("Bearer {}", keys[0]);
            let headers = [("Authorization", authorization.as_str())];
            let res = request(&server, "POST", &path, &headers, Some(&body)).await;
            assert_eq!(res.status, 201, "{}", res.body);
            queries.push(res.json_str("id").unwrap());
        }
        let (list, answer) = (queries.pop().unwrap(), queries.pop().unwrap());
        Self {
            server,
            ws,
            key: keys.pop().unwrap(),
            answer,
            list,
        }
    }

    async fn run(&self, id: &str, variables: Value) -> Value {
        let path = format!("/ws/{}/graphql", self.ws);
        let body = json!({"id": id, "variables": variables}).to_string();
        let authorization = format!("Bearer {}", self.key);
        let headers = [("Authorization", authorization.as_str())];
        let res = request(&self.server, "POST", &path, &headers, Some(&body)).await;
        assert_eq!(res.status, 200, "{}", res.body);
        serde_json::from_str(&res.body).unwrap()
    }

    /// 質問する。答えが作られたら `None`、断られたらエラーのコード。
    async fn ask(&self, question: &str) -> Option<String> {
        let body = self.run(&self.answer, json!({ "q": question })).await;
        let code = &body["errors"][0]["extensions"]["code"];
        assert!(
            code.is_string() || body["data"]["answer"].is_object(),
            "{body}"
        );
        code.as_str().map(str::to_owned)
    }

    /// 記事の一覧を読めること（クエリの枠が空いていること）を確かめる。
    async fn list_works(&self) {
        let body = self.run(&self.list, json!({})).await;
        assert_eq!(
            body["data"]["postList"].as_array().map(Vec::len),
            Some(1),
            "{body}"
        );
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out: {what}");
}

/// 埋め込みやLLMを待つ間、クエリの枠は返しているので、記事の配信は止まらない。同時に進める回答の数を超えた質問は、待たせずに
/// 断り、外部を呼ばない。
#[tokio::test]
async fn waiting_answers_do_not_hold_query_slots_and_are_limited() {
    with_scratch_at(
        "YOMI_TEST_PG_BIGM_URL",
        &["pg_bigm", "vector"],
        |app, migration| async move {
            let provider = Provider::start().await;
            let site = Site::new(one_slot_each(config(&app, &migration), &provider)).await;
            provider.take();

            let embedding = provider.embedding_gate.clone().lock_owned().await;
            let chat = provider.gate.clone().lock_owned().await;
            let waiting = async {
                let refused_at_once = || async {
                    let started = Instant::now();
                    assert_eq!(
                        site.ask("料金の別の質問").await.as_deref(),
                        Some("ANSWER_BUSY")
                    );
                    assert!(started.elapsed() < Duration::from_secs(3));
                };
                until("the embedding is requested", || {
                    !provider.received.lock().unwrap().is_empty()
                })
                .await;
                site.list_works().await;
                refused_at_once().await;
                drop(embedding);

                until("the LLM is called", || {
                    !provider.prompts.lock().unwrap().is_empty()
                })
                .await;
                site.list_works().await;
                refused_at_once().await;
                drop(chat);
            };
            let (first, ()) = tokio::join!(site.ask("料金はいくら"), waiting);
            assert_eq!(first, None);
            assert_eq!(provider.take(), ["料金はいくら"]);
            assert_eq!(provider.prompts.lock().unwrap().len(), 1);

            // 終わったら枠が返る
            assert_eq!(site.ask("料金を教えて").await, None);
            assert_eq!(provider.prompts.lock().unwrap().len(), 2);
        },
    )
    .await;
}

/// クエリの枠が空かないときは、外部を呼ばずに断る。
#[tokio::test]
async fn answers_wait_for_a_query_slot_before_reading_the_database() {
    with_scratch_at(
        "YOMI_TEST_PG_BIGM_URL",
        &["pg_bigm", "vector"],
        |app, migration| async move {
            let provider = Provider::start().await;
            let site = Site::new(one_slot_each(config(&app, &migration), &provider)).await;
            provider.take();

            let slots = site.server.state.query_slots.for_workspace(site.ws, 1);
            let held = slots.acquire_owned().await.unwrap();
            assert_eq!(
                site.ask("料金はいくら").await.as_deref(),
                Some("ANSWER_BUSY")
            );
            assert!(provider.take().is_empty());
            assert!(provider.prompts.lock().unwrap().is_empty());

            drop(held);
            assert_eq!(site.ask("料金はいくら").await, None);
            assert_eq!(provider.prompts.lock().unwrap().len(), 1);
        },
    )
    .await;
}

/// 訪問者が接続を切ったら、LLMの応答を待たずに回答の枠を返す。
#[tokio::test]
async fn a_visitor_who_leaves_gives_the_slot_back() {
    with_scratch_at("YOMI_TEST_PG_BIGM_URL", &["pg_bigm", "vector"], |app, migration| async move {
        let provider = Provider::start().await;
        let site = Site::new(one_slot_each(config(&app, &migration), &provider)).await;
        let db = yomi_server::workspace_db::lookup(&site.server.pool, site.ws).await.unwrap().unwrap();
        let slots = &site.server.state.answer_slots;

        let chat = provider.gate.clone().lock_owned().await;
        tokio::select! {
            _ = site.ask("料金はいくら") => panic!("the LLM has not answered yet"),
            () = until("the LLM is called", || !provider.prompts.lock().unwrap().is_empty()) => {}
        }
        // LLMは、まだ返事をしていない
        until("the slot is free", || slots.try_acquire(&db).is_some()).await;
        drop(chat);
    })
    .await;
}
