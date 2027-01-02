//! 質問ログの管理API（`/api/admin/workspaces/{ws}/question-log`。M4）の結合テスト。
//! 回答から質問ログへの記録と保存期間（INV-LOG-01, 02）は、約束のテスト `tests/invariants/question-log.test.ts` が確かめる。
//! 質問の埋め込みがDBに残らないこと（INV-LOG-03, 04）は、約束のテストがDBを直接見てよい例外に入らないので、ここで確かめる
//! （2026-12-23、持ち主の判断）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::content::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use yomi_server::answer::group_slots;
use yomi_server::answer::log::{self, Outcome, Unanswered};
use yomi_server::config::LlmConfig;
use yomi_server::search::query::QueryEmbedding;
use yomi_server::workspace_db;

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

#[tokio::test]
async fn question_log_api() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(deploy(&server, &token, "blog", &blog_manifest(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        for (email, role) in [("admin@example.test", "admin"), ("editor@example.test", "editor")] {
            create_user(&server.pool, email, false).await;
            add_member(&server, ws, email, role).await;
        }
        // 管理者の操作には多要素認証が要る
        let admin = login(&server, "admin@example.test", PASSWORD).await;
        let (secret, _) = enroll(&server, &admin).await;
        let editor = login(&server, "editor@example.test", PASSWORD).await;
        let settings = format!("/api/admin/workspaces/{ws}/question-log/settings");
        let view = format!("/api/admin/workspaces/{ws}/question-log");
        let db = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let record = |outcome: Outcome, text: Option<&'static str>| {
            let (pool, db) = (&server.pool, &db);
            async move { log::record(pool, db, outcome, "ja", text.map(|masked| Unanswered { masked, embedding: None })).await.unwrap() }
        };
        let put = |s: &Login, body: Value| {
            let (server, settings, s) = (&server, settings.clone(), s.clone());
            async move { send(server, "PUT", &settings, &s, Some(&body.to_string())).await }
        };

        // 既定は無効・90日。設定は管理者だけ
        assert_eq!(parse(&get(&server, &settings, &admin).await), json!({"enabled": false, "retentionDays": 90, "groupSimilarity": 0.7}));
        assert_eq!(get(&server, &settings, &editor).await.status, 403);
        assert_eq!(put(&editor, json!({"enabled": true})).await.status, 403);
        // 無効のあいだは、答えられなかった質問も文を残さない（件数だけ）
        record(Outcome::NoInformation, Some("無効のときの質問")).await;

        // 有効にする（再認証が要る。保存期間は7〜365日）
        expire_reauth(&server.pool, "admin@example.test").await;
        let res = put(&admin, json!({"enabled": true})).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (403, Some("reauth_required")));
        forget_used_steps(&server.pool, "admin@example.test").await;
        let res = send(&server, "POST", "/api/admin/session/reauth", &admin, Some(&format!("{{\"totpCode\":\"{}\"}}", code(&secret, 0)))).await;
        assert_eq!(res.status, 204, "{}", res.body);
        for days in [6, 366] {
            let res = put(&admin, json!({"retentionDays": days})).await;
            assert_eq!((res.status, res.json_str("error").as_deref()), (422, Some("invalid_question_log_settings")), "{days}");
        }
        assert_eq!(parse(&put(&admin, json!({"enabled": true, "retentionDays": 30})).await), json!({"enabled": true, "retentionDays": 30, "groupSimilarity": 0.7}));

        // 答えられなかった質問だけが、同じ質問ごとにまとまって候補になる。答えた質問・エラーは件数だけ
        record(Outcome::NoInformation, Some("ＡＢＣ とは何ですか")).await;
        record(Outcome::NoInformation, Some("abc  とは何ですか")).await;
        record(Outcome::NoInformation, Some("別の質問")).await;
        record(Outcome::Answered, None).await;
        record(Outcome::Error, None).await;

        // 閲覧は重い権限 viewQuestionLog（管理者にも既定では付かない。INV-PERM-02）と再認証が要り、見るたびに監査ログに残る
        assert_eq!(get(&server, &view, &admin).await.status, 403);
        let admin_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM yomi.users WHERE email = 'admin@example.test'")
            .fetch_one(&server.pool)
            .await
            .unwrap();
        let res = send(&server, "PATCH", &format!("/api/admin/workspaces/{ws}/members/{admin_id}"), &admin, Some(&json!({"grants": ["viewQuestionLog"]}).to_string())).await;
        assert!(res.status < 300, "{}", res.body);
        let v = parse(&get(&server, &view, &admin).await);
        // 埋め込みのモデルがないので、意味ではまとめない（まとまりは、どれも候補1つ）
        let candidates: Vec<&Value> = v["groups"].as_array().unwrap().iter().flat_map(|g| g["candidates"].as_array().unwrap()).collect();
        assert_eq!(v["groups"].as_array().unwrap().len(), 2, "{v}");
        assert_eq!(candidates.len(), 2, "{v}");
        assert_eq!(candidates[0]["count"], 2);
        assert_eq!(candidates[0]["question"], "abc  とは何ですか");
        assert_eq!(candidates[1]["question"], "別の質問");
        assert!(!v.to_string().contains("無効のときの質問"));
        let today = &v["daily"][0];
        assert_eq!((today["answered"].as_i64(), today["noInformation"].as_i64(), today["error"].as_i64()), (Some(1), Some(4), Some(1)));
        let viewed: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.audit_log WHERE workspace_id = $1 AND action = 'question_log.viewed'")
            .bind(ws)
            .fetch_one(&server.pool)
            .await
            .unwrap();
        assert_eq!(viewed, 1);

        // 候補を消す（存在しない候補は 404）
        let id = candidates[1]["id"].as_str().unwrap().to_owned();
        let del = |id: String| {
            let (server, admin) = (&server, &admin);
            async move { send(server, "DELETE", &format!("/api/admin/workspaces/{ws}/question-log/candidates/{id}"), admin, None).await.status }
        };
        assert_eq!(del(id.clone()).await, 204);
        assert_eq!(del(id).await, 404);
        assert_eq!(del("not-a-candidate".into()).await, 404);
        assert_eq!(parse(&get(&server, &view, &admin).await)["groups"].as_array().unwrap().len(), 1);

        // 無効にしたら、残っている質問文はすぐに消える
        assert_eq!(parse(&put(&admin, json!({"enabled": false})).await)["enabled"], false);
        let left: i64 = {
            let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
            let n = sqlx::query_scalar("SELECT count(*) FROM question_log").fetch_one(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
            n
        };
        assert_eq!(left, 0);
    })
    .await;
}

