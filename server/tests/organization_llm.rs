//! 組織の LLM の接続設定の上書き（`/api/admin/organizations/{org}/llm`）の結合テスト（本物のPostgreSQL。
//! 10-llm-and-budget.md「接続設定の単位」の「組織」、2026-12-13 の持ち主の判断）。
//! 組織のキーがほかの組織の呼び出しに使われないこと（INV-ORG-11）は、約束のテスト
//! `tests/invariants/llm-override.test.ts` も、本物の呼び出しで確かめる。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::organizations::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::config::{
    AllowedEmbeddingModel, AllowedEndpoint, Config, LlmConfig, NextEmbeddingConfig,
};
use yomi_server::keys::KeyRing;
use yomi_server::llm_settings::Owner;
use yomi_server::search::switch;
use yomi_server::{rekey, workspace_db, workspace_llm};

const ORG_SECRET: &str = "sk-ORGANIZATION-SECRET-0001";
const WS_SECRET: &str = "sk-WORKSPACE-SECRET-0001";
const INSTANCE_KEY: &str = "instance-key";

fn llm() -> LlmConfig {
    let endpoint = |name: &str| AllowedEndpoint {
        name: name.into(),
        base_url: format!("https://{name}.example.test/v1"),
    };
    let embedding = |model: &str, dimensions| AllowedEmbeddingModel {
        model: model.into(),
        dimensions,
        embedding_price_per_million_tokens: None,
    };
    LlmConfig {
        base_url: "https://llm.example.test/v1".into(),
        api_key: INSTANCE_KEY.into(),
        embedding_model: "m".into(),
        embedding_dimensions: 8,
        embedding_price_per_million_tokens: None,
        default_workspace_embedding_tokens_per_month: None,
        default_workspace_embedding_tokens_per_day: None,
        chat_model: Some("instance-chat".into()),
        vision_model: None,
        chat_input_price_per_million_tokens: Some(1.0),
        chat_output_price_per_million_tokens: Some(2.0),
        default_workspace_answer_input_tokens_per_month: None,
        default_workspace_answer_input_tokens_per_day: None,
        default_workspace_answer_output_tokens_per_month: None,
        default_workspace_answer_output_tokens_per_day: None,
        default_workspace_assist_input_tokens_per_month: None,
        default_workspace_assist_input_tokens_per_day: None,
        default_workspace_assist_output_tokens_per_month: None,
        default_workspace_assist_output_tokens_per_day: None,
        next_embedding: None,
        allowed_endpoints: vec![endpoint("primary"), endpoint("secondary")],
        callable_embeddings: Vec::new(),
        allowed_embedding_models: vec![embedding("ws-embed", 16), embedding("org-embed", 32)],
    }
}

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

fn error(res: &Resp) -> (u16, Option<String>) {
    (res.status, res.json_str("error"))
}

async fn put(server: &Server, s: &Login, path: &str, body: &Value) -> Resp {
    send(server, "PUT", path, s, Some(&body.to_string())).await
}

#[track_caller]
fn assert_ok(res: &Resp) {
    assert!(res.status < 300, "{} {}", res.status, res.body);
}

/// 組織と、その管理者（多要素認証を設定済み）と、ワークスペースを1つ作る。
async fn organization(server: &Server, root: &Login, slug: &str) -> (Uuid, Login, Uuid) {
    let org = create_org(server, root, slug, "{}").await;
    let (id, admin) = join_org(server, root, org, &format!("{slug}@example.test")).await;
    let path = format!("/api/admin/organizations/{org}/admins/{id}");
    assert_ok(&send(server, "PUT", &path, root, None).await);
    let res = create_ws_in(server, root, org, &format!("{slug} blog")).await;
    assert_ok(&res);
    (org, admin, res.json_str("id").unwrap().parse().unwrap())
}

async fn allow_organization(server: &Server, root: &Login, org: Uuid, allow: bool) -> Resp {
    let body = json!({ "llmOverride": allow }).to_string();
    let path = format!("/api/admin/organizations/{org}");
    send(server, "PATCH", &path, root, Some(&body)).await
}

