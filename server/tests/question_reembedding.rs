//! 質問の埋め込みの作り直し（`answer::reembed`。M5）の結合テスト（本物のPostgreSQLとHTTPを使う）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。
//! 埋め込みの接続先は手元（127.0.0.1）で待ち受け、外部への送信の例外として許す。

mod common;

use std::sync::{Arc, Mutex};

use common::content::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use uuid::Uuid;
use yomi_server::answer::log::{self, Outcome, Unanswered};
use yomi_server::config::Config;
use yomi_server::search::query::QueryEmbedding;
use yomi_server::worker;
use yomi_server::workspace_db::{self, WorkspaceDb};

/// 埋め込みの接続先の代わり。届いた文を記録し、`status` が200なら、どの文にも同じ向きの埋め込みを返す。
struct Provider {
    port: u16,
    received: Arc<Mutex<Vec<String>>>,
    status: Arc<Mutex<u16>>,
}

impl Provider {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = Self {
            port: listener.local_addr().unwrap().port(),
            received: Arc::default(),
            status: Arc::new(Mutex::new(200)),
        };
        let (received, status) = (provider.received.clone(), provider.status.clone());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let body = read_body(&mut socket).await;
                let inputs: Vec<String> = serde_json::from_value(body["input"].clone()).unwrap();
                let data: Vec<Value> = (0..inputs.len())
                    .map(|index| json!({"index": index, "embedding": [1.0, 0.0]}))
                    .collect();
                let tokens: usize = inputs.iter().map(|i| i.chars().count()).sum();
                received.lock().unwrap().extend(inputs);
                let status = *status.lock().unwrap();
                let reply = json!({"data": data, "usage": {"prompt_tokens": tokens, "total_tokens": tokens}})
                    .to_string();
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    reply.len()
                );
                let _ = socket.write_all((head + &reply).as_bytes()).await;
            }
        });
        provider
    }

    /// 前に呼んでから届いた文（並べ替えたもの）。
    fn take(&self) -> Vec<String> {
        let mut received = std::mem::take(&mut *self.received.lock().unwrap());
        received.sort();
        received
    }
}

async fn read_body(socket: &mut tokio::net::TcpStream) -> Value {
    let mut got = Vec::new();
    let mut buf = vec![0u8; 65536];
    loop {
        let n = socket.read(&mut buf).await.unwrap();
        got.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&got);
        if let Some((_, body)) = text.split_once("\r\n\r\n")
            && let Ok(v) = serde_json::from_str(body)
        {
            return v;
        }
        assert!(n > 0, "the request ended early");
    }
}

/// `tokens` は、「埋め込みの作成」の予算（月と日）。
fn with_llm(mut config: Config, provider: &Provider, tokens: u64) -> Config {
    config.egress.internal_destination_exceptions = vec![format!("127.0.0.1:{}", provider.port)];
    config.llm = Some(
        serde_json::from_value(json!({
            "base_url": format!("http://127.0.0.1:{}/v1", provider.port),
            "api_key": "test-key",
            "embedding_model": "mock-embed-2",
            "embedding_dimensions": 2,
            "embedding_price_per_million_tokens": 100_000.0,
            "default_workspace_embedding_tokens_per_month": tokens,
            "default_workspace_embedding_tokens_per_day": tokens,
        }))
        .unwrap(),
    );
    config
}

/// 質問ログを有効にしたワークスペースと、閲覧の権限を持つ管理者。
struct Stage {
    server: Server,
    ws: Uuid,
    db: WorkspaceDb,
    root: Login,
    admin: Login,
}