/// 質問の文の件数には上限がある。超えても、日ごとの件数は数える（R31）。
#[tokio::test]
async fn question_text_stops_being_stored_at_the_limit() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(deploy(&server, &token, "blog", &blog_manifest(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let db = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
        log::change_settings(&mut tx, &log::SettingsChange { enabled: Some(true), retention_days: None, group_similarity: None }).await.unwrap().unwrap();
        sqlx::query("INSERT INTO question_log (id, key, question, locale) SELECT gen_random_uuid(), 'k', 'q', 'ja' FROM generate_series(1, $1)")
            .bind(log::MAX_ROWS)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let embedding = QueryEmbedding { vector: vec![1.0, 0.0], model: ("mock-embed-2".into(), 2) };
        log::record(&server.pool, &db, log::Outcome::NoInformation, "ja", Some(Unanswered { masked: "もう1件", embedding: Some(&embedding) })).await.unwrap();
        let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM question_log").fetch_one(&mut *tx).await.unwrap();
        let counted: i64 = sqlx::query_scalar("SELECT COALESCE(sum(count), 0)::bigint FROM question_counts").fetch_one(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!((rows, counted), (log::MAX_ROWS, 1));
    })
    .await;
}

/// 質問ログの行（質問文、埋め込み、モデル、次元数）。
type Row = (String, Option<Vec<f32>>, Option<String>, Option<i32>);

/// 質問の埋め込みは、質問ログが有効なワークスペースの答えられなかった質問にだけ残り、質問文と一緒に消える（INV-LOG-03, 04）。
#[tokio::test]
async fn question_embeddings_live_and_die_with_the_question() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(deploy(&server, &token, "blog", &blog_manifest(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let db = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let ask = |masked: &'static str, vector: Option<[f32; 2]>| {
            let (pool, db) = (&server.pool, &db);
            async move {
                let embedding = vector.map(|v| QueryEmbedding { vector: v.to_vec(), model: ("mock-embed-2".into(), 2) });
                let question = Unanswered { masked, embedding: embedding.as_ref() };
                log::record(pool, db, Outcome::NoInformation, "ja", Some(question)).await.unwrap();
            }
        };
        let enable = |enabled: bool| {
            let (pool, db) = (&server.pool, &db);
            async move {
                let mut tx = workspace_db::begin(pool, db).await.unwrap();
                let change = log::SettingsChange { enabled: Some(enabled), retention_days: Some(7), group_similarity: None };
                log::change_settings(&mut tx, &change).await.unwrap().unwrap();
                tx.commit().await.unwrap();
            }
        };
        // 残っている行（古い順）
        let rows = || {
            let (pool, db) = (&server.pool, &db);
            async move {
                let mut tx = workspace_db::begin(pool, db).await.unwrap();
                let rows: Vec<Row> = sqlx::query_as(
                    "SELECT question, embedding, embedding_model, embedding_dimensions FROM question_log ORDER BY asked_at, question",
                )
                .fetch_all(&mut *tx)
                .await
                .unwrap();
                tx.commit().await.unwrap();
                rows
            }
        };
        let kept = |q: &str, v: [f32; 2]| -> Row { (q.into(), Some(v.to_vec()), Some("mock-embed-2".into()), Some(2)) };
        let bare = |q: &str| -> Row { (q.into(), None, None, None) };

        // 無効（既定）のあいだは、埋め込みも残らない（INV-LOG-03）
        ask("無効のときの質問", Some([1.0, 0.0])).await;
        assert_eq!(rows().await, vec![]);

        // 有効にすると、質問文と一緒に残る。埋め込みを作れなかった質問は、文だけが残る
        enable(true).await;
        ask("質問 a", Some([0.6, 0.8])).await;
        ask("質問 b", None).await;
        assert_eq!(rows().await, vec![kept("質問 a", [0.6, 0.8]), bare("質問 b")]);

        // 同じ質問では、いちばん新しい行だけが持つ。新しい行に埋め込みがなければ、前の行のものを残す
        ask("質問 A", Some([0.8, 0.6])).await;
        ask("質問 a", None).await;
        let expected = vec![bare("質問 a"), bare("質問 b"), kept("質問 A", [0.8, 0.6]), bare("質問 a")];
        assert_eq!(rows().await, expected);

        // 候補を消すと、同じ質問の行が埋め込みごと消える
        let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
        let key: String = sqlx::query_scalar("SELECT key FROM question_log WHERE embedding IS NOT NULL").fetch_one(&mut *tx).await.unwrap();
        assert_eq!(log::delete_candidates(&mut tx, &[key]).await.unwrap(), 1);
        tx.commit().await.unwrap();
        assert_eq!(rows().await, vec![bare("質問 b")]);

        // 答えられなかった質問のほかの結果では、渡されても残さない
        let embedding = QueryEmbedding { vector: vec![1.0, 0.0], model: ("mock-embed-2".into(), 2) };
        for outcome in [Outcome::Answered, Outcome::Refused, Outcome::Error] {
            let question = Unanswered { masked: "ほかの結果", embedding: Some(&embedding) };
            log::record(&server.pool, &db, outcome, "ja", Some(question)).await.unwrap();
        }
        assert_eq!(rows().await, vec![bare("質問 b")]);
        ask("質問 b", Some([0.6, 0.8])).await;

        // 保存期間を過ぎた質問は、埋め込みごと消える。期間の内側の質問の埋め込みは残る（INV-LOG-04）
        let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
        sqlx::query("UPDATE question_log SET asked_at = now() - interval '8 days'").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        ask("新しい質問", Some([0.0, 1.0])).await;
        assert_eq!(log::sweep(&server.pool).await.unwrap(), 2);
        assert_eq!(rows().await, vec![kept("新しい質問", [0.0, 1.0])]);

        // 無効にしたら、すぐに埋め込みごと消える。その後の質問の埋め込みも残らない
        enable(false).await;
        assert_eq!(rows().await, vec![]);
        ask("もう一度無効のときの質問", Some([1.0, 0.0])).await;
        assert_eq!(rows().await, vec![]);
    })
    .await;
}