async fn allow_workspace(server: &Server, root: &Login, ws: Uuid) {
    let path = format!("/api/admin/workspaces/{ws}/limits");
    assert_ok(&put(server, root, &path, &json!({ "llmOverride": true })).await);
}

/// 呼び出しに使う接続先の名前・キー・チャットのモデル・単価。
type Effective = (String, String, Option<String>, (Option<f64>, Option<f64>));

async fn effective(server: &Server, cfg: &Config, ws: Uuid) -> Effective {
    let (c, endpoint) = workspace_llm::effective(&server.pool, &server.state.keys, cfg, ws)
        .await
        .unwrap()
        .unwrap();
    let prices = (
        c.chat_input_price_per_million_tokens,
        c.chat_output_price_per_million_tokens,
    );
    (endpoint, c.api_key, c.chat_model, prices)
}

fn expected(
    endpoint: &str,
    key: &str,
    model: &str,
    prices: (Option<f64>, Option<f64>),
) -> Effective {
    (endpoint.into(), key.into(), Some(model.into()), prices)
}

async fn count(server: &Server, sql: &'static str, id: Uuid) -> i64 {
    sqlx::query_scalar(sql)
        .bind(id)
        .fetch_one(&server.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn organization_settings_reach_only_its_own_workspaces() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.llm = Some(llm());
        let server = start(cfg.clone()).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (own, own_admin, ws) = organization(&server, &root, "own").await;
        let (_, other_admin, other_ws) = organization(&server, &root, "other").await;
        let path = format!("/api/admin/organizations/{own}/llm");
        let valid = json!({"endpoint": "primary", "apiKey": ORG_SECRET, "chatModel": "org-chat", "chatInputPrice": 3});
        let instance = expected("", INSTANCE_KEY, "instance-chat", (Some(1.0), Some(2.0)));

        // 既定は許さない。許可を決めるのはサーバー管理者だけ
        assert_eq!(parse(&get(&server, &path, &own_admin).await)["allowed"], false);
        assert_eq!(error(&put(&server, &own_admin, &path, &valid).await), (403, Some("llm_override_not_allowed".into())));
        assert_eq!(allow_organization(&server, &own_admin, own, true).await.status, 403);
        let res = allow_organization(&server, &root, own, true).await;
        assert_ok(&res);
        assert_eq!(parse(&res)["llmOverride"], true);

        // 許可の一覧にない接続先、キーのない接続先、許可の一覧にない埋め込みのモデルは断る
        for (body, code) in [
            (json!({"endpoint": "gone", "apiKey": ORG_SECRET}), "unknown_llm_endpoint"),
            (json!({"endpoint": "primary"}), "invalid_llm_settings"),
            (json!({"chatModel": "m", "apiKey": ORG_SECRET}), "invalid_llm_settings"),
            (json!({"chatModel": "m", "embeddingModel": "other"}), "unknown_embedding_model"),
            (json!({}), "invalid_llm_settings"),
        ] {
            assert_eq!(error(&put(&server, &own_admin, &path, &body).await), (422, Some(code.into())), "{body}");
        }
        // 再認証が古ければ断る
        expire_reauth(&server.pool, "own@example.test").await;
        assert_eq!(error(&put(&server, &own_admin, &path, &valid).await).1.as_deref(), Some("reauth_required"));
        let res = put(&server, &root, &path, &valid).await;
        assert_ok(&res);
        assert!(!res.body.contains(ORG_SECRET), "{}", res.body);
        // 保存してあるキーを、別の接続先に送らない
        assert_eq!(error(&put(&server, &root, &path, &json!({"endpoint": "secondary"})).await), (422, Some("invalid_llm_settings".into())));
        let v = parse(&get(&server, &path, &own_admin).await);
        assert_eq!((v["settings"]["endpoint"].as_str(), v["settings"]["apiKeySet"].as_bool()), (Some("primary"), Some(true)));

        // 設定をやめる操作と禁止の操作にも、再認証が要る
        let forbid = format!("{path}/workspace-overrides");
        let res = send(&server, "DELETE", &path, &own_admin, None).await;
        assert_eq!(error(&res).1.as_deref(), Some("reauth_required"));
        let res = put(&server, &own_admin, &forbid, &json!({"forbidden": true})).await;
        assert_eq!(error(&res).1.as_deref(), Some("reauth_required"));

        // ほかの組織の管理者には、ない組織と同じ応答
        for method in ["GET", "PUT", "DELETE"] {
            let body = (method == "PUT").then(|| valid.to_string());
            let res = send(&server, method, &path, &other_admin, body.as_deref()).await;
            assert_eq!(res.status, 404, "{method}: {}", res.body);
        }
        assert_eq!(put(&server, &other_admin, &forbid, &json!({"forbidden": true})).await.status, 404);

        // 効くのは、自分の組織のワークスペースだけ
        assert_eq!(effective(&server, &cfg, ws).await, expected("primary", ORG_SECRET, "org-chat", (Some(3.0), None)));
        assert_eq!(effective(&server, &cfg, other_ws).await, instance);

        // ワークスペースからは、接続先とモデルの名前だけが見える（キーについては何も見えない）
        let v = parse(&get(&server, &format!("/api/admin/workspaces/{ws}/llm"), &root).await);
        assert_eq!(v["inherited"], json!({"source": "organization", "endpoint": "primary", "chatModel": "org-chat", "visionModel": null, "embeddingModel": null}));
        assert_eq!(v["settings"], Value::Null);
        let v = parse(&get(&server, &format!("/api/admin/workspaces/{other_ws}/llm"), &root).await);
        assert_eq!(v["inherited"], json!({"source": "instance"}));

        // 監査ログには、変えた項目の名前だけが残る
        let details: String = sqlx::query_scalar(
            "SELECT details::text FROM yomi.audit_log WHERE organization_id = $1 AND action = 'organization.llm_changed'",
        )
        .bind(own)
        .fetch_one(&server.pool)
        .await
        .unwrap();
        assert!(details.contains("apiKey") && !details.contains(ORG_SECRET), "{details}");

        // モデル名だけにすると、キーは消え、インスタンスの接続先とキーで、選んだモデルを呼ぶ
        let res = put(&server, &root, &path, &json!({"chatModel": "org-model-only"})).await;
        assert_ok(&res);
        assert_eq!(parse(&res)["settings"]["apiKeySet"], false);
        assert_eq!(parse(&res)["settings"]["apiKeyUpdatedAt"], Value::Null);
        // 接続先だけを戻しても、前のキーは復活しない（入れ直す）
        assert_eq!(error(&put(&server, &root, &path, &json!({"endpoint": "primary"})).await), (422, Some("invalid_llm_settings".into())));
        assert_eq!(effective(&server, &cfg, ws).await, expected("", INSTANCE_KEY, "org-model-only", (None, None)));

        // 許可の一覧から消えた接続先は使わず、インスタンスの設定で動く
        assert_ok(&put(&server, &root, &path, &valid).await);
        let mut narrowed = cfg.clone();
        narrowed.llm.as_mut().unwrap().allowed_endpoints.remove(0);
        assert_eq!(effective(&server, &narrowed, ws).await, instance);

        // 許可を取り消したら、設定はキーごと消える。もう一度許しても戻らない
        assert_ok(&allow_organization(&server, &root, own, false).await);
        assert_eq!(count(&server, "SELECT count(*) FROM yomi.organization_llm WHERE organization_id = $1", own).await, 0);
        assert_ok(&allow_organization(&server, &root, own, true).await);
        assert_eq!(effective(&server, &cfg, ws).await, instance);

        // 自分でやめることもできる
        assert_ok(&put(&server, &root, &path, &valid).await);
        assert_eq!(send(&server, "DELETE", &path, &root, None).await.status, 204);
        assert_eq!(effective(&server, &cfg, ws).await, instance);
    })
    .await;
}

