//! 公開の終了の予約の結合テスト（03-content-and-editing.md「公開の終了の予約」）。約束そのもの（INV-PUB-07）は
//! tests/invariants/scheduled-unpublish.test.ts。ここでは、約束のテストでは作れない「日時を過ぎたが、ジョブがまだ動いていない」
//! 状態を作り、読む場所のそれぞれが自分で照合することと、予約の取り消し・やり直し・通知の細部を確かめる。
//!
//! 環境変数 `YOMI_TEST_PG_BIGM_URL`（キーワード検索を使うもの）・`YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use std::collections::BTreeMap;

use common::content::*;
use common::server::*;
use common::{with_scratch, with_scratch_at};
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::answer::{Source, cache};
use yomi_server::content::{corrections, entries, freshness, redirects, translations};
use yomi_server::delivery::needs::Needs;
use yomi_server::delivery::{ai, data, sitemap};
use yomi_server::schema::manifest::Manifest;
use yomi_server::search::{access, related};
use yomi_server::worker;
use yomi_server::workspace_db::{self, WorkspaceDb};

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

fn error(res: &Resp) -> (u16, Option<String>) {
    (res.status, res.json_str("error"))
}

/// いまから `hours` 時間後の日時（RFC 3339）。
async fn hours_from_now(server: &Server, hours: i32) -> String {
    sqlx::query_scalar(
        r#"SELECT to_char((now() + make_interval(hours => $1)) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')"#,
    )
    .bind(hours)
    .fetch_one(&server.pool)
    .await
    .unwrap()
}

/// ワークスペースのテストの足場（編集者の操作と、DBの状態をずらすこと）。
struct Site {
    server: Server,
    root: Login,
    editor: Login,
    ws: Uuid,
    db: WorkspaceDb,
    entries: String,
}

impl Site {
    async fn new(server: Server, manifest: &str) -> Site {
        let (root, token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &token, "blog", manifest, "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        create_user(&server.pool, "editor@example.test", false).await;
        add_member(&server, ws, "editor@example.test", "editor").await;
        let editor = login(&server, "editor@example.test", PASSWORD).await;
        let db = workspace_db::lookup(&server.pool, ws)
            .await
            .unwrap()
            .unwrap();
        Site {
            server,
            root,
            editor,
            ws,
            db,
            entries: format!("/api/admin/workspaces/{ws}/entries"),
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Resp {
        let body = body.map(|b| b.to_string());
        let path = format!("{}/{path}", self.entries);
        send(&self.server, method, &path, &self.editor, body.as_deref()).await
    }

    /// 呼び出し、状態コードを確かめる。
    async fn ok(&self, method: &str, path: &str, body: Option<Value>, status: u16) -> Resp {
        let res = self.call(method, path, body).await;
        assert_eq!(res.status, status, "{method} {path}: {}", res.body);
        res
    }

    /// 記事を作る。(記事のID, 翻訳グループのID)
    async fn create(&self, slug: &str, text: &str, related: &[Uuid]) -> (Uuid, Uuid) {
        let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]});
        let fields = json!({"title": slug, "slug": slug, "body": body, "related": related});
        let create = json!({"contentType": "post", "fields": fields}).to_string();
        let res = send(
            &self.server,
            "POST",
            &self.entries,
            &self.editor,
            Some(&create),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);
        let v = parse(&res);
        (id_of(&v["id"]), id_of(&v["translationGroupId"]))
    }

    async fn publish(&self, id: Uuid, revision: i64) -> Value {
        parse(
            &self
                .ok(
                    "POST",
                    &format!("{id}/publish"),
                    Some(json!({"revision": revision})),
                    200,
                )
                .await,
        )
    }

    async fn end_in(&self, id: Uuid, hours: i32, status: u16) -> Resp {
        let at = hours_from_now(&self.server, hours).await;
        self.ok(
            "PUT",
            &format!("{id}/unpublish-schedule"),
            Some(json!({"unpublishAt": at})),
            status,
        )
        .await
    }

