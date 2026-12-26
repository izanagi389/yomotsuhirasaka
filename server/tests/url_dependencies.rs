//! URL生成関数の依存の記録と再計算の結合テスト（本物のPostgreSQL、組み込みJS、ジョブ）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::content::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use yomi_server::config::DatabaseConfig;
use yomi_server::worker;

/// 子の記事のURLに、親の記事（subtitle にIDを書く）のスラッグを入れるURL生成関数。
fn manifest(prefix: &str) -> String {
    let source = format!(
        "export default function (e) {{ const pid = e.fields.subtitle; let parent = 'root'; if (pid) {{ const p = yomi.content.get(pid); parent = p ? p.fields.slug : 'missing'; }} return 'https://site.example.test/{prefix}' + e.locale + '/' + parent + '/' + e.slug; }}"
    );
    let mut m: Value = serde_json::from_str(&blog_manifest()).unwrap();
    m["contentTypes"][0]["urlFunction"] =
        json!({"source": source, "permissions": ["content.read"]});
    m.to_string()
}

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

#[tokio::test]
async fn urls_follow_their_dependencies() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(
            deploy(&server, &token, "blog", &manifest(""), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        create_user(&server.pool, "editor@example.test", false).await;
        add_member(&server, ws, "editor@example.test", "editor").await;
        let editor = login(&server, "editor@example.test", PASSWORD).await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");

        let create = |fields: Value| json!({"contentType": "post", "fields": fields}).to_string();
        let publish = |rev: i64| json!({"revision": rev, "correction": false}).to_string();
        let res = send(
            &server,
            "POST",
            &entries,
            &editor,
            Some(&create(json!({"title": "親", "slug": "p1"}))),
        )
        .await;
        let parent = parse(&res)["id"].as_str().unwrap().to_owned();
        let res = send(
            &server,
            "POST",
            &format!("{entries}/{parent}/publish"),
            &editor,
            Some(&publish(1)),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        let res = send(
            &server,
            "POST",
            &entries,
            &editor,
            Some(&create(
                json!({"title": "子", "slug": "c", "subtitle": parent}),
            )),
        )
        .await;
        let child = parse(&res)["id"].as_str().unwrap().to_owned();
        let res = send(
            &server,
            "POST",
            &format!("{entries}/{child}/publish"),
            &editor,
            Some(&publish(1)),
        )
        .await;
        assert_eq!(parse(&res)["url"], "https://site.example.test/ja/p1/c");
        let drain = || async { while worker::run_once(&server.state).await.unwrap() {} };
        // 記事のいまのURLは、ワークスペースのロールに切り替えて読む（普段用のロールはワークスペースのスキーマを読めない）
        let child_url = || async {
            let db = yomi_server::workspace_db::WorkspaceDb::names_for(ws);
            let mut tx = yomi_server::workspace_db::begin(&server.pool, &db)
                .await
                .unwrap();
            let url: String = sqlx::query_scalar("SELECT url FROM entries WHERE id = $1")
                .bind(uuid::Uuid::parse_str(&child).unwrap())
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            url
        };
        drain().await;

        // 親のスラッグが変わると、子のURLも再計算され、変更履歴に残る
        let res = send(
            &server,
            "PUT",
            &format!("{entries}/{parent}/draft"),
            &editor,
            Some(&json!({"revision": 1, "fields": {"slug": "p2"}}).to_string()),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        let res = send(
            &server,
            "POST",
            &format!("{entries}/{parent}/publish"),
            &editor,
            Some(&publish(2)),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        drain().await;
        assert_eq!(child_url().await, "https://site.example.test/ja/p2/c");
        let history =
            parse(&get(&server, &format!("{entries}/{child}/url-history"), &editor).await);
        assert_eq!(history[0]["from"], "https://site.example.test/ja/p1/c");
        assert_eq!(history[0]["to"], "https://site.example.test/ja/p2/c");
        assert_eq!(
            history[0]["versionId"],
            Value::Null,
            "a recomputation does not make a version"
        );

        // 親を非公開にすると、関数は親を読めない（公開中の記事だけを読む）
        let res = send(
            &server,
            "POST",
            &format!("{entries}/{parent}/unpublish"),
            &editor,
            None,
        )
        .await;
        assert_eq!(res.status, 204, "{}", res.body);
        drain().await;
        assert_eq!(child_url().await, "https://site.example.test/ja/missing/c");

        // URL生成関数を変えてデプロイすると、そのタイプの公開中の記事が再計算される
        assert_eq!(
            deploy(&server, &token, "blog", &manifest("v2/"), "")
                .await
                .status,
            200
        );
        drain().await;
        assert_eq!(
            child_url().await,
            "https://site.example.test/v2/ja/missing/c"
        );
        // URLの変更のWebhookのジョブは、受け手がなければ積まれない。ジョブは残っていない
        let left: i64 =
            sqlx::query_scalar("SELECT count(*) FROM yomi.jobs WHERE failed_at IS NULL")
                .fetch_one(&server.pool)
                .await
                .unwrap();
        assert_eq!(left, 0);
    })
    .await;
}

/// 参照フィールドの値から、同じロケールの公開中の親を読む URL生成関数。
fn manifest_with_parent() -> String {
    let source = "export default function (e) { const v = e.fields.parent; const p = yomi.content.getReference(v); \
        let list = 'thrown'; try { yomi.content.getReference([v]); list = 'read'; } catch {} \
        return 'https://site.example.test/' + e.locale + '/' + list + '/' + (p ? p.locale + '-' + p.fields.slug : v ? 'missing' : 'root') + '/' + e.slug; }";
    let mut m: Value = serde_json::from_str(&blog_manifest()).unwrap();
    let post = &mut m["contentTypes"][0];
    post["urlFunction"] = json!({"source": source, "permissions": ["content.read"]});
    post["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "parent", "type": "reference", "referenceTo": "post"}));
    m.to_string()
}

/// 管理APIで記事を操作する。
struct Editor {
    server: Server,
    root: Login,
    ws: uuid::Uuid,
}

impl Editor {
    async fn new(app: &DatabaseConfig, migration: &DatabaseConfig, manifest: &str) -> Self {
        let server = start(config(app, migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &token, "blog", manifest, "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        Self { server, root, ws }
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> Value {
        let path = format!("/api/admin/workspaces/{}/entries{path}", self.ws);
        let body = body.to_string();
        let res = send(&self.server, method, &path, &self.root, Some(&body)).await;
        assert!(res.status < 300, "{path} {}", res.body);
        if res.body.is_empty() {
            Value::Null
        } else {
            parse(&res)
        }
    }

    async fn create(&self, fields: Value) -> Value {
        let body = json!({"contentType": "post", "fields": fields});
        self.call("POST", "", body).await
    }

    async fn revision(&self, id: &str) -> Value {
        let path = format!("/api/admin/workspaces/{}/entries/{id}", self.ws);
        parse(&get(&self.server, &path, &self.root).await)["revision"].clone()
    }

    async fn edit(&self, id: &str, fields: Value) {
        let body = json!({"revision": self.revision(id).await, "fields": fields});
        self.call("PUT", &format!("/{id}/draft"), body).await;
    }

    /// 公開して、積まれたジョブを終わらせる。
    async fn publish(&self, id: &str) {
        let body = json!({"revision": self.revision(id).await, "correction": false});
        self.call("POST", &format!("/{id}/publish"), body).await;
        self.drain().await;
    }

    async fn drain(&self) {
        while worker::run_once(&self.server.state).await.unwrap() {}
    }

    async fn sql<T>(&self, sql: &'static str, id: &str) -> T
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        let db = yomi_server::workspace_db::WorkspaceDb::names_for(self.ws);
        let mut tx = yomi_server::workspace_db::begin(&self.server.pool, &db)
            .await
            .unwrap();
        sqlx::query_scalar(sql)
            .bind(uuid::Uuid::parse_str(id).unwrap())
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    }

    /// 記事のいまのURLの、ホストより後ろ。
    async fn url(&self, id: &str) -> String {
        let url: String = self.sql("SELECT url FROM entries WHERE id = $1", id).await;
        url.trim_start_matches("https://site.example.test/")
            .to_owned()
    }
}

fn id_of(entry: &Value) -> String {
    entry["id"].as_str().unwrap().to_owned()
}

/// `getReference` は同じロケールの公開中の記事だけを返す。参照先が後から公開されたとき、変わったとき、非公開になったときに、
/// URLを計算し直す。
#[tokio::test]
async fn urls_follow_the_references_they_read() {
    with_scratch(|app, migration| async move {
        let e = Editor::new(&app, &migration, &manifest_with_parent()).await;
        let parent = e.create(json!({"title": "親", "slug": "p1"})).await;
        let group = parent["translationGroupId"].clone();
        assert!(group.is_string(), "{parent}");
        let parent = id_of(&parent);
        let child = id_of(
            &e.create(json!({"title": "子", "slug": "c", "parent": group}))
                .await,
        );
        e.publish(&child).await;
        assert_eq!(e.url(&child).await, "ja/thrown/missing/c");

        // 英語の親だけを公開しても、日本語の子からは読めない
        let path = format!("/{parent}/translations");
        let english = id_of(&e.call("POST", &path, json!({"locale": "en"})).await);
        e.edit(&english, json!({"title": "Parent", "slug": "en-p"}))
            .await;
        e.publish(&english).await;
        assert_eq!(e.url(&child).await, "ja/thrown/missing/c");

        // 日本語の親を後から公開したとき、スラッグが変わったとき、非公開にしたときに、子のURLも変わる
        e.publish(&parent).await;
        assert_eq!(e.url(&parent).await, "ja/thrown/root/p1");
        assert_eq!(e.url(&child).await, "ja/thrown/ja-p1/c");
        e.edit(&parent, json!({"slug": "p2"})).await;
        e.publish(&parent).await;
        assert_eq!(e.url(&child).await, "ja/thrown/ja-p2/c");
        e.call("POST", &format!("/{parent}/unpublish"), json!({}))
            .await;
        e.drain().await;
        assert_eq!(e.url(&child).await, "ja/thrown/missing/c");
    })
    .await;
}

/// 予約してから公開するまでに参照先が変わっていても、公開した後に今の参照先でURLを計算し直す。
#[tokio::test]
async fn scheduled_entries_get_the_url_of_the_current_reference() {
    with_scratch(|app, migration| async move {
        let e = Editor::new(&app, &migration, &manifest_with_parent()).await;
        let parent = e.create(json!({"title": "親", "slug": "p1"})).await;
        let fields = json!({"title": "子", "slug": "c", "parent": parent["translationGroupId"]});
        let child = id_of(&e.create(fields).await);
        let at: String = sqlx::query_scalar(
            r#"SELECT to_char((now() + interval '2 seconds') AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')"#,
        )
        .fetch_one(&e.server.pool)
        .await
        .unwrap();
        let body = json!({"revision": e.revision(&child).await, "publishAt": at});
        e.call("PUT", &format!("/{child}/schedule"), body).await;
        e.publish(&id_of(&parent)).await;
        let published = "SELECT published_version_id IS NOT NULL FROM entries WHERE id = $1";
        for _ in 0..100 {
            if e.sql::<bool>(published, &child).await {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            e.drain().await;
        }
        assert_eq!(e.url(&child).await, "ja/thrown/ja-p1/c");
        let from = "SELECT from_url FROM url_changes WHERE entry_id = $1";
        assert_eq!(
            e.sql::<String>(from, &child).await,
            "https://site.example.test/ja/thrown/missing/c",
            "予約したときのURLで公開してから、計算し直す"
        );
    })
    .await;
}

/// フックからも、処理している記事のロケールで参照先を読める。
#[tokio::test]
async fn hooks_read_references_in_the_locale_of_the_entry() {
    with_scratch(|app, migration| async move {
        let mut m: Value = serde_json::from_str(&manifest_with_parent()).unwrap();
        let hook = |body: &str| {
            let slug = "const slug = (e) => { const p = yomi.content.getReference(e.fields.parent); return p ? p.fields.slug : 'none'; };";
            let source = format!("{slug} export default function ({{ entry }}) {{ {body} }}");
            json!({"source": source, "permissions": ["content.read"]})
        };
        m["contentTypes"][0]["hooks"] = json!({
            "beforeSave": hook("return { fields: { subtitle: slug(entry) } };"),
            "beforePublish": hook("return { errors: slug(entry) === entry.fields.subtitle ? [] : [{ message: 'differs' }] };"),
            "afterPublish": hook("if (slug(entry) !== entry.fields.subtitle) throw new Error('differs');"),
        });
        let e = Editor::new(&app, &migration, &m.to_string()).await;
        let parent = e.create(json!({"title": "親", "slug": "p1"})).await;
        assert_eq!(parent["fields"]["subtitle"], "none");
        e.publish(&id_of(&parent)).await;
        let fields = json!({"title": "子", "slug": "c", "parent": parent["translationGroupId"]});
        let child = e.create(fields).await;
        assert_eq!(child["fields"]["subtitle"], "p1");
        e.publish(&id_of(&child)).await;
        // 公開後のフックが失敗していれば、やり直しのジョブが残る
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.jobs")
            .fetch_one(&e.server.pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
    })
    .await;
}