#[tokio::test]
async fn workspaces_override_the_organization_unless_it_forbids_them() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.llm = Some(llm());
        let server = start(cfg.clone()).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (org, admin, ws) = organization(&server, &root, "own").await;
        let (_, _, other_ws) = organization(&server, &root, "other").await;
        let org_path = format!("/api/admin/organizations/{org}/llm");
        let ws_path = format!("/api/admin/workspaces/{ws}/llm");
        let other_path = format!("/api/admin/workspaces/{other_ws}/llm");
        let own_key = json!({"endpoint": "secondary", "apiKey": WS_SECRET});
        assert_ok(&allow_organization(&server, &root, org, true).await);
        let organization_settings = json!({"endpoint": "primary", "apiKey": ORG_SECRET, "chatModel": "org-chat", "chatInputPrice": 3});
        assert_ok(&put(&server, &admin, &org_path, &organization_settings).await);

        // 組織の許可は、ワークスペースの許可を兼ねない
        assert_eq!(error(&put(&server, &root, &ws_path, &own_key).await), (403, Some("llm_override_not_allowed".into())));
        allow_workspace(&server, &root, ws).await;
        allow_workspace(&server, &root, other_ws).await;
        assert_ok(&put(&server, &root, &other_path, &own_key).await);

        // モデル名だけの上書き: 組織の接続先とキーで、ワークスペースのモデルを呼ぶ。単価は組織のものを使わない
        assert_ok(&put(&server, &root, &ws_path, &json!({"chatModel": "ws-chat"})).await);
        assert_eq!(effective(&server, &cfg, ws).await, expected("primary", ORG_SECRET, "ws-chat", (None, None)));
        // 埋め込みのモデルだけを選んでも、組織の接続先とキーで作る
        assert_ok(&put(&server, &root, &ws_path, &json!({"embeddingModel": "ws-embed"})).await);
        let setup = workspace_llm::embedding(&server.pool, &server.state.keys, &cfg, ws).await.unwrap().unwrap();
        let next = setup.llm.next().unwrap();
        assert_eq!((next.base_url.as_str(), next.api_key.as_str()), ("https://primary.example.test/v1", ORG_SECRET));
        // 接続先も選んだら、接続先とキーはワークスペースの組。決めていないモデルは組織から引き継ぐ
        assert_ok(&put(&server, &root, &ws_path, &own_key).await);
        assert_eq!(effective(&server, &cfg, ws).await, expected("secondary", WS_SECRET, "org-chat", (None, None)));

        // ワークスペースの接続先が許可の一覧から消えたら、組織の設定で動く
        let mut narrowed = cfg.clone();
        narrowed.llm.as_mut().unwrap().allowed_endpoints.pop();
        assert_eq!(effective(&server, &narrowed, ws).await, expected("primary", ORG_SECRET, "org-chat", (Some(3.0), None)));

        // 組織の許可を取り消しても、ワークスペースの上書きは残る
        assert_ok(&allow_organization(&server, &root, org, false).await);
        assert_eq!(effective(&server, &cfg, ws).await, expected("secondary", WS_SECRET, "instance-chat", (None, None)));
        assert_ok(&allow_organization(&server, &root, org, true).await);
        assert_ok(&put(&server, &admin, &org_path, &organization_settings).await);

        // 組織の管理者が禁止すると、組織のワークスペースの上書きだけが、キーごと消える
        let forbid = format!("{org_path}/workspace-overrides");
        let res = put(&server, &admin, &forbid, &json!({"forbidden": true})).await;
        assert_ok(&res);
        assert_eq!(parse(&res)["workspaceOverridesForbidden"], true);
        let left = "SELECT count(*) FROM yomi.workspace_llm WHERE workspace_id = $1";
        assert_eq!((count(&server, left, ws).await, count(&server, left, other_ws).await), (0, 1));
        assert_eq!(effective(&server, &cfg, ws).await, expected("primary", ORG_SECRET, "org-chat", (Some(3.0), None)));
        assert_eq!(effective(&server, &cfg, other_ws).await.1, WS_SECRET);
        let removed = "SELECT count(*) FROM yomi.audit_log WHERE workspace_id = $1 AND action = 'llm.override_removed'";
        assert_eq!(count(&server, removed, ws).await, 1);

        // 禁止の間は、サーバー管理者が許していても上書きできない
        let v = parse(&get(&server, &ws_path, &root).await);
        assert_eq!((v["allowed"].as_bool(), v["forbiddenByOrganization"].as_bool()), (Some(true), Some(true)));
        assert_eq!(error(&put(&server, &root, &ws_path, &own_key).await), (403, Some("llm_override_forbidden_by_organization".into())));
        // 禁止をやめたら、入れ直せる（消した上書きは戻らない）
        assert_ok(&put(&server, &admin, &forbid, &json!({"forbidden": false})).await);
        assert_eq!(count(&server, left, ws).await, 0);
        assert_ok(&put(&server, &root, &ws_path, &own_key).await);
    })
    .await;
}

