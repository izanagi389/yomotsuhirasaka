//! テンプレートの切り替えの結合テスト（02-schema-and-delivery-api.md「テンプレートの切り替え」、INV-SCH-08・09）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::content::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::workspace_db::{self, WorkspaceDb};

const NODES: &str = r#""body":{"nodes":[{"name":"doc","children":["paragraph"]},{"name":"paragraph","children":["text"],"marks":true},{"name":"text"}],"marks":[{"name":"bold"}],"embedProviders":[]}"#;

fn manifest(types: &str) -> String {
    format!(r#"{{"locales":["ja"],"defaultLocale":"ja",{NODES},"contentTypes":[{types}]}}"#)
}

fn template_a() -> String {
    manifest(
        r#"{"name":"post","urlTemplate":"https://site.example.test/blog/{slug}","listLimit":5,"fields":[
             {"name":"title","type":"text","required":true},{"name":"slug","type":"slug","required":true},
             {"name":"summary","type":"text"},{"name":"body","type":"richtext"}]},
           {"name":"page","urlTemplate":"https://site.example.test/{slug}","listLimit":5,"fields":[
             {"name":"title","type":"text","required":true},{"name":"slug","type":"slug","required":true}]}"#,
    )
}

fn template_b() -> String {
    manifest(
        r#"{"name":"article","urlTemplate":"https://site.example.test/articles/{slug}","listLimit":5,"fields":[
             {"name":"headline","type":"text","required":true},{"name":"slug","type":"slug","required":true},
             {"name":"body","type":"richtext"}]}"#,
    )
}

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

async fn revision(server: &Server, path: &str, s: &Login) -> i64 {
    parse(&get(server, path, s).await)["revision"]
        .as_i64()
        .unwrap()
}

async fn reauth(server: &Server, s: &Login, email: &str, secret: &str) {
    forget_used_steps(&server.pool, email).await;
    let res = send(
        server,
        "POST",
        "/api/admin/session/reauth",
        s,
        Some(&format!("{{\"totpCode\":\"{}\"}}", code(secret, 0))),
    )
    .await;
    assert!(res.status < 300, "{}", res.body);
}