    async fn unpublish_at(&self, id: Uuid) -> Value {
        parse(&self.ok("GET", &id.to_string(), None, 200).await)["unpublishAt"].clone()
    }

    /// 終了の日時を過去にずらす（ジョブは動かさない）。
    async fn end_passed(&self, id: Uuid) {
        self.sql(
            "UPDATE entries SET unpublish_at = now() - interval '1 second' WHERE id = $1 AND unpublish_at IS NOT NULL",
            id,
        )
        .await;
    }

    async fn sql(&self, query: &'static str, id: Uuid) {
        let mut tx = workspace_db::begin(&self.server.pool, &self.db)
            .await
            .unwrap();
        let done = sqlx::query(query).bind(id).execute(&mut *tx).await.unwrap();
        assert_eq!(done.rows_affected(), 1, "{query}");
        tx.commit().await.unwrap();
    }

    /// 待っている予約のジョブを、いま実行できるようにして、すべてのジョブを動かす。
    async fn run_jobs(&self) {
        sqlx::query("UPDATE yomi.jobs SET run_at = now() WHERE kind IN ('scheduled_publish', 'scheduled_unpublish')")
            .execute(&self.server.pool)
            .await
            .unwrap();
        while worker::run_once(&self.server.state).await.unwrap() {}
    }

    /// 記事の監査ログの操作（古い順）。
    async fn audit(&self, id: Uuid) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT action FROM yomi.audit_log WHERE workspace_id = $1 AND $2::uuid::text = ANY(target_ids) ORDER BY created_at",
        )
        .bind(self.ws)
        .bind(id)
        .fetch_all(&self.server.pool)
        .await
        .unwrap()
    }

    /// 記事のWebhookのイベント（古い順）。
    async fn events(&self, id: Uuid) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT event_type FROM yomi.webhook_deliveries WHERE entry_id = $1 ORDER BY created_at",
        )
        .bind(id)
        .fetch_all(&self.server.pool)
        .await
        .unwrap()
    }

    /// 公開中か（管理APIの詳細で）。
    async fn published(&self, id: Uuid) -> bool {
        !parse(&self.ok("GET", &id.to_string(), None, 200).await)["publishedVersionId"].is_null()
    }
}

fn id_of(v: &Value) -> Uuid {
    v.as_str().unwrap().parse().unwrap()
}