#[tokio::test]
async fn organization_keys_are_reencrypted_when_the_encryption_key_rotates() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let org = yomi_server::organizations::default_id(&server.pool).await.unwrap();
        let aad = Owner::Organization(org).key_aad();
        let file = yomi_server::keys::generate_key_file();
        let before = KeyRing::parse(&file).unwrap();
        sqlx::query(
            "INSERT INTO yomi.organization_llm (organization_id, endpoint, api_key, api_key_updated_at)
             VALUES ($1, 'primary', $2, now())",
        )
        .bind(org)
        .bind(before.encrypt(ORG_SECRET.as_bytes(), &aad).unwrap())
        .execute(&server.pool)
        .await
        .unwrap();

        let (rotated, version) = yomi_server::keys::with_new_key(&file).unwrap();
        let after = KeyRing::parse(&rotated).unwrap();
        let outcome = rekey::reencrypt_all(&server.pool, &after).await.unwrap();
        assert_eq!((outcome.reencrypted, outcome.failed), (1, 0));
        let in_use = rekey::versions_in_use(&server.pool).await.unwrap();
        assert_eq!(in_use.into_iter().collect::<Vec<_>>(), vec![(version, 1)]);
        let sealed: Vec<u8> =
            sqlx::query_scalar("SELECT api_key FROM yomi.organization_llm WHERE organization_id = $1")
                .bind(org)
                .fetch_one(&server.pool)
                .await
                .unwrap();
        assert_eq!(after.decrypt(&sealed, &aad).unwrap(), ORG_SECRET.as_bytes());

        // キーのない行（モデル名だけの上書き）は、数えず、失敗にもしない
        sqlx::query(
            "UPDATE yomi.organization_llm SET endpoint = NULL, api_key = NULL, api_key_updated_at = NULL, chat_model = 'm'",
        )
        .execute(&server.pool)
        .await
        .unwrap();
        let outcome = rekey::reencrypt_all(&server.pool, &after).await.unwrap();
        assert_eq!((outcome.reencrypted, outcome.failed), (0, 0));
        assert!(rekey::versions_in_use(&server.pool).await.unwrap().is_empty());
    })
    .await;
}