#[tokio::test]
async fn switching_templates_maps_renames_and_rewrites_past_versions() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        create_user(&server.pool, "root@example.test", true).await;
        let root = login(&server, "root@example.test", PASSWORD).await;
        let (secret, _) = enroll(&server, &root).await;
        let res = send(
            &server,
            "POST",
            "/api/admin/me/tokens",
            &root,
            Some(r#"{"name":"deploy","scopes":["deploy"],"workspaceIds":[]}"#),
        )
        .await;
        let token = res.json_str("token").unwrap();
        assert_eq!(deploy(&server, &token, "tpl-a", &template_a(), "").await.status, 200);
        assert_eq!(deploy(&server, &token, "tpl-b", &template_b(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "tpl-a").await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");

        // 記事を2回公開し（過去の版を作る）、固定ページも1件作る
        let res = send(
            &server,
            "POST",
            &entries,
            &root,
            Some(r#"{"contentType":"post","fields":{"title":"TITLE-1","slug":"s1","summary":"SUMMARY-1"}}"#),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);
        let id = parse(&res)["id"].as_str().unwrap().to_owned();
        let path = format!("{entries}/{id}");
        let publish = |rev: i64| json!({"revision": rev, "correction": false}).to_string();
        let rev = revision(&server, &path, &root).await;
        let res = send(&server, "POST", &format!("{path}/publish"), &root, Some(&publish(rev))).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let rev = revision(&server, &path, &root).await;
        let save = json!({"revision": rev, "fields": {"title": "TITLE-2", "summary": "SUMMARY-2"}}).to_string();
        assert_eq!(send(&server, "PUT", &format!("{path}/draft"), &root, Some(&save)).await.status, 200);
        let rev = revision(&server, &path, &root).await;
        let res = send(&server, "POST", &format!("{path}/publish"), &root, Some(&publish(rev))).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let res = send(
            &server,
            "POST",
            &entries,
            &root,
            Some(r#"{"contentType":"page","fields":{"title":"PAGE-1","slug":"about"}}"#),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);
        let page_id: Uuid = parse(&res)["id"].as_str().unwrap().parse().unwrap();
        // 削除した記事（復元できる期間のうち）。切り替えの後も、新しいコンテンツタイプの記事として戻せる
        let res = send(&server, "POST", &entries, &root, Some(r#"{"contentType":"post","fields":{"title":"GONE-1","slug":"gone"}}"#)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let gone = format!("{entries}/{}", parse(&res)["id"].as_str().unwrap());
        assert_eq!(send(&server, "DELETE", &gone, &root, None).await.status, 204);

        // 選べるテンプレート
        let options = parse(&get(&server, &format!("/api/admin/workspaces/{ws}/template-options"), &root).await);
        // 準備で置いた目印のテンプレート（common::server::seed_template）は除いて比べる
        let names: Vec<&str> = options.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).filter(|n| *n != "test-seed").collect();
        assert_eq!(names, vec!["tpl-b"]);
        let all = parse(&get(&server, "/api/admin/templates", &root).await);
        let names: Vec<&str> = all.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).filter(|n| *n != "test-seed").collect();
        assert_eq!(names, vec!["blog", "docs", "news", "tpl-a", "tpl-b"]);
        assert!(all[0]["deployedAt"].is_null() && all[0]["bundled"] == true, "{all}");

        let switch = format!("/api/admin/workspaces/{ws}/template");
        let mapping = r#""mapping":{"contentTypes":{"post":"article"},"fields":{"post.title":"headline"}}"#;

        // 試行: 対応づけと、消えるもの（固定ページと要約）
        let res = send(&server, "POST", &switch, &root, Some(&format!(r#"{{"template":"tpl-b",{mapping},"dryRun":true}}"#))).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let plan = parse(&res)["plan"].clone();
        assert_eq!(plan["destructive"], true, "{plan}");
        assert_eq!(plan["problems"], json!([]));
        assert_eq!(plan["contentTypes"][0]["to"], "article");
        assert_eq!(plan["contentTypes"][1]["to"], Value::Null);
        // 対応づけの誤りは試行でも断る
        let res = send(&server, "POST", &switch, &root, Some(r#"{"template":"tpl-b","mapping":{"contentTypes":{"post":"nope"}},"dryRun":true}"#)).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (422, Some("invalid_mapping")), "{}", res.body);
        // デプロイしていない・今と同じテンプレート
        let res = send(&server, "POST", &switch, &root, Some(r#"{"template":"tpl-none","dryRun":true}"#)).await;
        assert_eq!(res.json_str("error").as_deref(), Some("template_not_deployed"), "{}", res.body);
        let res = send(&server, "POST", &switch, &root, Some(r#"{"template":"tpl-a","dryRun":true}"#)).await;
        assert_eq!(res.json_str("error").as_deref(), Some("same_template"), "{}", res.body);

        // 書き出しと切り替えは再認証が要る
        expire_reauth(&server.pool, "root@example.test").await;
        let export = format!("{switch}/export");
        let res = send(&server, "POST", &export, &root, Some(&format!(r#"{{"template":"tpl-b",{mapping}}}"#))).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (403, Some("reauth_required")), "{}", res.body);
        let res = send(&server, "POST", &switch, &root, Some(&format!(r#"{{"template":"tpl-b",{mapping},"allowDestructive":true}}"#))).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (403, Some("reauth_required")), "{}", res.body);
        reauth(&server, &root, "root@example.test", &secret).await;

        // 消えるデータの書き出し: 下書きと過去の版の要約、固定ページ
        let res = send(&server, "POST", &export, &root, Some(&format!(r#"{{"template":"tpl-b",{mapping}}}"#))).await;
        assert_eq!(res.status, 200, "{}", res.body);
        for marker in ["SUMMARY-1", "SUMMARY-2", "PAGE-1"] {
            assert!(res.body.contains(marker), "{marker}: {}", res.body);
        }
        assert!(!res.body.contains("TITLE-2"), "引き継ぐ値は書き出さない: {}", res.body);

        // 明示的な指定がなければ切り替えない
        let res = send(&server, "POST", &switch, &root, Some(&format!(r#"{{"template":"tpl-b",{mapping}}}"#))).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (409, Some("destructive_change")), "{}", res.body);

        // 個人トークンでは切り替えない（権限を付与された管理者のトークンでも）
        create_user(&server.pool, "admin@example.test", false).await;
        add_member(&server, ws, "admin@example.test", "admin").await;
        sqlx::query("UPDATE yomi.memberships SET grants = ARRAY['switchTemplate'] WHERE workspace_id = $1 AND user_id = (SELECT id FROM yomi.users WHERE email = 'admin@example.test')")
            .bind(ws)
            .execute(&server.pool)
            .await
            .unwrap();
        let admin = login(&server, "admin@example.test", PASSWORD).await;
        enroll(&server, &admin).await;
        let res = send(&server, "POST", "/api/admin/me/tokens", &admin, Some(&format!(r#"{{"name":"rw","scopes":["read","write"],"workspaceIds":["{ws}"]}}"#))).await;
        let rw = res.json_str("token").unwrap_or_else(|| panic!("{}", res.body));
        let res = request(&server, "POST", &switch, &[("Authorization", &format!("Bearer {rw}"))], Some(r#"{"template":"tpl-b","dryRun":true}"#)).await;
        assert!(matches!(res.status, 401 | 403), "{}", res.body);

        let res = send(&server, "POST", &switch, &root, Some(&format!(r#"{{"template":"tpl-b",{mapping},"allowDestructive":true}}"#))).await;
        assert_eq!(res.status, 200, "{}", res.body);

        // 表と列の名前、記事のコンテンツタイプ、過去の版の本文が新しい形になる
        let db = WorkspaceDb::names_for(ws);
        let schema = db.schema.as_str();
        let columns: Vec<String> = sqlx::query_scalar(
            "SELECT column_name::text FROM information_schema.columns WHERE table_schema = $1 AND table_name = 'ct_article' ORDER BY column_name",
        )
        .bind(schema)
        .fetch_all(&server.state.migration)
        .await
        .unwrap();
        assert_eq!(columns, vec!["entry_id", "f_body", "f_headline", "f_slug"]);
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.tables WHERE table_schema = $1 AND table_name LIKE 'ct\\_%' ORDER BY 1",
        )
        .bind(schema)
        .fetch_all(&server.state.migration)
        .await
        .unwrap();
        assert_eq!(tables, vec!["ct_article"]);
        let wdb = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
        let versions: Vec<(i32, String)> =
            sqlx::query_as("SELECT number, fields::text FROM versions WHERE entry_id = $1 ORDER BY number")
                .bind(Uuid::parse_str(&id).unwrap())
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        let versions: Vec<(i32, Value)> = versions.into_iter().map(|(n, f)| (n, serde_json::from_str(&f).unwrap())).collect();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].1["headline"], "TITLE-1");
        assert_eq!(versions[1].1["headline"], "TITLE-2");
        for (_, f) in &versions {
            assert!(f.get("summary").is_none() && f.get("title").is_none(), "{f}");
        }
        let entry = parse(&get(&server, &path, &root).await);
        assert_eq!(entry["contentType"], "article", "{entry}");
        assert_eq!(entry["fields"]["headline"], "TITLE-2", "{entry}");
        assert_eq!(send(&server, "POST", &format!("{gone}/restore"), &root, None).await.status, 204);
        let restored = parse(&get(&server, &gone, &root).await);
        assert_eq!((restored["contentType"].as_str(), restored["fields"]["headline"].as_str()), (Some("article"), Some("GONE-1")), "{restored}");
        let page_deleted: bool =
            sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM entries WHERE id = $1")
                .bind(page_id)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        drop(tx);
        assert!(page_deleted);
        let (template, state): (String, String) =
            sqlx::query_as("SELECT template, schema_state FROM yomi.workspaces WHERE id = $1")
                .bind(ws)
                .fetch_one(&server.pool)
                .await
                .unwrap();
        assert_eq!((template.as_str(), state.as_str()), ("tpl-b", "ok"));
        // 監査ログに残り、管理者に知らせる
        let notify: Vec<bool> = sqlx::query_scalar(
            "SELECT notify FROM yomi.audit_log WHERE workspace_id = $1 AND action = 'template.switched'",
        )
        .bind(ws)
        .fetch_all(&server.pool)
        .await
        .unwrap();
        assert_eq!(notify, vec![true]);

        // 戻す: 必須の「タイトル」を見出しから引き継ぐ。固定ページは増えるだけ
        let res = send(
            &server,
            "POST",
            &switch,
            &root,
            Some(r#"{"template":"tpl-a","mapping":{"contentTypes":{"article":"post"},"fields":{"article.headline":"title"}}}"#),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        let entry = parse(&get(&server, &path, &root).await);
        assert_eq!(entry["fields"]["title"], "TITLE-2", "{entry}");
    })
    .await;
}

/// グループ `faq` の中のフィールドだけが違うテンプレート。
fn template_with_faq(inner: &str) -> String {
    manifest(&format!(
        r#"{{"name":"post","urlTemplate":"https://site.example.test/blog/{{slug}}","listLimit":5,"fields":[
             {{"name":"title","type":"text","required":true}},{{"name":"slug","type":"slug","required":true}},
             {{"name":"faq","type":"group","fields":[{inner}]}}]}}"#
    ))
}

#[tokio::test]
async fn values_lost_inside_a_group_are_listed_and_exported() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        create_user(&server.pool, "root@example.test", true).await;
        let root = login(&server, "root@example.test", PASSWORD).await;
        enroll(&server, &root).await;
        let res = send(&server, "POST", "/api/admin/me/tokens", &root, Some(r#"{"name":"deploy","scopes":["deploy"],"workspaceIds":[]}"#)).await;
        let token = res.json_str("token").unwrap();
        let with_note = template_with_faq(r#"{"name":"q","type":"text"},{"name":"note","type":"text"}"#);
        let without_note = template_with_faq(r#"{"name":"q","type":"text"}"#);
        assert_eq!(deploy(&server, &token, "tpl-note", &with_note, "").await.status, 200);
        assert_eq!(deploy(&server, &token, "tpl-plain", &without_note, "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "tpl-note").await;

        // 公開した版（NOTE-1）と、その後の下書き（NOTE-2）。2件目の質問には、消えるフィールドの値がない
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let fields = json!({"title": "TITLE", "slug": "s1", "faq": [{"q": "KEPT-1", "note": "NOTE-1"}, {"q": "KEPT-2"}]});
        let res = send(&server, "POST", &entries, &root, Some(&json!({"contentType": "post", "fields": fields}).to_string())).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let path = format!("{entries}/{}", parse(&res)["id"].as_str().unwrap());
        let publish = json!({"revision": revision(&server, &path, &root).await, "correction": false}).to_string();
        let res = send(&server, "POST", &format!("{path}/publish"), &root, Some(&publish)).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let save = json!({"revision": revision(&server, &path, &root).await, "fields": {"faq": [{"q": "KEPT-3", "note": "NOTE-2"}]}}).to_string();
        let res = send(&server, "PUT", &format!("{path}/draft"), &root, Some(&save)).await;
        assert_eq!(res.status, 200, "{}", res.body);

        // 試行: 消えるフィールドの名前を、画面で見せられるように返す（INV-SCH-08）
        let switch = format!("/api/admin/workspaces/{ws}/template");
        let res = send(&server, "POST", &switch, &root, Some(r#"{"template":"tpl-plain","dryRun":true}"#)).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let plan = parse(&res)["plan"].clone();
        assert_eq!(plan["destructive"], true, "{plan}");
        let faq = plan["contentTypes"][0]["fields"].as_array().unwrap().iter().find(|f| f["from"] == "faq").unwrap().clone();
        assert_eq!((&faq["to"], &faq["lostInner"]), (&json!("faq"), &json!(["note"])), "{plan}");

        // 書き出し: 下書きと過去の版の消える値だけが、質問の並びのまま入る
        let res = send(&server, "POST", &format!("{switch}/export"), &root, Some(r#"{"template":"tpl-plain"}"#)).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert!(!res.body.contains("KEPT-") && !res.body.contains("TITLE"), "引き継ぐ値は書き出さない: {}", res.body);
        let removed = parse(&res)["removedFields"][0].clone();
        assert_eq!(removed["fields"], json!(["faq.note"]), "{removed}");
        let entry = &removed["entries"][0];
        assert_eq!(entry["draft"]["faq"][0]["note"], "NOTE-2", "{removed}");
        let items = entry["versions"][0]["fields"]["faq"].as_array().unwrap();
        assert_eq!((items.len(), &items[0]["note"], items[1].get("note")), (2, &json!("NOTE-1"), None), "{removed}");

        // 切り替えると、実際に下書きから消える
        let res = send(&server, "POST", &switch, &root, Some(r#"{"template":"tpl-plain","allowDestructive":true}"#)).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let draft = get(&server, &path, &root).await;
        assert!(draft.body.contains("KEPT-3") && !draft.body.contains("NOTE-2"), "{}", draft.body);
        // 過去の版からも、消えるフィールドの値だけが消える（質問の数・並び・id は変わらない）
        let wdb = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
        let version: String = sqlx::query_scalar("SELECT fields::text FROM versions").fetch_one(&mut *tx).await.unwrap();
        drop(tx);
        let version: Value = serde_json::from_str(&version).unwrap();
        let ids: Vec<&Value> = items.iter().map(|item| &item["id"]).collect();
        assert!(ids.iter().all(|id| id.is_string()), "{removed}");
        assert_eq!(version["faq"], json!([{"id": ids[0], "q": "KEPT-1"}, {"id": ids[1], "q": "KEPT-2"}]), "{version}");
    })
    .await;
}

/// 記事を作って公開し、記事のIDを返す。
async fn publish_new(server: &Server, root: &Login, ws: Uuid, fields: Value) -> Uuid {
    let entries = format!("/api/admin/workspaces/{ws}/entries");
    let body = json!({"contentType": "post", "fields": fields}).to_string();
    let res = send(server, "POST", &entries, root, Some(&body)).await;
    assert_eq!(res.status, 201, "{}", res.body);
    let id: Uuid = parse(&res)["id"].as_str().unwrap().parse().unwrap();
    let path = format!("{entries}/{id}");
    let body =
        json!({"revision": revision(server, &path, root).await, "correction": false}).to_string();
    let res = send(
        server,
        "POST",
        &format!("{path}/publish"),
        root,
        Some(&body),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.body);
    id
}

/// 記事の公開中の版の、署名した内容（配信APIの `versionSignature` が返す文字列）。署名がなければ None。
async fn signed_content(server: &Server, ws: Uuid, entry: Uuid) -> Option<String> {
    let wdb = workspace_db::lookup(&server.pool, ws)
        .await
        .unwrap()
        .unwrap();
    let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
    let (key, signature, content): (Option<Uuid>, Option<Vec<u8>>, Option<String>) =
        sqlx::query_as(
            "SELECT v.signing_key_id, v.signature, v.signed_content
         FROM entries e JOIN versions v ON v.id = e.published_version_id WHERE e.id = $1",
        )
        .bind(entry)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        (key.is_some(), signature.is_some()),
        (content.is_some(), content.is_some())
    );
    content
}

/// 切り替えで値が変わった版の署名は消え、裏の処理が新しい値に署名し直す。値の変わらない版の署名は残る
/// （06-corrections-and-freshness.md「改ざんの検知」）。
#[tokio::test]
async fn signatures_do_not_keep_the_values_removed_by_a_switch() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        create_user(&server.pool, "root@example.test", true).await;
        let root = login(&server, "root@example.test", PASSWORD).await;
        enroll(&server, &root).await;
        let res = send(
            &server,
            "POST",
            "/api/admin/me/tokens",
            &root,
            Some(r#"{"name":"deploy","scopes":["deploy"],"workspaceIds":[]}"#),
        )
        .await;
        let token = res.json_str("token").unwrap();
        let with_note =
            template_with_faq(r#"{"name":"q","type":"text"},{"name":"note","type":"text"}"#);
        // グループの中の `note` が消え、`title` が `headline` に変わる切り替え先と、`note` だけが消える切り替え先
        let without_note = template_with_faq(r#"{"name":"q","type":"text"}"#);
        let renamed = without_note.replace(r#""name":"title""#, r#""name":"headline""#);
        for (name, template) in [
            ("tpl-note", &with_note),
            ("tpl-plain", &without_note),
            ("tpl-renamed", &renamed),
        ] {
            assert_eq!(
                deploy(&server, &token, name, template, "").await.status,
                200
            );
        }
        let ws = workspace_with_template(&server, &root, "A", "tpl-note").await;
        let changed = publish_new(
            &server,
            &root,
            ws,
            json!({"title": "TITLE-1", "slug": "s1", "faq": [{"q": "KEPT", "note": "NOTE-1"}]}),
        )
        .await;
        let unchanged = publish_new(
            &server,
            &root,
            ws,
            json!({"title": "TITLE-2", "slug": "s2", "faq": [{"q": "KEPT"}]}),
        )
        .await;
        assert!(
            signed_content(&server, ws, changed)
                .await
                .unwrap()
                .contains("NOTE-1")
        );
        let kept = signed_content(&server, ws, unchanged).await;
        assert!(kept.is_some());

        let switch = format!("/api/admin/workspaces/{ws}/template");
        let res = send(
            &server,
            "POST",
            &switch,
            &root,
            Some(r#"{"template":"tpl-plain","allowDestructive":true}"#),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(signed_content(&server, ws, changed).await, None);
        assert_eq!(signed_content(&server, ws, unchanged).await, kept);

        let sign = || yomi_server::signing_backfill::run_once(&server.pool, &server.state.keys);
        assert_eq!(sign().await.unwrap().signed, 1);
        let again = signed_content(&server, ws, changed).await.unwrap();
        assert!(
            again.contains("KEPT") && !again.contains("NOTE-1"),
            "{again}"
        );

        // フィールドの名前だけが変わる切り替えでも、古い名前の署名を残さない
        let mapping =
            r#"{"template":"tpl-renamed","mapping":{"fields":{"post.title":"headline"}}}"#;
        let res = send(&server, "POST", &switch, &root, Some(mapping)).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(signed_content(&server, ws, unchanged).await, None);
        assert_eq!(sign().await.unwrap().signed, 2);
        let content: Value =
            serde_json::from_str(&signed_content(&server, ws, unchanged).await.unwrap()).unwrap();
        assert_eq!(
            (
                &content["fields"]["headline"],
                content["fields"].get("title")
            ),
            (&json!("TITLE-2"), None),
            "{content}"
        );
    })
    .await;
}

/// 下書きを予約し、予約版を作る。
async fn schedule(server: &Server, root: &Login, path: &str) {
    let at: String = sqlx::query_scalar(
        r#"SELECT to_char((now() + interval '1 hour') AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')"#,
    )
    .fetch_one(&server.pool)
    .await
    .unwrap();
    let body = json!({"revision": revision(server, path, root).await, "publishAt": at}).to_string();
    let res = send(
        server,
        "PUT",
        &format!("{path}/schedule"),
        root,
        Some(&body),
    )
    .await;
    assert!(res.status < 300, "{}", res.body);
}

/// 予約の時刻を過去にして、公開のジョブを動かす。
async fn run_schedules(server: &Server, ws: Uuid) {
    let wdb = workspace_db::lookup(&server.pool, ws)
        .await
        .unwrap()
        .unwrap();
    let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
    sqlx::query(
        "UPDATE schedules SET publish_at = now() - interval '1 minute' WHERE state = 'pending'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sqlx::query("UPDATE yomi.jobs SET run_at = now() WHERE kind = 'scheduled_publish'")
        .execute(&server.pool)
        .await
        .unwrap();
    while yomi_server::worker::run_once(&server.state).await.unwrap() {}
}

/// 予約公開を待っている版も、切り替えで新しい形になる。消える値は書き出しに入り、後で公開しても戻らない。
/// URL と本文の変換結果は、公開のときに新しいテンプレートで計算し直す。引き継がない種類の記事の予約は取り消す。
#[tokio::test]
async fn scheduled_versions_follow_the_new_template() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        create_user(&server.pool, "root@example.test", true).await;
        let root = login(&server, "root@example.test", PASSWORD).await;
        enroll(&server, &root).await;
        let res = send(&server, "POST", "/api/admin/me/tokens", &root, Some(r#"{"name":"deploy","scopes":["deploy"],"workspaceIds":[]}"#)).await;
        let token = res.json_str("token").unwrap();
        let old = manifest(
            r#"{"name":"post","urlTemplate":"https://site.example.test/blog/{slug}","listLimit":5,"fields":[
                 {"name":"title","type":"text","required":true},{"name":"slug","type":"slug","required":true},
                 {"name":"summary","type":"text"},{"name":"body","type":"richtext"},
                 {"name":"faq","type":"group","fields":[{"name":"q","type":"text"},{"name":"note","type":"text"}]}]},
               {"name":"page","urlTemplate":"https://site.example.test/{slug}","listLimit":5,"fields":[
                 {"name":"title","type":"text","required":true},{"name":"slug","type":"slug","required":true}]}"#,
        );
        let new = manifest(
            r#"{"name":"article","urlTemplate":"https://site.example.test/articles/{slug}","listLimit":5,"fields":[
                 {"name":"headline","type":"text","required":true},{"name":"slug","type":"slug","required":true},
                 {"name":"text","type":"richtext"},
                 {"name":"faq","type":"group","fields":[{"name":"q","type":"text"}]}]}"#,
        );
        assert_eq!(deploy(&server, &token, "tpl-old", &old, "").await.status, 200);
        assert_eq!(deploy(&server, &token, "tpl-new", &new, "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "tpl-old").await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");

        let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "BODY-1"}]}]});
        let fields = json!({"title": "TITLE-1", "slug": "s1", "summary": "SUMMARY-1", "body": body, "faq": [{"q": "KEPT-1", "note": "NOTE-1"}]});
        let mut paths = Vec::new();
        for create in [
            json!({"contentType": "post", "fields": fields}),
            json!({"contentType": "page", "fields": {"title": "PAGE-1", "slug": "about"}}),
        ] {
            let res = send(&server, "POST", &entries, &root, Some(&create.to_string())).await;
            assert_eq!(res.status, 201, "{}", res.body);
            let path = format!("{entries}/{}", parse(&res)["id"].as_str().unwrap());
            schedule(&server, &root, &path).await;
            paths.push(path);
        }
        // 予約した後に下書きを変える。消える値は、予約版にだけ残る
        let save = json!({"revision": revision(&server, &paths[0], &root).await, "fields": {"summary": "", "faq": []}}).to_string();
        let res = send(&server, "PUT", &format!("{}/draft", paths[0]), &root, Some(&save)).await;
        assert_eq!(res.status, 200, "{}", res.body);

        let switch = format!("/api/admin/workspaces/{ws}/template");
        let mapping = r#""template":"tpl-new","mapping":{"contentTypes":{"post":"article"},"fields":{"post.title":"headline","post.body":"text"}}"#;
        let res = send(&server, "POST", &format!("{switch}/export"), &root, Some(&format!("{{{mapping}}}"))).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let data = parse(&res);
        let scheduled = &data["removedFields"][0]["entries"][0]["scheduled"];
        assert_eq!((&scheduled["summary"], &scheduled["faq"][0]["note"]), (&json!("SUMMARY-1"), &json!("NOTE-1")), "{data}");
        assert_eq!(data["removedContentTypes"][0]["entries"][0]["scheduled"]["title"], "PAGE-1", "{data}");
        assert!(!res.body.contains("TITLE-1") && !res.body.contains("KEPT-1"), "引き継ぐ値は書き出さない: {}", res.body);

        let res = send(&server, "POST", &switch, &root, Some(&format!(r#"{{{mapping},"allowDestructive":true}}"#))).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let wdb = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
        let rows: Vec<(String, Option<String>, Option<String>)> =
            sqlx::query_as("SELECT state, reason, prepared::text FROM schedules ORDER BY state DESC").fetch_all(&mut *tx).await.unwrap();
        drop(tx);
        assert_eq!((rows[0].0.as_str(), rows[1].0.as_str(), rows[1].1.as_deref()), ("pending", "cancelled", Some("deleted")), "{rows:?}");
        for gone in ["SUMMARY-1", "NOTE-1", "PAGE-1", "/blog/"] {
            assert!(!format!("{rows:?}").contains(gone), "{gone}: {rows:?}");
        }

        run_schedules(&server, ws).await;
        let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
        let (url, fields, rendered, signed): (String, String, String, String) = sqlx::query_as(
            "SELECT e.url, v.fields::text, v.rendered::text, v.signed_content FROM entries e JOIN versions v ON v.id = e.published_version_id",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(url, "https://site.example.test/articles/s1");
        let fields: Value = serde_json::from_str(&fields).unwrap();
        assert_eq!((&fields["headline"], &fields["faq"][0]["q"]), (&json!("TITLE-1"), &json!("KEPT-1")), "{fields}");
        let rendered: Value = serde_json::from_str(&rendered).unwrap();
        assert!(rendered["text"].to_string().contains("BODY-1") && rendered.get("body").is_none(), "{rendered}");
        for gone in ["SUMMARY-1", "NOTE-1"] {
            assert!(!signed.contains(gone) && !fields.to_string().contains(gone), "{gone}: {signed}");
        }
    })
    .await;
}

/// 切り替えでスラッグを引き継がなかった予約版は、空の URL で公開せず、公開できない理由を残す。
#[tokio::test]
async fn a_scheduled_version_without_its_slug_is_not_published() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        create_user(&server.pool, "root@example.test", true).await;
        let root = login(&server, "root@example.test", PASSWORD).await;
        enroll(&server, &root).await;
        let res = send(&server, "POST", "/api/admin/me/tokens", &root, Some(r#"{"name":"deploy","scopes":["deploy"],"workspaceIds":[]}"#)).await;
        let token = res.json_str("token").unwrap();
        let optional_slug = template_a().replace(r#""type":"slug","required":true"#, r#""type":"slug""#);
        assert_eq!(deploy(&server, &token, "tpl-a", &template_a(), "").await.status, 200);
        let res = deploy(&server, &token, "tpl-optional", &optional_slug, "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "tpl-a").await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let res = send(&server, "POST", &entries, &root, Some(r#"{"contentType":"post","fields":{"title":"TITLE-1","slug":"s1"}}"#)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let path = format!("{entries}/{}", parse(&res)["id"].as_str().unwrap());
        schedule(&server, &root, &path).await;
        let body = r#"{"template":"tpl-optional","mapping":{"fields":{"post.slug":null}},"allowDestructive":true}"#;
        let res = send(&server, "POST", &format!("/api/admin/workspaces/{ws}/template"), &root, Some(body)).await;
        assert_eq!(res.status, 200, "{}", res.body);

        run_schedules(&server, ws).await;
        let entry = parse(&get(&server, &path, &root).await);
        assert_eq!(entry["publishedVersionId"], Value::Null, "{entry}");
        let open = parse(&get(&server, &format!("{path}/schedule"), &root).await);
        assert!(open.to_string().contains(r#""lastError":"cannot_publish""#), "{open}");
    })
    .await;
}

/// 切り替えた予約版は、公開のときに新しいテンプレートの公開前のフックを通す。フックには、今の下書きではなく予約した内容を渡す。
#[tokio::test]
async fn a_scheduled_version_passes_the_publish_hook_of_the_new_template() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        create_user(&server.pool, "root@example.test", true).await;
        let root = login(&server, "root@example.test", PASSWORD).await;
        enroll(&server, &root).await;
        let res = send(&server, "POST", "/api/admin/me/tokens", &root, Some(r#"{"name":"deploy","scopes":["deploy"],"workspaceIds":[]}"#)).await;
        let token = res.json_str("token").unwrap();
        let mut hooked: Value = serde_json::from_str(&template_a()).unwrap();
        hooked["contentTypes"][0]["hooks"] = json!({"beforePublish": {"source":
            "export default (input) => ({ errors: input.entry.fields.title === 'BLOCKED' ? [{ field: 'title', message: 'blocked' }] : [] });"}});
        assert_eq!(deploy(&server, &token, "tpl-a", &template_a(), "").await.status, 200);
        let res = deploy(&server, &token, "tpl-hooked", &hooked.to_string(), "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "tpl-a").await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let mut paths = Vec::new();
        // (予約した題名, 予約の後の下書きの題名)
        for (slug, scheduled, draft) in [("s1", "BLOCKED", "ALLOWED"), ("s2", "ALLOWED", "BLOCKED")] {
            let body = json!({"contentType": "post", "fields": {"title": scheduled, "slug": slug}}).to_string();
            let res = send(&server, "POST", &entries, &root, Some(&body)).await;
            assert_eq!(res.status, 201, "{}", res.body);
            let entry = parse(&res);
            let path = format!("{entries}/{}", entry["id"].as_str().unwrap());
            schedule(&server, &root, &path).await;
            let body = json!({"revision": entry["revision"], "fields": {"title": draft, "slug": slug}}).to_string();
            let res = send(&server, "PUT", &format!("{path}/draft"), &root, Some(&body)).await;
            assert_eq!(res.status, 200, "{}", res.body);
            paths.push(path);
        }
        let body = r#"{"template":"tpl-hooked","allowDestructive":true}"#;
        let res = send(&server, "POST", &format!("/api/admin/workspaces/{ws}/template"), &root, Some(body)).await;
        assert_eq!(res.status, 200, "{}", res.body);

        run_schedules(&server, ws).await;
        let blocked = parse(&get(&server, &paths[0], &root).await);
        assert_eq!(blocked["publishedVersionId"], Value::Null, "{blocked}");
        let open = parse(&get(&server, &format!("{}/schedule", paths[0]), &root).await);
        assert!(open.to_string().contains(r#""lastError":"cannot_publish""#), "{open}");
        let allowed = parse(&get(&server, &paths[1], &root).await);
        assert_ne!(allowed["publishedVersionId"], Value::Null, "{allowed}");
    })
    .await;
}

/// 待っているジョブ（検索用データの作り直しなど）を、すべていま動かす。
async fn run_all_jobs(server: &Server) {
    sqlx::query("UPDATE yomi.jobs SET run_at = now()")
        .execute(&server.pool)
        .await
        .unwrap();
    while yomi_server::worker::run_once(&server.state).await.unwrap() {}
}

/// 検索のチャンクのうち、今のスキーマで使えるもの（`search::access`）の文字列。
async fn usable_chunks(server: &Server, ws: Uuid, manifest: &str) -> Vec<String> {
    let wdb = workspace_db::lookup(&server.pool, ws)
        .await
        .unwrap()
        .unwrap();
    let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
    let (types, keys) =
        yomi_server::search::access::current_keys(&serde_json::from_str(manifest).unwrap());
    sqlx::query_scalar(yomi_server::db::trusted(format!(
        "SELECT c.content FROM search_chunks c, entries e WHERE {}",
        yomi_server::search::access::visible(1, 2, 3)
    )))
    .bind(types)
    .bind(keys)
    .bind("ja")
    .fetch_all(&mut *tx)
    .await
    .unwrap()
}

/// 切り替えで消した値は、同じ名前のフィールドが新しいテンプレートにあっても、検索と回答キャッシュから出ない。
#[tokio::test]
async fn search_and_cached_answers_forget_the_values_removed_by_a_switch() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        create_user(&server.pool, "root@example.test", true).await;
        let root = login(&server, "root@example.test", PASSWORD).await;
        enroll(&server, &root).await;
        let res = send(&server, "POST", "/api/admin/me/tokens", &root, Some(r#"{"name":"deploy","scopes":["deploy"],"workspaceIds":[]}"#)).await;
        let token = res.json_str("token").unwrap();
        let template = manifest(
            r#"{"name":"post","urlTemplate":"https://site.example.test/blog/{slug}","listLimit":5,"fields":[
                 {"name":"title","type":"text","required":true,"searchable":true},{"name":"slug","type":"slug","required":true},
                 {"name":"summary","type":"text","searchable":true},{"name":"notes","type":"text"},{"name":"score","type":"number"}]}"#,
        );
        assert_eq!(deploy(&server, &token, "tpl-a", &template, "").await.status, 200);
        assert_eq!(deploy(&server, &token, "tpl-b", &template, "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "tpl-a").await;
        let id = publish_new(&server, &root, ws, json!({"title": "TITLE-1", "slug": "s1", "summary": "SUMMARY-1", "score": 9.940_281_060_685_585})).await;
        run_all_jobs(&server).await;
        let chunks = usable_chunks(&server, ws, &template).await.join("\n");
        assert!(chunks.contains("SUMMARY-1"), "{chunks}");
        let wdb = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
        sqlx::query(
            "INSERT INTO answer_cache (key, text, truncated, sources, expires_at)
             SELECT 'k', 'ANSWER-1', false, jsonb_build_array(jsonb_build_object('entryId', id, 'versionId', published_version_id)), now() + interval '1 day'
             FROM entries WHERE id = $1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let body = r#"{"template":"tpl-b","mapping":{"fields":{"post.summary":null}},"allowDestructive":true}"#;
        let res = send(&server, "POST", &format!("/api/admin/workspaces/{ws}/template"), &root, Some(body)).await;
        assert_eq!(res.status, 200, "{}", res.body);
        // 作り直しのジョブが動く前から出さない
        let chunks = usable_chunks(&server, ws, &template).await.join("\n");
        assert!(!chunks.contains("SUMMARY-1"), "{chunks}");
        let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
        let cached: i64 = sqlx::query_scalar("SELECT count(*) FROM answer_cache").fetch_one(&mut *tx).await.unwrap();
        drop(tx);
        assert_eq!(cached, 0);

        // 作り直した後は、残した値だけで検索できる
        run_all_jobs(&server).await;
        let chunks = usable_chunks(&server, ws, &template).await.join("\n");
        assert!(chunks.contains("TITLE-1") && !chunks.contains("SUMMARY-1"), "{chunks}");

        // 値が消えなくても、検索の対象でないフィールドに引き継いだ値は、検索から出ない（INV-SRC-03）
        publish_new(&server, &root, ws, json!({"title": "TITLE-2", "slug": "s2", "summary": "SUMMARY-2", "notes": "NOTES-2"})).await;
        run_all_jobs(&server).await;
        let body = r#"{"template":"tpl-a","mapping":{"fields":{"post.summary":"notes","post.notes":"summary"}}}"#;
        let res = send(&server, "POST", &format!("/api/admin/workspaces/{ws}/template"), &root, Some(body)).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let chunks = usable_chunks(&server, ws, &template).await.join("\n");
        assert!(!chunks.contains("SUMMARY-2"), "{chunks}");
        run_all_jobs(&server).await;
        let chunks = usable_chunks(&server, ws, &template).await.join("\n");
        assert!(chunks.contains("NOTES-2") && !chunks.contains("SUMMARY-2"), "{chunks}");
    })
    .await;
}

/// 切り替えで消えた種類の記事は中身ごと消え、その種類のあるテンプレートに戻しても復元できない。
#[tokio::test]
async fn entries_of_a_removed_type_cannot_be_restored() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        create_user(&server.pool, "root@example.test", true).await;
        let root = login(&server, "root@example.test", PASSWORD).await;
        enroll(&server, &root).await;
        let res = send(
            &server,
            "POST",
            "/api/admin/me/tokens",
            &root,
            Some(r#"{"name":"deploy","scopes":["deploy"],"workspaceIds":[]}"#),
        )
        .await;
        let token = res.json_str("token").unwrap();
        assert_eq!(
            deploy(&server, &token, "tpl-a", &template_a(), "")
                .await
                .status,
            200
        );
        assert_eq!(
            deploy(&server, &token, "tpl-b", &template_b(), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&server, &root, "A", "tpl-a").await;
        let id = publish_new(
            &server,
            &root,
            ws,
            json!({"title": "TITLE-1", "slug": "s1"}),
        )
        .await;

        let wdb = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
        sqlx::query(
            "INSERT INTO review_requests (id, entry_id, requested_by, requested_revision, state, comment, closed_at)
             VALUES (gen_random_uuid(), $1, gen_random_uuid(), 1, 'rejected', 'COMMENT', now())",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let switch = format!("/api/admin/workspaces/{ws}/template");
        for template in ["tpl-b", "tpl-a"] {
            let body = json!({"template": template, "allowDestructive": true}).to_string();
            let res = send(&server, "POST", &switch, &root, Some(&body)).await;
            assert_eq!(res.status, 200, "{}", res.body);
        }
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let res = send(&server, "POST", &format!("{entries}/{id}/restore"), &root, None).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (409, Some("restore_period_over")));
        let deleted = get(&server, &format!("/api/admin/workspaces/{ws}/deleted-entries"), &root).await;
        assert_eq!(deleted.status, 200, "{}", deleted.body);
        assert!(!deleted.body.contains(&id.to_string()), "{}", deleted.body);
        let mut tx = workspace_db::begin(&server.pool, &wdb).await.unwrap();
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM versions WHERE entry_id = $1 AND url IS NOT NULL").bind(id).fetch_one(&mut *tx).await.unwrap();
        let contents: i64 = sqlx::query_scalar("SELECT count(*) FROM versions WHERE num_nonnulls(fields, rendered, signed_content) > 0").fetch_one(&mut *tx).await.unwrap();
        let reviews: i64 = sqlx::query_scalar("SELECT count(*) FROM review_requests").fetch_one(&mut *tx).await.unwrap();
        assert_eq!((kept, contents, reviews), (1, 0, 0));
    })
    .await;
}