/// 対象の記事（日本語）が、読む場所のそれぞれに出るか。
#[allow(clippy::too_many_arguments)]
async fn surfaces(
    site: &Site,
    manifest: &Manifest,
    target: (Uuid, Uuid),
    en: Uuid,
    other: Uuid,
    version: Uuid,
    graphql: &(String, String, String),
) -> BTreeMap<&'static str, bool> {
    let (id, group) = target;
    let url = "https://site.example.test/ja/blog/target";
    let mut seen = BTreeMap::new();
    let mut tx = workspace_db::begin(&site.server.pool, &site.db)
        .await
        .unwrap();
    let has = |list: Vec<data::Entry>| list.iter().any(|e| e.id == id);

    let entry = data::by_id(&mut tx, "post", id, &Needs::ALL).await.unwrap();
    seen.insert("IDで1件", entry.is_some());
    let found = data::by_url(&mut tx, url, &Needs::ALL).await.unwrap();
    seen.insert("URLで1件（Markdown版）", found.is_some());
    let found = data::by_slug(&mut tx, "post", "slug", "target", "ja", &Needs::ALL).await;
    seen.insert("スラッグで1件", found.unwrap().is_some());
    // 絞り込みの型は公開していないので、名前を書けない
    #[allow(clippy::default_trait_access)]
    let list = {
        let page = data::Page {
            limit: 50,
            offset: 0,
        };
        data::list(
            &mut tx,
            "post",
            "ja",
            &Default::default(),
            page,
            &Needs::NOTHING,
        )
        .await
    };
    seen.insert("一覧", has(list.unwrap()));
    let list = data::alternates(&mut tx, group, en).await.unwrap();
    seen.insert("他の言語", list.iter().any(|a| a.id == id));
    let list = data::resolve_groups(&mut tx, "post", "ja", &[group], &Needs::NOTHING).await;
    seen.insert("参照", has(list.unwrap()));
    let list = data::by_ids(&mut tx, &[id], &Needs::NOTHING).await.unwrap();
    seen.insert("IDの一覧", has(list));
    let feed = corrections::feed(&mut tx, manifest, "ja", 50, 0)
        .await
        .unwrap();
    seen.insert("訂正フィード", feed.iter().any(|f| f.entry_id == id));
    let rules = redirects::list(&mut tx).await.unwrap();
    assert!(
        rules.iter().all(|r| r.status != 410),
        "終わった記事を「消えた」にした"
    );
    let to_target = |r: &redirects::Rule| r.to.as_deref() == Some(url);
    seen.insert("リダイレクト", rules.iter().any(to_target));
    let items = ai::catalog(&mut tx, manifest, "ja", 50, 0).await.unwrap();
    seen.insert("目録", items.iter().any(|i| i.entry_id == id));
    let urls = ai::training_opt_outs(&mut tx).await.unwrap();
    seen.insert("学習の拒否の一覧", urls.iter().any(|u| u == url));
    let map = sitemap::list(&mut tx, manifest, 50, None).await.unwrap();
    seen.insert("サイトマップ", map.iter().any(|e| e.entry_id == id));
    let en_links = map.iter().filter(|e| e.entry_id == en);
    seen.insert(
        "サイトマップの他の言語",
        en_links.flat_map(|e| &e.alternates).any(|a| a.id == id),
    );
    // 関連記事: 固定と候補の両方に入れてある
    let picked = related::pick(&mut tx, other, 10).await.unwrap();
    seen.insert("関連記事", picked.iter().any(|p| p.entry_id == id));
    // 検索と回答の共通の照合（ベクトル検索も、この条件に埋め込みの条件を足すだけ）
    let (types, keys) = access::current_keys(manifest);
    let chunks: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM search_chunks c, entries e WHERE {} AND e.id = $4",
        access::visible(1, 2, 3)
    )))
    .bind(types)
    .bind(keys)
    .bind("ja")
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    seen.insert("検索の共通の照合", chunks > 0);
    // 回答のキャッシュ: 対象を出典にした回答を保存してから引く（見せられなければ捨てられる）
    let source = Source {
        citation: 1,
        entry_id: id,
        locale: "ja".into(),
        url: None,
        anchor: None,
        breadcrumb: Vec::new(),
        version_id: version,
        last_reviewed_at: None,
        review_expired: false,
    };
    cache::store(&mut tx, b"question", "答え [1]", false, &[source], &[])
        .await
        .unwrap();
    let hit = cache::lookup(&mut tx, manifest, b"question", "ja").await;
    seen.insert("回答のキャッシュ", hit.unwrap().is_some());
    // 管理画面: 一覧・翻訳・期限切れの一覧でも、公開中として扱わない
    let list = entries::list(&mut tx, manifest).await.unwrap();
    let row = list.iter().find(|s| s.id == id).unwrap();
    seen.insert("管理画面の一覧", row.published);
    let info = translations::info(&mut tx, en).await.unwrap().unwrap();
    let member = info.members.iter().find(|m| m.entry_id == id).unwrap();
    seen.insert("翻訳の一覧", member.published);
    let list = freshness::expired(&mut tx, manifest).await.unwrap();
    seen.insert(
        "確認期限が切れた記事",
        list.iter().any(|e| e.entry_id == id),
    );
    tx.rollback().await.unwrap();

    // 配信API: キーワード検索と、参照での絞り込み（参照先が公開中でなければ一致しない）
    let (key, search, filter) = graphql;
    for (name, query, variables, expected) in [
        (
            "キーワード検索",
            search,
            json!({"text": "期間限定のお知らせ"}),
            id,
        ),
        ("参照での絞り込み", filter, json!({}), other),
    ] {
        let res = request(
            &site.server,
            "POST",
            &format!("/ws/{}/graphql", site.ws),
            &[("Authorization", &format!("Bearer {key}"))],
            Some(&json!({"id": query, "variables": variables}).to_string()),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert!(parse(&res).get("errors").is_none(), "{}", res.body);
        seen.insert(name, res.body.contains(&expected.to_string()));
    }
    seen
}