/// 許可の取り消し・禁止の途中に届いた保存は、終わるのを待ってから断る（消したはずのキーを残さない）。
#[tokio::test]
async fn saving_waits_for_a_concurrent_revocation() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.llm = Some(llm());
        let server = start(cfg).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (org, _, ws) = organization(&server, &root, "own").await;
        assert_ok(&allow_organization(&server, &root, org, true).await);
        allow_workspace(&server, &root, ws).await;
        let body = json!({"endpoint": "primary", "apiKey": ORG_SECRET});
        for (revoke, path, code) in [
            (
                "UPDATE yomi.organizations SET workspace_llm_forbidden = true WHERE id = $1",
                format!("/api/admin/workspaces/{ws}/llm"),
                "llm_override_forbidden_by_organization",
            ),
            (
                "UPDATE yomi.organizations SET llm_override = false WHERE id = $1",
                format!("/api/admin/organizations/{org}/llm"),
                "llm_override_not_allowed",
            ),
        ] {
            let mut tx = server.pool.begin().await.unwrap();
            sqlx::query(revoke)
                .bind(org)
                .execute(&mut *tx)
                .await
                .unwrap();
            let save = put(&server, &root, &path, &body);
            tokio::pin!(save);
            let waited =
                tokio::time::timeout(std::time::Duration::from_millis(500), &mut save).await;
            assert!(
                waited.is_err(),
                "{path}: the save did not wait for the revocation"
            );
            tx.commit().await.unwrap();
            assert_eq!(error(&save.await), (403, Some(code.into())));
        }
        for table in ["workspace_llm", "organization_llm"] {
            let table = yomi_server::db::Ident::new(table).unwrap();
            let left: i64 =
                sqlx::query_scalar(yomi_server::sql!("SELECT count(*) FROM yomi.{table}"))
                    .fetch_one(&server.pool)
                    .await
                    .unwrap();
            assert_eq!(left, 0);
        }
    })
    .await;
}