impl Stage {
    async fn new(config: Config) -> Self {
        let server = start(config).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(
            deploy(&server, &token, "blog", &blog_manifest(), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        create_user(&server.pool, "admin@example.test", false).await;
        add_member(&server, ws, "admin@example.test", "admin").await;
        let admin = login(&server, "admin@example.test", PASSWORD).await;
        enroll(&server, &admin).await;
        let admin_id: Uuid =
            sqlx::query_scalar("SELECT id FROM yomi.users WHERE email = 'admin@example.test'")
                .fetch_one(&server.pool)
                .await
                .unwrap();
        let member = format!("/api/admin/workspaces/{ws}/members/{admin_id}");
        let grants = json!({"grants": ["viewQuestionLog"]}).to_string();
        assert!(
            send(&server, "PATCH", &member, &admin, Some(&grants))
                .await
                .status
                < 300
        );
        let db = workspace_db::lookup(&server.pool, ws)
            .await
            .unwrap()
            .unwrap();
        let stage = Self {
            server,
            ws,
            db,
            root,
            admin,
        };
        assert_eq!(stage.put_settings(json!({"enabled": true})).await, 200);
        stage.work().await;
        stage
    }

    fn path(&self, rest: &str) -> String {
        format!("/api/admin/workspaces/{}/question-log{rest}", self.ws)
    }

    async fn put_settings(&self, change: Value) -> u16 {
        send(
            &self.server,
            "PUT",
            &self.path("/settings"),
            &self.admin,
            Some(&change.to_string()),
        )
        .await
        .status
    }

    /// 答えられなかった質問を記録する。`model` があれば、そのモデルの埋め込みを付ける。
    async fn ask(&self, masked: &str, model: Option<&str>) {
        let embedding = model.map(|m| QueryEmbedding {
            vector: vec![1.0, 0.0],
            model: (m.into(), 2),
        });
        let question = Unanswered {
            masked,
            embedding: embedding.as_ref(),
        };
        log::record(
            &self.server.pool,
            &self.db,
            Outcome::NoInformation,
            "ja",
            Some(question),
        )
        .await
        .unwrap();
    }

    async fn view(&self) -> Value {
        let res = get(&self.server, &self.path(""), &self.admin).await;
        assert_eq!(res.status, 200, "{}", res.body);
        serde_json::from_str(&res.body).unwrap()
    }

    /// 作り直しの（状態、件数）。
    async fn state(&self) -> (String, u64) {
        let v = self.view().await["reembedding"].clone();
        (
            v["state"].as_str().unwrap().to_owned(),
            v["questions"].as_u64().unwrap(),
        )
    }

    async fn start_as(&self, login: &Login) -> Resp {
        send(
            &self.server,
            "POST",
            &self.path("/reembedding"),
            login,
            None,
        )
        .await
    }

    async fn start(&self) {
        let res = self.start_as(&self.admin).await;
        assert_eq!((res.status, res.body.as_str()), (202, r#"{"queued":true}"#));
    }

    /// 待っているジョブを、すべて実行する。
    async fn work(&self) {
        while worker::run_once(&self.server.state).await.unwrap() {}
    }

    async fn delete(&self, question: &str) {
        let view = self.view().await;
        let id = view["groups"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["candidates"].as_array().unwrap())
            .find(|c| c["question"] == question)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            send(
                &self.server,
                "DELETE",
                &self.path(&format!("/candidates/{id}")),
                &self.admin,
                None
            )
            .await
            .status,
            204
        );
    }

    /// 残っている埋め込みの（質問文、モデル）。
    async fn embedded(&self) -> Vec<(String, String)> {
        let mut tx = workspace_db::begin(&self.server.pool, &self.db)
            .await
            .unwrap();
        let rows = sqlx::query_as("SELECT question, embedding_model FROM question_log WHERE embedding IS NOT NULL ORDER BY question")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        rows
    }
}

fn with_model(questions: &[&str]) -> Vec<(String, String)> {
    questions
        .iter()
        .map(|q| ((*q).to_owned(), "mock-embed-2".to_owned()))
        .collect()
}

/// 今のモデルの埋め込みがない質問の分だけを、人が始めたときに1回ずつ作る。作ると、意味でまとまるようになる。
#[tokio::test]
async fn only_questions_without_a_current_embedding_are_embedded() {
    with_scratch(|app, migration| async move {
        let provider = Provider::start().await;
        let s = Stage::new(with_llm(config(&app, &migration), &provider, 1000)).await;
        s.ask("今のモデル", Some("mock-embed-2")).await;
        s.ask("前のモデル", Some("old-embed-2")).await;
        s.ask("予算切れ", None).await;
        s.ask("予算切れ", None).await;
        s.ask("消した質問", None).await;
        s.ask("極秘の計画", None).await;

        // 後から拒否する語に入れた質問は、送らないし、件数にも入れない（INV-QA-16）
        assert_eq!(s.state().await, ("idle".into(), 4));
        let mut tx = workspace_db::begin(&s.server.pool, &s.db).await.unwrap();
        sqlx::query("UPDATE answer_settings SET refuse_words = '{極秘}'").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        // 見積もり: 5 + 4 + 5 文字。単価は1トークンあたり0.1
        let estimate = s.view().await["reembedding"].clone();
        assert_eq!(estimate, json!({"state": "idle", "questions": 3, "estimatedTokens": 14, "estimatedCost": 1.4}));
        s.work().await;
        assert_eq!(provider.take(), Vec::<String>::new(), "始めるまでは、作らない");

        // 質問ログの閲覧の権限と、再認証が要る
        assert_eq!(s.start_as(&s.root).await.status, 403);
        expire_reauth(&s.server.pool, "admin@example.test").await;
        assert_eq!(s.start_as(&s.admin).await.status, 403);
        sqlx::query("UPDATE yomi.sessions SET authenticated_at = now()").execute(&s.server.pool).await.unwrap();

        // 始める。終わるまでは、もう一度押しても重ねて積まない。待っている間に消した質問は送らない
        s.start().await;
        assert_eq!(s.state().await, ("running".into(), 3));
        assert_eq!(s.start_as(&s.admin).await.body, r#"{"queued":false}"#);
        s.delete("消した質問").await;
        s.work().await;
        assert_eq!(provider.take(), ["予算切れ", "前のモデル"]);
        assert_eq!(s.embedded().await, with_model(&["予算切れ", "今のモデル", "前のモデル"]));
        assert_eq!(s.state().await, ("idle".into(), 0));
        let groups = s.view().await["groups"].clone();
        let sizes: Vec<usize> = groups.as_array().unwrap().iter().map(|g| g["candidates"].as_array().unwrap().len()).collect();
        assert_eq!(sizes, [3, 1]);

        // 作るものがなければ始めない。監査ログには、始めたときの見積もりだけを残す
        let res = s.start_as(&s.admin).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (409, Some("nothing_to_reembed")));
        let details: Vec<String> = sqlx::query_scalar("SELECT details::text FROM yomi.audit_log WHERE workspace_id = $1 AND action = 'question_log.reembedding_started'")
            .bind(s.ws)
            .fetch_all(&s.server.pool)
            .await
            .unwrap();
        assert_eq!(details, [r#"{"questions": 3, "estimatedTokens": 14}"#]);

        // 「まとめない」にすると、作り直しも出さない
        assert_eq!(s.put_settings(json!({"groupSimilarity": null})).await, 200);
        assert_eq!(s.view().await["reembedding"], Value::Null);
        assert_eq!(s.start_as(&s.admin).await.status, 409);
    })
    .await;
}

/// 予算が足りなければ、送らずに止まり、残りの件数を出す（INV-BUD-01）。
#[tokio::test]
async fn it_stops_when_the_budget_runs_out() {
    with_scratch(|app, migration| async move {
        let provider = Provider::start().await;
        let s = Stage::new(with_llm(config(&app, &migration), &provider, 5)).await;
        s.ask("長めの質問です", None).await;
        s.start().await;
        s.work().await;
        assert_eq!(provider.take(), Vec::<String>::new());
        assert_eq!(s.state().await, ("budgetExhausted".into(), 1));
        // 自動では再開しない。始め直すことはできる
        s.start().await;
        assert_eq!(s.state().await, ("running".into(), 1));
    })
    .await;
}

/// 接続先が失敗したら、間を空けてやり直し、だめなら「失敗」と出す。質問ログを無効にしたら、待っていても送らない。
#[tokio::test]
async fn failures_are_shown_and_a_disabled_log_sends_nothing() {
    with_scratch(|app, migration| async move {
        let provider = Provider::start().await;
        let s = Stage::new(with_llm(config(&app, &migration), &provider, 1000)).await;
        s.ask("質問", None).await;
        *provider.status.lock().unwrap() = 500;
        s.start().await;
        for attempt in 1..=3 {
            assert_eq!(s.state().await, ("running".into(), 1), "{attempt}");
            sqlx::query("UPDATE yomi.jobs SET run_at = now()")
                .execute(&s.server.pool)
                .await
                .unwrap();
            s.work().await;
            assert_eq!(provider.take(), ["質問"], "{attempt}");
        }
        assert_eq!(s.state().await, ("failed".into(), 1));

        *provider.status.lock().unwrap() = 200;
        s.start().await;
        assert_eq!(s.put_settings(json!({"enabled": false})).await, 200);
        s.work().await;
        assert_eq!(provider.take(), Vec::<String>::new());
        assert_eq!(s.embedded().await, []);
        assert_eq!(s.state().await, ("idle".into(), 0));
    })
    .await;
}

/// 始めた後に状況が変わった質問は送らない。送る文は、今の決まりでもう一度マスクする（INV-QA-15, 16）。
#[tokio::test]
async fn questions_are_checked_again_just_before_sending() {
    with_scratch(|app, migration| async move {
        let provider = Provider::start().await;
        let s = Stage::new(with_llm(config(&app, &migration), &provider, 1000)).await;
        s.ask("極秘の計画", None).await;
        s.ask("期限切れ", None).await;
        s.ask("もう作った", None).await;
        // 前の版の決まりで、マスクされずに残っていた質問
        s.ask("連絡先は a@example.test ですか", None).await;
        // 同じ質問の古い行が、前のモデルの埋め込みを持っている
        s.ask("同じ質問", Some("old-embed-2")).await;
        s.ask("同じ質問", None).await;
        s.start().await;

        s.ask("もう作った", Some("mock-embed-2")).await;
        let mut tx = workspace_db::begin(&s.server.pool, &s.db).await.unwrap();
        sqlx::query("UPDATE answer_settings SET refuse_words = '{極秘}'").execute(&mut *tx).await.unwrap();
        sqlx::query("UPDATE question_log SET asked_at = now() - interval '400 days' WHERE question = '期限切れ'").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        s.work().await;
        assert_eq!(provider.take(), ["同じ質問", "連絡先は [email] ですか"]);
        // 同じ質問では、いちばん新しい行だけが埋め込みを持つ
        assert_eq!(s.embedded().await, with_model(&["もう作った", "同じ質問", "連絡先は a@example.test ですか"]));
        assert_eq!(s.state().await, ("idle".into(), 0));
    })
    .await;
}

/// 多くの質問は、何回かに分けて作る。時間の区切りが来たら次のジョブで続け、予算が尽きたら残りの件数を出す。
#[tokio::test]
async fn many_questions_are_embedded_in_batches() {
    with_scratch(|app, migration| async move {
        let provider = Provider::start().await;
        // 10文字の質問が80件。予算は70件分
        let mut config = with_llm(config(&app, &migration), &provider, 700);
        // 時間の区切りがすぐに来るようにする（1つのジョブで1回分だけ進む）
        config.jobs.lock_seconds = 0;
        let s = Stage::new(config).await;
        for n in 0..80 {
            s.ask(&format!("質問その番号は{n:03}"), None).await;
        }
        s.start().await;
        assert!(worker::run_once(&s.server.state).await.unwrap());
        assert_eq!(
            (provider.take().len(), s.state().await),
            (32, ("running".into(), 48))
        );
        s.work().await;
        assert_eq!(
            (provider.take().len(), s.state().await),
            (32, ("budgetExhausted".into(), 16))
        );
    })
    .await;
}