#[tokio::test]
async fn every_reader_checks_the_end_before_the_job_runs() {
    with_scratch_at("YOMI_TEST_PG_BIGM_URL", &["pg_bigm"], |app, migration| async move {
        let manifest_json = blog_manifest()
            .replace(
                r#""listLimit": 5,"#,
                r#""listLimit": 50, "review": {"intervalDays": 1}, "aiMarkdown": {"title": "title", "fields": ["body"]},"#,
            )
            .replace(
                r#"{"name": "body", "type": "richtext"}"#,
                r#"{"name": "body", "type": "richtext", "searchable": true}"#,
            );
        let manifest: Manifest = serde_json::from_str(&manifest_json).unwrap();
        let site = Site::new(start(config(&app, &migration)).await, &manifest_json).await;

        // 対象: URLを一度変え、訂正として公開し、英語の翻訳を持ち、別の記事から参照・固定・候補にされた記事
        let (id, group) = site.create("before", "期間限定のお知らせ", &[]).await;
        site.publish(id, 1).await;
        site.ok("PUT", &format!("{id}/draft"), Some(json!({"revision": 1, "fields": {"slug": "target"}})), 200).await;
        site.publish(id, 2).await;
        let res = send(&site.server, "POST", &format!("{}/{id}/publish", site.entries), &site.editor, Some(&json!({"revision": 2, "correction": true}).to_string())).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let version = id_of(&parse(&res)["versionId"]);
        let en = id_of(&parse(&site.ok("POST", &format!("{id}/translations"), Some(json!({"locale": "en"})), 201).await)["id"]);
        site.publish(en, 1).await;
        let (other, _) = site.create("other", "ほかの記事", &[group]).await;
        site.publish(other, 1).await;
        let res = send(&site.server, "PATCH", &format!("{}/{id}/publish-settings", site.entries), &site.root, Some("{\"optOutOfAiTraining\":true}")).await;
        assert_eq!(res.status, 200, "{}", res.body);
        site.run_jobs().await;
        site.sql("UPDATE entries SET last_verified_at = now() - interval '2 days' WHERE id = $1", id).await;
        let mut tx = workspace_db::begin(&site.server.pool, &site.db).await.unwrap();
        sqlx::query("INSERT INTO related_settings (entry_id, pinned) VALUES ($1, ARRAY[$2])")
            .bind(other).bind(group).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO related_entries (entry_id, candidates, scores) VALUES ($1, ARRAY[$2], ARRAY[0.9]::real[])
                     ON CONFLICT (entry_id) DO UPDATE SET candidates = EXCLUDED.candidates, scores = EXCLUDED.scores")
            .bind(other).bind(id).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();

        let key = |scope: &'static str| {
            let site = &site;
            async move {
                let res = send(&site.server, "POST", &format!("/api/admin/workspaces/{}/api-keys", site.ws), &site.root, Some(&json!({"scopes": [scope]}).to_string())).await;
                assert_eq!(res.status, 201, "{}", res.body);
                res.json_str("key").unwrap()
            }
        };
        let (read, reg) = (key("read").await, key("register").await);
        let register = |query: String| {
            let (site, reg) = (&site, &reg);
            async move {
                let res = request(&site.server, "POST", &format!("/ws/{}/graphql/queries", site.ws), &[("Authorization", &format!("Bearer {reg}"))], Some(&json!({"query": query}).to_string())).await;
                assert_eq!(res.status, 201, "{}", res.body);
                res.json_str("id").unwrap()
            }
        };
        let graphql = (
            read,
            register("query($text: String!) { search(text: $text, locale: \"ja\", first: 50, mode: KEYWORD) { hits { entryId } } }".to_owned()).await,
            register(format!("{{ postList(locale: \"ja\", where: {{related: {{contains: \"{group}\"}}}}) {{ id }} }}")).await,
        );
        let look = || surfaces(&site, &manifest, (id, group), en, other, version, &graphql);

        // 終える前は、どこにも出る（予約しても変わらない）
        site.end_in(id, 1, 204).await;
        let hidden: Vec<&str> = look().await.into_iter().filter(|(_, seen)| !seen).map(|(n, _)| n).collect();
        assert!(hidden.is_empty(), "終える前の記事が出ない: {hidden:?}");

        // 日時を過ぎたら、ジョブが動いていなくても、どこにも出ない
        site.end_passed(id).await;
        let seen: Vec<&str> = look().await.into_iter().filter(|(_, seen)| *seen).map(|(n, _)| n).collect();
        assert!(seen.is_empty(), "終えた記事が出た: {seen:?}");
        // 公開の確認でも、公開中ではない
        let check = parse(&site.ok("GET", &format!("{id}/publish-check"), None, 200).await);
        assert_eq!(check["published"], false);

        // 索引づけのジョブが先に動いても、終えた記事の本文を埋め込みに回さない
        yomi_server::search::index::schedule(&site.server.pool, &site.server.state.keys, site.ws, 0.0).await.unwrap();
        while worker::run_once(&site.server.state).await.unwrap() {}
        let mut tx = workspace_db::begin(&site.server.pool, &site.db).await.unwrap();
        let chunks: i64 = sqlx::query_scalar("SELECT count(*) FROM search_chunks WHERE entry_id = $1").bind(id).fetch_one(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(chunks, 0);

        // 英語の翻訳が終わったら、英語の質問に日本語の記事を使ってよい（翻訳がない記事と同じ）
        site.ok("POST", &format!("{id}/publish"), Some(json!({"revision": 2})), 200).await;
        let untranslated = || async {
            let mut tx = workspace_db::begin(&site.server.pool, &site.db).await.unwrap();
            let sql = format!("SELECT {} FROM entries e WHERE e.id = $1", access::untranslated(2));
            let out: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(id).bind("en").fetch_one(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
            out
        };
        assert!(!untranslated().await);
        site.end_in(en, 1, 204).await;
        assert!(!untranslated().await);
        site.end_passed(en).await;
        assert!(untranslated().await);
    })
    .await;
}

#[tokio::test]
async fn scheduling_cancelling_and_finishing() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.egress.workspace_internal_destination_exceptions = vec!["127.0.0.1".to_owned()];
        let site = Site::new(start(cfg).await, &blog_manifest()).await;
        // 宛先には誰もいない（送ろうとした記録だけを見る）
        let hooks = format!("/api/admin/workspaces/{}/webhooks", site.ws);
        let res = send(&site.server, "POST", &hooks, &site.root, Some("{\"url\":\"http://127.0.0.1:9/\"}")).await;
        assert_eq!(res.status, 201, "{}", res.body);
        create_user(&site.server.pool, "author@example.test", false).await;
        add_member(&site.server, site.ws, "author@example.test", "author").await;
        let author = login(&site.server, "author@example.test", PASSWORD).await;

        // --- 予約できる記事・日時・人 ---
        let (id, _) = site.create("a", "本文", &[]).await;
        let res = site.end_in(id, 1, 409).await;
        assert_eq!(error(&res).1.as_deref(), Some("nothing_to_unpublish"), "公開していない記事");
        site.end_in(Uuid::new_v4(), 1, 404).await;
        site.publish(id, 1).await;
        let path = format!("{id}/unpublish-schedule");
        let past_and_far = [hours_from_now(&site.server, -1).await, hours_from_now(&site.server, 24 * 366 * 5 + 1).await];
        for bad in ["tomorrow", "2027-02-30T00:00:00Z", &past_and_far[0], &past_and_far[1]] {
            let res = site.call("PUT", &path, Some(json!({"unpublishAt": bad}))).await;
            assert_eq!(error(&res), (422, Some("invalid_unpublish_at".into())), "{bad}");
        }
        let soon = hours_from_now(&site.server, 1).await;
        let body = json!({"unpublishAt": soon}).to_string();
        let full = format!("{}/{path}", site.entries);
        assert_eq!(send(&site.server, "PUT", &full, &author, Some(&body)).await.status, 403);
        assert_eq!(send(&site.server, "DELETE", &full, &author, None).await.status, 403);
        site.ok("PUT", &path, Some(json!({"unpublishAt": soon})), 204).await;
        assert_eq!(site.unpublish_at(id).await, json!(soon));
        let list = parse(&get(&site.server, &site.entries, &site.editor).await);
        assert_eq!(list[0]["unpublishAt"], json!(soon));

        // --- 公開し直しても残り、公開と同じ操作で変更・取り消しができる。前の予約のジョブは何もしない ---
        site.publish(id, 1).await;
        assert_eq!(site.unpublish_at(id).await, json!(soon));
        let res = send(&site.server, "POST", &format!("{}/{id}/publish", site.entries), &site.editor, Some("{\"revision\":1,\"correction\":true}")).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(site.unpublish_at(id).await, json!(soon), "訂正で消えた");
        let later = hours_from_now(&site.server, 5).await;
        site.ok("POST", &format!("{id}/publish"), Some(json!({"revision": 1, "unpublishAt": later})), 200).await;
        assert_eq!(site.unpublish_at(id).await, json!(later));
        site.run_jobs().await;
        assert!(site.published(id).await, "変える前の予約で非公開になった");
        site.ok("POST", &format!("{id}/publish"), Some(json!({"revision": 1, "unpublishAt": null})), 200).await;
        assert_eq!(site.unpublish_at(id).await, Value::Null);
        let res = site.call("DELETE", &path, None).await;
        assert_eq!(error(&res), (409, Some("no_unpublish_schedule".into())));
        let actions = site.audit(id).await;
        let of = |name: &str| actions.iter().filter(|a| *a == name).count();
        assert_eq!((of("entry.unpublish_scheduled"), of("entry.unpublish_schedule_cancelled")), (2, 1));

        // --- 非公開・削除で取り消す。後から公開しても終わらない ---
        site.end_in(id, 1, 204).await;
        site.ok("POST", &format!("{id}/unpublish"), None, 204).await;
        assert_eq!(site.unpublish_at(id).await, Value::Null);
        assert_eq!(site.audit(id).await.last().map(String::as_str), Some("entry.unpublish_schedule_cancelled"));
        site.publish(id, 1).await;
        site.run_jobs().await;
        assert!(site.published(id).await);
        site.end_in(id, 1, 204).await;
        site.ok("DELETE", &id.to_string(), None, 204).await;
        site.ok("POST", &format!("{id}/restore"), None, 204).await;
        assert_eq!(site.unpublish_at(id).await, Value::Null);

        // --- 日時を過ぎたら、ジョブが非公開にし、手での非公開と同じ Webhook を1回だけ送る ---
        let (id, _) = site.create("b", "本文", &[]).await;
        site.publish(id, 1).await;
        site.end_in(id, 1, 204).await;
        site.end_passed(id).await;
        assert!(!site.published(id).await);
        assert_eq!(site.unpublish_at(id).await, Value::Null, "過ぎた予約は見せない");
        // 過ぎた予約は取り消せず、置き換えられない（終わった記事がまた見えるため）
        let path = format!("{id}/unpublish-schedule");
        assert_eq!(site.call("DELETE", &path, None).await.status, 409);
        site.end_in(id, 1, 409).await;
        site.run_jobs().await;
        site.run_jobs().await;
        assert_eq!(site.events(id).await, ["entry.published", "entry.unpublished"]);
        site.sql("SELECT id FROM entries WHERE id = $1 AND published_version_id IS NULL AND unpublish_at IS NULL", id).await;

        // --- ジョブの前に手で非公開にしても、Webhook を送る ---
        site.publish(id, 1).await;
        site.end_in(id, 1, 204).await;
        site.end_passed(id).await;
        site.ok("POST", &format!("{id}/unpublish"), None, 204).await;
        site.run_jobs().await;
        assert_eq!(site.events(id).await, ["entry.published", "entry.unpublished", "entry.published", "entry.unpublished"]);

        // --- ジョブの前に公開し直したら、新しい公開として扱い、取り下げない ---
        site.publish(id, 1).await;
        site.end_in(id, 1, 204).await;
        site.end_passed(id).await;
        site.publish(id, 1).await;
        site.run_jobs().await;
        assert!(site.published(id).await, "新しい公開を取り下げた");
        assert_eq!(site.events(id).await.last().map(String::as_str), Some("entry.published"));
    })
    .await;
}