/// 検索に使うモデルと、その接続先とキー（呼べなければ None）。
async fn serving(server: &Server, cfg: &Config, ws: Uuid) -> Option<(String, String, String)> {
    let setup = workspace_llm::embedding(&server.pool, &server.state.keys, cfg, ws)
        .await
        .unwrap()
        .unwrap();
    let db = workspace_db::lookup(&server.pool, ws)
        .await
        .unwrap()
        .unwrap();
    let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
    let c = switch::serving(Some(&setup.llm), &mut tx).await.unwrap()?;
    Some((c.embedding_model, c.base_url, c.api_key))
}

/// 埋め込みがそろって、切り替わったことにする（埋め込みのジョブが最後に行うこと）。
async fn complete_switch(server: &Server, ws: Uuid, model: &str, dimensions: u32) {
    let db = workspace_db::lookup(&server.pool, ws)
        .await
        .unwrap()
        .unwrap();
    let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
    switch::begin_with(&mut tx, &(model.into(), dimensions))
        .await
        .unwrap();
    sqlx::query("UPDATE search_models SET active_model = $1, active_dimensions = $2")
        .bind(model)
        .bind(i32::try_from(dimensions).unwrap())
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// まとめての切り替えの応答の、1つのワークスペースの行（状態・今のモデル・切り替え先・開始の対象か・自分で選んでいるか）。
fn row(view: &Value, ws: Uuid) -> (String, String, String, bool, bool) {
    let all = view["workspaces"].as_array().unwrap();
    let w = all
        .iter()
        .find(|w| w["workspaceId"] == ws.to_string())
        .unwrap();
    let text = |k: &str| w[k].as_str().unwrap().to_owned();
    (
        text("state"),
        text("activeModel"),
        text("desiredModel"),
        w["willStart"].as_bool().unwrap(),
        w["ownModel"].as_bool().unwrap(),
    )
}

fn expected_row(
    state: &str,
    active: &str,
    desired: &str,
    start: bool,
    own: bool,
) -> (String, String, String, bool, bool) {
    (state.into(), active.into(), desired.into(), start, own)
}

#[tokio::test]
async fn organization_admins_switch_the_embedding_model_of_all_workspaces_at_once() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.llm = Some(llm());
        let server = start(cfg.clone()).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (org, admin, ws) = organization(&server, &root, "own").await;
        let (_, other_admin, other_ws) = organization(&server, &root, "other").await;
        let own_model = create_ws_in(&server, &root, org, "own model").await.json_str("id").unwrap().parse().unwrap();
        let path = format!("/api/admin/organizations/{org}/llm");
        let start_path = format!("{path}/embedding-switch");
        let settings = |model: Value| json!({"endpoint": "primary", "apiKey": ORG_SECRET, "embeddingModel": model});
        assert_ok(&allow_organization(&server, &root, org, true).await);
        allow_workspace(&server, &root, own_model).await;
        assert_ok(&put(&server, &root, &format!("/api/admin/workspaces/{own_model}/llm"), &json!({"embeddingModel": "ws-embed"})).await);

        // 選んだだけでは切り替わらない。自分でモデルを選んだワークスペースは対象外で、合計にも入らない
        let res = put(&server, &admin, &path, &settings(json!("org-embed"))).await;
        assert_ok(&res);
        assert_eq!(parse(&res)["embeddingModels"], json!(["ws-embed", "org-embed"]));
        let v = parse(&get(&server, &start_path, &admin).await);
        assert_eq!(v["total"]["workspaces"], 1);
        assert_eq!(v["workspaces"].as_array().unwrap().len(), 2, "{v}");
        assert_eq!(row(&v, ws), expected_row("notStarted", "m", "org-embed", true, false));
        assert_eq!(row(&v, own_model), expected_row("notStarted", "m", "ws-embed", false, true));

        // ワークスペースの側からは、組織のモデルへの切り替えを始められない（サーバー管理者でも、組織の操作で始める）
        let res = send(&server, "POST", &format!("/api/admin/workspaces/{ws}/llm/embedding-switch"), &root, None).await;
        assert_eq!(error(&res), (403, Some("embedding_switch_organization_admin".into())));
        // ほかの組織の管理者には、ない組織と同じ応答。開始には再認証が要る
        for method in ["GET", "POST"] {
            assert_eq!(send(&server, method, &start_path, &other_admin, None).await.status, 404, "{method}");
        }
        expire_reauth(&server.pool, "own@example.test").await;
        assert_eq!(error(&send(&server, "POST", &start_path, &admin, None).await).1.as_deref(), Some("reauth_required"));

        // まとめて開始する。そろうまでは前のモデルで検索し、もう始めるものはない
        let res = send(&server, "POST", &start_path, &root, None).await;
        assert_ok(&res);
        assert_eq!(row(&parse(&res), ws), expected_row("inProgress", "m", "org-embed", false, false));
        assert_eq!(row(&parse(&res), own_model).0, "notStarted");
        assert_eq!(error(&send(&server, "POST", &start_path, &root, None).await), (409, Some("no_embedding_switch".into())));
        assert_eq!(serving(&server, &cfg, ws).await.unwrap().0, "m");
        for (sql, id) in [
            ("SELECT count(*) FROM yomi.audit_log WHERE organization_id = $1 AND action = 'organization.embedding_switch_started'", org),
            ("SELECT count(*) FROM yomi.audit_log WHERE workspace_id = $1 AND action = 'embedding_switch.started'", ws),
        ] {
            assert_eq!(count(&server, sql, id).await, 1, "{sql}");
        }

        // そろったら、組織の接続先とキーで呼ぶ。ワークスペースが自分の接続先だけを決めていても変わらない
        complete_switch(&server, ws, "org-embed", 32).await;
        let organization_connection = ("org-embed".to_owned(), "https://primary.example.test/v1".to_owned(), ORG_SECRET.to_owned());
        assert_eq!(serving(&server, &cfg, ws).await.as_ref(), Some(&organization_connection));
        allow_workspace(&server, &root, ws).await;
        assert_ok(&put(&server, &root, &format!("/api/admin/workspaces/{ws}/llm"), &json!({"endpoint": "secondary", "apiKey": WS_SECRET})).await);
        assert_eq!(serving(&server, &cfg, ws).await.as_ref(), Some(&organization_connection));

        // 後から作ったワークスペースは、最初から組織のモデルを使う。ほかの組織には効かない
        let new: Uuid = create_ws_in(&server, &root, org, "new").await.json_str("id").unwrap().parse().unwrap();
        assert_eq!(row(&parse(&get(&server, &start_path, &root).await), new), expected_row("switched", "org-embed", "org-embed", false, false));
        assert_eq!(serving(&server, &cfg, other_ws).await.unwrap().0, "m");

        // モデルを変えても外しても、切り替えを始めてそろうまでは、前のモデルで検索を続ける
        assert_ok(&put(&server, &root, &path, &settings(json!("ws-embed"))).await);
        assert_eq!(row(&parse(&get(&server, &start_path, &root).await), new), expected_row("notStarted", "org-embed", "ws-embed", true, false));
        assert_eq!(serving(&server, &cfg, new).await.as_ref(), Some(&organization_connection));
        assert_ok(&put(&server, &root, &path, &settings(Value::Null)).await);
        assert_eq!(serving(&server, &cfg, new).await.as_ref(), Some(&organization_connection));
        let res = send(&server, "POST", &start_path, &root, None).await;
        assert_ok(&res);
        assert_eq!(row(&parse(&res), new), expected_row("inProgress", "org-embed", "m", false, false));

        // 接続先を変えたら、前のモデルを新しい接続先には求めない（そのモデルがあるとは限らない）
        assert_ok(&put(&server, &root, &path, &json!({"endpoint": "secondary", "apiKey": ORG_SECRET})).await);
        assert_eq!(serving(&server, &cfg, new).await, None);
    })
    .await;
}