/// 埋め込みのモデルの設定（まとめるときに、今のモデルを知るためだけに使う。接続はしない）。
fn embedding_only() -> LlmConfig {
    LlmConfig {
        base_url: "https://llm.example.test/v1".into(),
        api_key: "test-key".into(),
        embedding_model: "mock-embed-2".into(),
        embedding_dimensions: 2,
        embedding_price_per_million_tokens: None,
        default_workspace_embedding_tokens_per_month: None,
        default_workspace_embedding_tokens_per_day: None,
        chat_model: None,
        vision_model: None,
        chat_input_price_per_million_tokens: None,
        chat_output_price_per_million_tokens: None,
        default_workspace_answer_input_tokens_per_month: None,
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

/// 似た質問は1つのまとまりになり、まとまりの質問をまとめて消せる。近さの基準は、ワークスペースごとに変えられる。
#[tokio::test]
async fn similar_questions_are_grouped() {
    with_scratch(|app, migration| async move {
        let mut config = config(&app, &migration);
        config.llm = Some(embedding_only());
        let server = start(config).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(deploy(&server, &token, "blog", &blog_manifest(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        create_user(&server.pool, "admin@example.test", false).await;
        add_member(&server, ws, "admin@example.test", "admin").await;
        let admin = login(&server, "admin@example.test", PASSWORD).await;
        enroll(&server, &admin).await;
        let admin_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM yomi.users WHERE email = 'admin@example.test'").fetch_one(&server.pool).await.unwrap();
        let res = send(&server, "PATCH", &format!("/api/admin/workspaces/{ws}/members/{admin_id}"), &admin, Some(&json!({"grants": ["viewQuestionLog"]}).to_string())).await;
        assert!(res.status < 300, "{}", res.body);
        let base = format!("/api/admin/workspaces/{ws}/question-log");
        let put = |body: Value| {
            let (server, admin, path) = (&server, &admin, format!("{base}/settings"));
            async move { send(server, "PUT", &path, admin, Some(&body.to_string())).await }
        };
        assert_eq!(put(json!({"enabled": true})).await.status, 200);

        let db = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let ask = |masked: &'static str, locale: &'static str, model: &'static str, degrees: f32| {
            let (pool, db) = (&server.pool, &db);
            async move {
                let r = degrees.to_radians();
                let embedding = QueryEmbedding { vector: vec![r.cos(), r.sin()], model: (model.into(), 2) };
                log::record(pool, db, Outcome::NoInformation, locale, Some(Unanswered { masked, embedding: Some(&embedding) })).await.unwrap();
            }
        };
        // 料金の質問（近い2つ。片方は2回）、解約の質問（遠い）、ほかの言語、前のモデルの質問
        ask("料金は", "ja", "mock-embed-2", 0.0).await;
        ask("いくら", "ja", "mock-embed-2", 30.0).await;
        ask("いくら", "ja", "mock-embed-2", 30.0).await;
        ask("解約は", "ja", "mock-embed-2", 120.0).await;
        ask("price", "en", "mock-embed-2", 0.0).await;
        ask("前のモデル", "ja", "old-embed-2", 0.0).await;

        // まとまりごとの（件数、質問文）
        let groups = || {
            let (server, admin, base) = (&server, &admin, &base);
            async move {
                let v = parse(&get(server, base, admin).await);
                let groups: Vec<(i64, Vec<String>)> = v["groups"].as_array().unwrap().iter().map(|g| {
                    let questions = g["candidates"].as_array().unwrap().iter().map(|c| c["question"].as_str().unwrap().to_owned()).collect();
                    (g["count"].as_i64().unwrap(), questions)
                }).collect();
                (groups, v)
            }
        };
        let expected = |groups: &[(i64, &[&str])]| -> Vec<(i64, Vec<String>)> {
            groups.iter().map(|(n, q)| (*n, q.iter().map(|q| (*q).to_owned()).collect())).collect()
        };
        // ほかの計算がこのワークスペースの枠を使い続けていれば、いつまでも待たせずに断る
        let held = group_slots::SLOTS.acquire(&db).await.ok().unwrap();
        let res = get(&server, &base, &admin).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (503, Some("question_grouping_busy")));
        drop(held);

        // 件数の多いまとまりが先で、まとまりの中も件数の多い質問が先（見出し）。同じ件数なら新しいものが先
        let (found, view) = groups().await;
        assert_eq!(found, expected(&[(3, &["いくら", "料金は"]), (1, &["前のモデル"]), (1, &["price"]), (1, &["解約は"])]));

        // 同じ質問の2つの行が埋め込みを持っていても（まれにある）、質問は1回だけ数え、新しいほうの埋め込みを使う
        let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
        sqlx::query("UPDATE question_log SET embedding = '{0,1}', embedding_model = 'mock-embed-2', embedding_dimensions = 2 WHERE question = 'いくら' AND embedding IS NULL")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(groups().await.0, found);

        // 基準を変えると、すぐに効く。30度（0.866）離れた質問は 0.9 ではまとまらない。null は「まとめない」
        for (similarity, size) in [(json!(0.9), 5), (json!(0.86), 4), (json!(null), 5)] {
            let res = put(json!({"groupSimilarity": similarity})).await;
            assert_eq!((res.status, parse(&res)["groupSimilarity"].clone()), (200, similarity));
            assert_eq!(groups().await.0.len(), size);
        }
        // 書かなければ変わらない。範囲は 0.5〜0.95
        assert_eq!(parse(&put(json!({"retentionDays": 30})).await)["groupSimilarity"], Value::Null);
        for bad in [0.49, 0.96, -1.0] {
            let res = put(json!({"groupSimilarity": bad})).await;
            assert_eq!((res.status, res.json_str("error").as_deref()), (422, Some("invalid_question_log_settings")), "{bad}");
        }
        assert_eq!(put(json!({"groupSimilarity": 0.7})).await.status, 200);

        // まとまりの質問をまとめて消す。ほかの質問は残る
        let ids: Vec<&Value> = view["groups"][0]["candidates"].as_array().unwrap().iter().map(|c| &c["id"]).collect();
        let delete = |ids: Value| {
            let (server, admin, path) = (&server, &admin, format!("{base}/candidates/delete"));
            async move { send(server, "POST", &path, admin, Some(&json!({"ids": ids}).to_string())).await.status }
        };
        // 消した質問の構成案だけが、一緒に消える
        let other = view["groups"][3]["candidates"][0]["id"].clone();
        for id in ids.iter().copied().chain([&other]) {
            let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
            sqlx::query("INSERT INTO assist_tasks (kind, subject, state) VALUES ('outline', $1, 'done')").bind(id.as_str()).execute(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
        }
        // 権限のない人と、再認証していない人は消せない
        let path = format!("{base}/candidates/delete");
        let body = json!({"ids": ids}).to_string();
        assert_eq!(send(&server, "POST", &path, &root, Some(&body)).await.status, 403);
        expire_reauth(&server.pool, "admin@example.test").await;
        assert_eq!(delete(json!(ids)).await, 403);
        sqlx::query("UPDATE yomi.sessions SET authenticated_at = now() WHERE user_id = $1").bind(admin_id).execute(&server.pool).await.unwrap();
        assert_eq!(delete(json!(ids)).await, 204);
        let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
        let outlines: Vec<String> = sqlx::query_scalar("SELECT subject FROM assist_tasks WHERE kind = 'outline'").fetch_all(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(outlines, [other.as_str().unwrap()]);
        assert_eq!(groups().await.0, expected(&[(1, &["前のモデル"]), (1, &["price"]), (1, &["解約は"])]));
        // もうない質問、IDでないもの、空、多すぎるもの
        assert_eq!(delete(json!(ids)).await, 404);
        assert_eq!(delete(json!(["not-a-candidate"])).await, 404);
        assert_eq!(delete(json!([])).await, 404);
        assert_eq!(delete(json!(vec!["0".repeat(64); 1001])).await, 400);
        // 監査ログには、消した質問の数だけを残す
        let details: Vec<String> = sqlx::query_scalar("SELECT details::text FROM yomi.audit_log WHERE workspace_id = $1 AND action = 'question_log.candidate_deleted'")
            .bind(ws)
            .fetch_all(&server.pool)
            .await
            .unwrap();
        assert_eq!(details, [r#"{"questions": 2}"#]);
    })
    .await;
}
