//! 似た質問のまとまりを使うAI支援（`assist::questions`。M5）の結合テスト（本物のPostgreSQLとHTTPを使う）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use std::time::Duration;

use common::questions::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use yomi_server::assist::questions::{self, Question};
use yomi_server::config::Config;
use yomi_server::search::query::QueryEmbedding;
use yomi_server::workspace_db;

const MODEL: &str = "mock-embed-2";

fn with_chat(config: Config, provider: &Provider) -> Config {
    let mut config = with_llm(config, provider, 100_000);
    if let Some(llm) = config.llm.as_mut() {
        llm.chat_model = Some("mock-chat".into());
        llm.default_workspace_assist_input_tokens_per_month = Some(100_000);
        llm.default_workspace_assist_input_tokens_per_day = Some(100_000);
        llm.default_workspace_assist_output_tokens_per_month = Some(100_000);
        llm.default_workspace_assist_output_tokens_per_day = Some(100_000);
    }
    config
}

/// 支援を有効にし、2つの話題の質問を記録した舞台。
///
/// - 話題1: 「料金はいくら」3件、「値段を教えて」2件、「極秘の割引」1件、「請求は a@example.test に届く」1件
/// - 話題2: 「退会したい」1件
async fn stage(config: Config) -> Stage {
    let s = Stage::new(config).await;
    let path = format!("/api/admin/workspaces/{}/assist-settings", s.ws);
    let res = send(
        &s.server,
        "PUT",
        &path,
        &s.root,
        Some(r#"{"enabled":true}"#),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.body);
    for (question, times) in [
        ("料金はいくら", 3),
        ("値段を教えて", 2),
        ("極秘の割引", 1),
        // 前の版の決まりで、マスクされずに残っていた質問
        ("請求は a@example.test に届く", 1),
    ] {
        for _ in 0..times {
            s.ask(question, Some(MODEL)).await;
        }
    }
    let other_topic = QueryEmbedding {
        vector: vec![0.0, 1.0],
        model: (MODEL.into(), 2),
    };
    s.record("退会したい", Some(other_topic)).await;
    // 質問を保存した後に、拒否する語を増やした
    sql(&s, "UPDATE answer_settings SET refuse_words = '{極秘}'").await;
    s
}

async fn sql(s: &Stage, statement: &'static str) {
    let mut tx = workspace_db::begin(&s.server.pool, &s.db).await.unwrap();
    sqlx::query(statement).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
}

/// 残っている構成案の数。
async fn outlines(s: &Stage) -> i64 {
    let mut tx = workspace_db::begin(&s.server.pool, &s.db).await.unwrap();
    let n = sqlx::query_scalar("SELECT count(*) FROM assist_tasks WHERE kind = 'outline'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    n
}

async fn outline(s: &Stage, method: &str, id: &str) -> Value {
    let path = s.path(&format!("/candidates/{id}/outline"));
    let res = send(&s.server, method, &path, &s.admin, None).await;
    assert!(res.status < 300, "{}", res.body);
    serde_json::from_str(&res.body).unwrap()
}

fn prompts(provider: &Provider) -> Vec<String> {
    std::mem::take(&mut *provider.prompts.lock().unwrap())
}

/// 構成案には、同じまとまりの質問を多い順に渡す。拒否する語に当てはまる質問は渡さず、渡す文はマスクし直す（INV-QA-15, 16）。
/// 元の質問を1つでも消したら、構成案も消える。
#[tokio::test]
async fn an_outline_is_made_from_the_group_and_dies_with_any_of_its_questions() {
    with_scratch(|app, migration| async move {
        let provider = Provider::start().await;
        *provider.reply.lock().unwrap() = "# 料金の案内\n- 月額の説明".into();
        let s = stage(with_chat(config(&app, &migration), &provider)).await;
        let heading = s.id_of("料金はいくら").await;
        assert_eq!(outline(&s, "POST", &heading).await["state"], "running");
        s.work().await;
        assert_eq!(
            prompts(&provider),
            ["Questions:\n- 料金はいくら\n- 値段を教えて\n- 請求は [email] に届く\n"]
        );
        let done = outline(&s, "GET", &heading).await;
        assert_eq!(
            done,
            json!({"state": "done", "outline": "# 料金の案内\n- 月額の説明"})
        );

        // 別の話題や、渡さなかった質問を消しても残る
        s.delete("退会したい").await;
        s.delete("極秘の割引").await;
        assert_eq!(outline(&s, "GET", &heading).await["state"], "done");
        // 見出しでない質問でも、元にしたものを消したら消える
        s.delete("値段を教えて").await;
        assert_eq!(outlines(&s).await, 0);
        assert_eq!(outline(&s, "GET", &heading).await["state"], "notStarted");

        // 保存期間を過ぎたときは、掃除の前でも見せない
        outline(&s, "POST", &heading).await;
        s.work().await;
        assert_eq!(outline(&s, "GET", &heading).await["state"], "done");
        sql(&s, "UPDATE question_log SET asked_at = now() - interval '400 days' WHERE question LIKE '請求は%'").await;
        assert_eq!(outline(&s, "GET", &heading).await["state"], "notStarted");
        assert_eq!(outlines(&s).await, 0);

        // 質問ログを無効にしたら、すべて消える
        outline(&s, "POST", &heading).await;
        s.work().await;
        assert_eq!(outlines(&s).await, 1);
        assert_eq!(s.put_settings(json!({"enabled": false})).await, 200);
        assert_eq!(outlines(&s).await, 0);
    })
    .await;
}

/// LLM の返事を待っている間に元の質問を消したら、返ってきた構成案は残さない。
#[tokio::test]
async fn an_outline_is_dropped_when_a_question_is_deleted_while_waiting() {
    with_scratch(|app, migration| async move {
        let provider = Provider::start().await;
        *provider.reply.lock().unwrap() = "# 料金の案内".into();
        let s = stage(with_chat(config(&app, &migration), &provider)).await;
        let heading = s.id_of("料金はいくら").await;
        outline(&s, "POST", &heading).await;
        let held = provider.gate.lock().await;
        let delete_while_waiting = async {
            while provider.prompts.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            s.delete("値段を教えて").await;
            drop(held);
        };
        let both = async { tokio::join!(s.work(), delete_while_waiting) };
        tokio::time::timeout(Duration::from_secs(30), both)
            .await
            .expect("the question must reach the LLM");
        assert_eq!(outlines(&s).await, 0);
        assert_eq!(outline(&s, "GET", &heading).await["state"], "notStarted");
    })
    .await;
}

/// まとめる計算の間に状況が変わった質問は、送る直前の照合で外す。
#[tokio::test]
async fn chosen_questions_are_confirmed_just_before_sending() {
    with_scratch(|app, migration| async move {
        let provider = Provider::start().await;
        let s = stage(with_chat(config(&app, &migration), &provider)).await;
        let mut chosen = Vec::new();
        for question in ["料金はいくら", "値段を教えて", "極秘の割引", "請求は a@example.test に届く", "退会したい"] {
            chosen.push(Question { key: s.id_of(question).await, text: question.into() });
        }
        s.delete("値段を教えて").await;
        sql(&s, "UPDATE question_log SET asked_at = now() - interval '400 days' WHERE question = '退会したい'").await;
        let confirm = |chosen: Vec<Question>| async {
            let mut tx = workspace_db::begin(&s.server.pool, &s.db).await.unwrap();
            let confirmed = questions::confirm(&mut tx, chosen).await.unwrap();
            tx.commit().await.unwrap();
            confirmed.into_iter().map(|q| q.text).collect::<Vec<_>>()
        };
        assert_eq!(confirm(chosen.clone()).await, ["料金はいくら", "請求は [email] に届く"]);
        sql(&s, "UPDATE question_log_settings SET enabled = false").await;
        assert_eq!(confirm(chosen).await, Vec::<String>::new());
    })
    .await;
}

/// 渡せる質問が1つもなければ、LLM を呼ばずに失敗にする。
#[tokio::test]
async fn an_outline_of_only_refused_questions_is_not_sent() {
    with_scratch(|app, migration| async move {
        let provider = Provider::start().await;
        let s = stage(with_chat(config(&app, &migration), &provider)).await;
        let id = s.id_of("退会したい").await;
        sql(&s, "UPDATE answer_settings SET refuse_words = '{退会}'").await;
        outline(&s, "POST", &id).await;
        s.work().await;
        assert_eq!(outline(&s, "GET", &id).await["state"], "failed");
        assert_eq!(prompts(&provider), Vec::<String>::new());
    })
    .await;
}

/// 構成の確認には、各まとまりの見出しの質問だけを渡す。拒否する語に当てはまる見出しは渡さない。
#[tokio::test]
async fn a_structure_check_gets_the_heading_of_each_group() {
    with_scratch(|app, migration| async move {
        let provider = Provider::start().await;
        *provider.reply.lock().unwrap() = "QUESTION: [1] 月額の説明を足してください。".into();
        let s = stage(with_chat(config(&app, &migration), &provider)).await;
        // まとまらない質問（埋め込みがない）は、それぞれが見出しになる
        s.ask("極秘の予定", None).await;
        let entries = format!("/api/admin/workspaces/{}/entries", s.ws);
        let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "案内です。"}]}]});
        let entry = json!({"contentType": "post", "fields": {"title": "t", "slug": "s", "body": body}}).to_string();
        let res = send(&s.server, "POST", &entries, &s.admin, Some(&entry)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let id = serde_json::from_str::<Value>(&res.body).unwrap()["id"].as_str().unwrap().to_owned();
        let path = format!("{entries}/{id}/assist/structure");
        let res = send(&s.server, "POST", &path, &s.admin, None).await;
        assert_eq!(res.status, 202, "{}", res.body);
        s.work().await;
        let sent = prompts(&provider);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].contains("could not answer:\n[1] 料金はいくら\n[2] 退会したい\n\n"), "{sent:?}");
        let view: Value = serde_json::from_str(&get(&s.server, &path, &s.admin).await.body).unwrap();
        assert_eq!(view["state"], "done", "{view}");
        assert_eq!(view["suggestions"][0]["question"], "料金はいくら", "{view}");
    })
    .await;
}