#[tokio::test]
async fn ending_and_scheduled_publication_together() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.egress.workspace_internal_destination_exceptions = vec!["127.0.0.1".to_owned()];
        let site = Site::new(start(cfg).await, &blog_manifest()).await;
        let hooks = format!("/api/admin/workspaces/{}/webhooks", site.ws);
        let res = send(&site.server, "POST", &hooks, &site.root, Some("{\"url\":\"http://127.0.0.1:9/\"}")).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let schedule = |id: Uuid, publish: i32, end: Option<i32>| {
            let site = &site;
            async move {
                let mut body = json!({"revision": 1, "publishAt": hours_from_now(&site.server, publish).await});
                if let Some(end) = end {
                    body["unpublishAt"] = json!(hours_from_now(&site.server, end).await);
                }
                site.call("PUT", &format!("{id}/schedule"), Some(body)).await
            }
        };
        let invalid = (422, Some("invalid_unpublish_at".to_owned()));

        // --- 終了は公開より後。どちらから決めても確かめ、断ったら何も変えない ---
        let (id, _) = site.create("a", "本文", &[]).await;
        assert_eq!(error(&schedule(id, 3, Some(2)).await), invalid);
        assert_eq!(parse(&site.ok("GET", &format!("{id}/schedule"), None, 200).await)["open"], Value::Null);
        assert_eq!(schedule(id, 2, Some(4)).await.status, 200);
        assert_eq!(error(&site.end_in(id, 1, 422).await), invalid);
        assert_eq!(error(&schedule(id, 5, None).await), invalid);
        assert_eq!(schedule(id, 3, None).await.status, 200, "終了の予約を残したまま、公開の時刻を変えられない");
        assert!(site.unpublish_at(id).await.is_string());

        // --- 公開の予約を取り消したら、終了の予約も取り消す ---
        site.ok("DELETE", &format!("{id}/schedule"), None, 204).await;
        assert_eq!(site.unpublish_at(id).await, Value::Null);

        // --- 公開中の記事なら、公開の予約を取り消しても終了の予約は残る ---
        site.publish(id, 1).await;
        assert_eq!(schedule(id, 2, Some(4)).await.status, 200);
        site.ok("DELETE", &format!("{id}/schedule"), None, 204).await;
        assert!(site.unpublish_at(id).await.is_string());

        // --- 記事を非公開にしたら、公開の予約も終了の予約も取り消し、予約の時刻が来ても公開しない ---
        assert_eq!(schedule(id, 2, Some(4)).await.status, 200);
        site.ok("POST", &format!("{id}/unpublish"), None, 204).await;
        let after = parse(&site.ok("GET", &format!("{id}/schedule"), None, 200).await);
        assert_eq!(after["open"], Value::Null, "非公開にしても予約が残った");
        assert_eq!((&after["latest"]["state"], &after["latest"]["reason"]), (&json!("cancelled"), &json!("unpublished")));
        assert_eq!(site.unpublish_at(id).await, Value::Null);
        assert_eq!(site.audit(id).await.iter().filter(|a| *a == "entry.schedule_cancelled").count(), 3);
        assert_eq!(site.events(id).await.iter().rev().take(2).collect::<Vec<_>>(), ["entry.unpublished", "entry.schedule_cancelled"]);
        site.run_jobs().await;
        assert!(!site.published(id).await, "非公開にした記事が、予約でまた公開された");

        // --- 公開できないまま終了の日時を過ぎたら、公開せずに失敗にする（どちらのジョブが先でも） ---
        for (slug, first) in [("b", "scheduled_publish"), ("c", "scheduled_unpublish")] {
            let (id, _) = site.create(slug, "本文", &[]).await;
            assert_eq!(schedule(id, 2, Some(4)).await.status, 200);
            site.sql("UPDATE schedules SET publish_at = now() - interval '1 hour' WHERE entry_id = $1", id).await;
            site.end_passed(id).await;
            sqlx::query("UPDATE yomi.jobs SET run_at = now() WHERE kind = $1")
                .bind(first).execute(&site.server.pool).await.unwrap();
            while worker::run_once(&site.server.state).await.unwrap() {}
            let latest = parse(&site.ok("GET", &format!("{id}/schedule"), None, 200).await)["latest"].clone();
            assert_eq!((&latest["state"], &latest["lastError"]), (&json!("failed"), &json!("unpublish_time_passed")), "{first}");
            site.run_jobs().await;
            assert!(!site.published(id).await);
            assert_eq!(site.events(id).await, ["entry.scheduled", "entry.schedule_cancelled"], "{first}");
            assert!(site.audit(id).await.contains(&"entry.schedule_failed".to_owned()));
            site.publish(id, 1).await;
        }

        // --- 24時間やり直して失敗にしたときも、公開していない記事の終了の予約を取り消す ---
        let (id, _) = site.create("d", "本文", &[]).await;
        assert_eq!(schedule(id, 2, Some(48)).await.status, 200);
        // 同じURLを、別の記事が先に公開する
        site.sql("UPDATE schedules SET publish_at = now() - interval '25 hours',
                         prepared = jsonb_set(prepared, '{url}', '\"https://site.example.test/ja/blog/b\"') WHERE entry_id = $1", id).await;
        site.run_jobs().await;
        let latest = parse(&site.ok("GET", &format!("{id}/schedule"), None, 200).await)["latest"].clone();
        assert_eq!((&latest["state"], &latest["lastError"]), (&json!("failed"), &json!("url_taken")));
        assert_eq!(site.unpublish_at(id).await, Value::Null);

        // --- 終えた記事に公開を予約したら、先に終わらせる（終わった予約が、新しい予約を失敗にしない） ---
        let (id, _) = site.create("e", "本文", &[]).await;
        site.publish(id, 1).await;
        site.end_in(id, 1, 204).await;
        site.end_passed(id).await;
        assert_eq!(schedule(id, 2, None).await.status, 200);
        assert_eq!(site.events(id).await, ["entry.published", "entry.unpublished", "entry.scheduled"]);
        site.sql("UPDATE schedules SET publish_at = now() WHERE entry_id = $1 AND state = 'pending'", id).await;
        site.run_jobs().await;
        assert!(site.published(id).await);
    })
    .await;
}
