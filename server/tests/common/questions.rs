//! 答えられなかった質問を使う機能（埋め込みの作り直し・AI支援）のテストの部品。LLM の接続先は手元（127.0.0.1）で待ち受ける。

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use uuid::Uuid;
use yomi_server::answer::log::{self, Outcome, Unanswered};
use yomi_server::config::Config;
use yomi_server::search::query::QueryEmbedding;
use yomi_server::worker;
use yomi_server::workspace_db::{self, WorkspaceDb};

use super::content::*;
use super::server::*;

/// LLM の接続先の代わり。埋め込みには、届いた文を記録し、`status` が200なら、どの文にも同じ向きの埋め込みを返す。
/// チャットには、利用者のメッセージを `prompts` に記録し、`reply` を返す。
pub struct Provider {
    pub port: u16,
    pub received: Arc<Mutex<Vec<String>>>,
    pub status: Arc<Mutex<u16>>,
    pub prompts: Arc<Mutex<Vec<String>>>,
    pub reply: Arc<Mutex<String>>,
    /// 持っている間は、チャットの返事を待たせる。
    pub gate: Arc<tokio::sync::Mutex<()>>,
    /// 持っている間は、埋め込みの返事を待たせる。
    pub embedding_gate: Arc<tokio::sync::Mutex<()>>,
}

impl Provider {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = Self {
            port: listener.local_addr().unwrap().port(),
            received: Arc::default(),
            status: Arc::new(Mutex::new(200)),
            prompts: Arc::default(),
            reply: Arc::default(),
            gate: Arc::default(),
            embedding_gate: Arc::default(),
        };
        let (received, status) = (provider.received.clone(), provider.status.clone());
        let (prompts, reply, gate) = (
            provider.prompts.clone(),
            provider.reply.clone(),
            provider.gate.clone(),
        );
        let embedding_gate = provider.embedding_gate.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let body = read_body(&mut socket).await;
                if let Some(messages) = body["messages"].as_array() {
                    let user = messages.last().unwrap()["content"].as_str().unwrap();
                    prompts.lock().unwrap().push(user.to_owned());
                    drop(gate.lock().await);
                    let text = reply.lock().unwrap().clone();
                    let event = json!({"choices": [{"delta": {"content": text}}]});
                    respond(
                        &mut socket,
                        200,
                        &format!("data: {event}\n\ndata: [DONE]\n\n"),
                    )
                    .await;
                    continue;
                }
                let inputs: Vec<String> = serde_json::from_value(body["input"].clone()).unwrap();
                let data: Vec<Value> = (0..inputs.len())
                    .map(|index| json!({"index": index, "embedding": [1.0, 0.0]}))
                    .collect();
                let tokens: usize = inputs.iter().map(|i| i.chars().count()).sum();
                received.lock().unwrap().extend(inputs);
                drop(embedding_gate.lock().await);
                let status = *status.lock().unwrap();
                let reply = json!({"data": data, "usage": {"prompt_tokens": tokens, "total_tokens": tokens}})
                    .to_string();
                respond(&mut socket, status, &reply).await;
            }
        });
        provider
    }

    /// 前に呼んでから届いた文（並べ替えたもの）。
    pub fn take(&self) -> Vec<String> {
        let mut received = std::mem::take(&mut *self.received.lock().unwrap());
        received.sort();
        received
    }
}

async fn respond(socket: &mut tokio::net::TcpStream, status: u16, body: &str) {
    let head = format!(
        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = socket.write_all((head + body).as_bytes()).await;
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
pub fn with_llm(mut config: Config, provider: &Provider, tokens: u64) -> Config {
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
pub struct Stage {
    pub server: Server,
    pub ws: Uuid,
    pub db: WorkspaceDb,
    pub root: Login,
    pub admin: Login,
}

impl Stage {
    pub async fn new(config: Config) -> Self {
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

    pub fn path(&self, rest: &str) -> String {
        format!("/api/admin/workspaces/{}/question-log{rest}", self.ws)
    }

    pub async fn put_settings(&self, change: Value) -> u16 {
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

    /// 答えられなかった質問を記録する。`model` があれば、そのモデルの埋め込みを付ける（どの質問も同じ向き）。
    pub async fn ask(&self, masked: &str, model: Option<&str>) {
        let embedding = model.map(|m| QueryEmbedding {
            vector: vec![1.0, 0.0],
            model: (m.into(), 2),
        });
        self.record(masked, embedding).await;
    }

    pub async fn record(&self, masked: &str, embedding: Option<QueryEmbedding>) {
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

    pub async fn view(&self) -> Value {
        let res = get(&self.server, &self.path(""), &self.admin).await;
        assert_eq!(res.status, 200, "{}", res.body);
        serde_json::from_str(&res.body).unwrap()
    }

    /// 作り直しの（状態、件数）。
    pub async fn state(&self) -> (String, u64) {
        let v = self.view().await["reembedding"].clone();
        (
            v["state"].as_str().unwrap().to_owned(),
            v["questions"].as_u64().unwrap(),
        )
    }

    pub async fn start_as(&self, login: &Login) -> Resp {
        send(
            &self.server,
            "POST",
            &self.path("/reembedding"),
            login,
            None,
        )
        .await
    }

    pub async fn start(&self) {
        let res = self.start_as(&self.admin).await;
        assert_eq!((res.status, res.body.as_str()), (202, r#"{"queued":true}"#));
    }

    /// 待っているジョブを、すべて実行する。
    pub async fn work(&self) {
        while worker::run_once(&self.server.state).await.unwrap() {}
    }

    /// 質問の、候補としての ID。
    pub async fn id_of(&self, question: &str) -> String {
        let view = self.view().await;
        view["groups"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["candidates"].as_array().unwrap())
            .find(|c| c["question"] == question)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub async fn delete(&self, question: &str) {
        let id = self.id_of(question).await;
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
    pub async fn embedded(&self) -> Vec<(String, String)> {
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