/// 開始の認め方と、選び方を変えたときに検索が止まらないこと（08-search-and-related.md「モデルの変更」）。
#[tokio::test]
async fn changing_the_choice_keeps_searching_and_needs_a_new_start() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.llm = Some(llm());
        let server = start(cfg.clone()).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let (org, _, ws) = organization(&server, &root, "own").await;
        let path = format!("/api/admin/organizations/{org}/llm");
        let ws_path = format!("/api/admin/workspaces/{ws}/llm");
        let start_path = format!("{path}/embedding-switch");
        let choose = |model: Value| json!({ "embeddingModel": model });
        assert_ok(&allow_organization(&server, &root, org, true).await);
        allow_workspace(&server, &root, ws).await;

        // 開始した後に外して、選び直したら、もう一度開始が要る
        assert_ok(&put(&server, &root, &path, &choose(json!("org-embed"))).await);
        assert_ok(&send(&server, "POST", &start_path, &root, None).await);
        assert_ok(&put(&server, &root, &path, &choose(Value::Null)).await);
        assert_ok(&put(&server, &root, &path, &choose(json!("org-embed"))).await);
        assert_eq!(row(&parse(&get(&server, &start_path, &root).await), ws), expected_row("notStarted", "m", "org-embed", true, false));

        // 切り替えが済んだ後に、ワークスペースが自分のモデルを選んでも・外しても、組織のモデルで検索を続ける
        complete_switch(&server, ws, "org-embed", 32).await;
        assert_ok(&put(&server, &root, &ws_path, &choose(json!("ws-embed"))).await);
        assert_eq!(serving(&server, &cfg, ws).await.unwrap().0, "org-embed");
        assert_eq!(row(&parse(&get(&server, &start_path, &root).await), ws).0, "notStarted");
        assert_ok(&put(&server, &root, &ws_path, &choose(Value::Null)).await);
        assert_eq!(serving(&server, &cfg, ws).await.unwrap().0, "org-embed");

        // モデルだけの上書きから、モデルを外せる。前のモデルで検索を続ける
        assert_ok(&put(&server, &root, &path, &choose(Value::Null)).await);
        assert_eq!(serving(&server, &cfg, ws).await.unwrap().0, "org-embed");
        // サーバー管理者が前に始めたインスタンスの切り替えは、組織が外したことによる作り直しの承認にはならない
        let user_id: Uuid = sqlx::query_scalar("SELECT id FROM yomi.users LIMIT 1").fetch_one(&server.pool).await.unwrap();
        switch::start(&server.pool, &("m".into(), 8), user_id).await.unwrap();
        assert_eq!(row(&parse(&get(&server, &start_path, &root).await), ws), expected_row("notStarted", "org-embed", "m", true, false));

        // インスタンスの切り替え先で検索しているワークスペースも、組織がモデルを選んだだけでは止まらない
        let mut with_next = cfg.clone();
        with_next.llm.as_mut().unwrap().next_embedding = Some(NextEmbeddingConfig {
            model: "next-embed".into(),
            dimensions: 64,
            base_url: None,
            api_key: None,
            embedding_price_per_million_tokens: None,
        });
        complete_switch(&server, ws, "next-embed", 64).await;
        assert_ok(&put(&server, &root, &path, &json!({"endpoint": "primary", "apiKey": ORG_SECRET, "embeddingModel": "org-embed"})).await);
        let instance = ("next-embed".to_owned(), "https://llm.example.test/v1".to_owned(), INSTANCE_KEY.to_owned());
        assert_eq!(serving(&server, &with_next, ws).await, Some(instance));
    })
    .await;
}
