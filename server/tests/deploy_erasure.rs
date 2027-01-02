//! デプロイで消した値を、公開した版・予約版・署名・検索からも消すことの結合テスト
//! （02-schema-and-delivery-api.md「移行」、2026-12-26）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::content::{deploy, root_with_deploy_token, workspace_with_template};
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::workspace_db;

const DESTRUCTIVE: &str = ",\"allowDestructive\":true";

/// `post` の追加のフィールドと、追加のコンテンツタイプを持つテンプレート。
fn template(fields: &Value, types: &Value) -> String {
    let mut post = vec![
        json!({"name": "title", "type": "text", "required": true, "searchable": true}),
        json!({"name": "slug", "type": "slug", "required": true}),
    ];
    post.extend(fields.as_array().unwrap().iter().cloned());
    let mut content_types = vec![json!({
        "name": "post", "urlTemplate": "https://site.example.test/blog/{slug}", "listLimit": 5, "fields": post,
    })];
    content_types.extend(types.as_array().unwrap().iter().cloned());
    json!({
        "locales": ["ja"], "defaultLocale": "ja",
        "body": {
            "nodes": [{"name": "doc", "children": ["paragraph"]}, {"name": "paragraph", "children": ["text"], "marks": true}, {"name": "text"}],
            "marks": [{"name": "link", "attrs": ["href"]}], "embedProviders": []
        },
        "contentTypes": content_types,
    })
    .to_string()
}

/// 同じ文字の入った外部へのリンクを持つ本文。
fn doc(text: &str) -> Value {
    let link =
        json!({"type": "link", "attrs": {"href": format!("https://other.example.test/{text}")}});
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": text, "marks": [link]}]}]})
}

async fn revision(server: &Server, root: &Login, path: &str) -> i64 {
    let res = get(server, path, root).await;
    let entry: Value = serde_json::from_str(&res.body).unwrap();
    entry["revision"].as_i64().unwrap()
}

/// 記事の下書きを作り、記事のIDと管理APIのパスを返す。
async fn draft(
    server: &Server,
    root: &Login,
    ws: Uuid,
    content_type: &str,
    fields: Value,
) -> (Uuid, String) {
    let entries = format!("/api/admin/workspaces/{ws}/entries");
    let body = json!({"contentType": content_type, "fields": fields}).to_string();
    let res = send(server, "POST", &entries, root, Some(&body)).await;
    assert_eq!(res.status, 201, "{}", res.body);
    let id = res.json_str("id").unwrap();
    (id.parse().unwrap(), format!("{entries}/{id}"))
}

async fn publish(server: &Server, root: &Login, path: &str) {
    let body =
        json!({"revision": revision(server, root, path).await, "correction": false}).to_string();
    let res = send(
        server,
        "POST",
        &format!("{path}/publish"),
        root,
        Some(&body),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.body);
}

async fn schedule(server: &Server, root: &Login, path: &str) {
    let at: String = sqlx::query_scalar(
        r#"SELECT to_char((now() + interval '1 hour') AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')"#,
    )
    .fetch_one(&server.pool)
    .await
    .unwrap();
    let body = json!({"revision": revision(server, root, path).await, "publishAt": at}).to_string();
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

/// ワークスペースのロールで、1つの値を読む。
async fn read<T>(server: &Server, ws: Uuid, sql: &'static str) -> T
where
    T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
{
    let db = workspace_db::lookup(&server.pool, ws)
        .await
        .unwrap()
        .unwrap();
    let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
    sqlx::query_scalar(sql).fetch_one(&mut *tx).await.unwrap()
}

/// 版と予約版に残っている中身のすべて（フィールド・変換結果・署名した内容）。
async fn stored(server: &Server, ws: Uuid) -> String {
    read(
        server,
        ws,
        "SELECT concat_ws(' ',
             (SELECT string_agg(concat_ws(' ', fields::text, rendered::text, signed_content), ' ') FROM versions),
             (SELECT string_agg(prepared::text, ' ') FROM schedules),
             (SELECT string_agg(url, ' ') FROM link_checks))",
    )
    .await
}

/// 消したフィールドの値は、過去の版・予約版・署名・検索のどこにも残らない。値の変わらない版の署名は残る。
#[tokio::test]
async fn removed_fields_leave_nothing_in_versions() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let faq = |inner: Value| json!({"name": "faq", "type": "group", "fields": inner});
        let body = || json!({"name": "body", "type": "richtext"});
        let before = template(
            &json!([
                {"name": "secret", "type": "text", "searchable": true}, {"name": "memo", "type": "richtext"}, body(),
                faq(json!([{"name": "q", "type": "text"}, {"name": "note", "type": "text"}])),
            ]),
            &json!([]),
        );
        assert_eq!(deploy(&server, &token, "blog", &before, "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let fields = |slug: &str| {
            json!({"title": "KEPT", "slug": slug, "secret": "GONE-1", "memo": doc("GONE-2"), "body": doc("KEPT-B"), "faq": [{"q": "KEPT-Q", "note": "GONE-3"}]})
        };
        let (_, path) = draft(&server, &root, ws, "post", fields("a")).await;
        publish(&server, &root, &path).await;
        publish(&server, &root, &path).await;
        let (_, scheduled) = draft(&server, &root, ws, "post", fields("b")).await;
        schedule(&server, &root, &scheduled).await;
        let (_, plain) = draft(&server, &root, ws, "post", json!({"title": "PLAIN", "slug": "c"})).await;
        publish(&server, &root, &plain).await;
        let found = stored(&server, ws).await;
        assert!(["GONE-1", "GONE-2", "GONE-3"].iter().all(|gone| found.contains(gone)), "{found}");

        let after = template(&json!([body(), faq(json!([{"name": "q", "type": "text"}]))]), &json!([]));
        assert_eq!(deploy(&server, &token, "blog", &after, "").await.status, 409);
        assert_eq!(stored(&server, ws).await, found, "許していないデプロイでは何も変わらない");
        let res = deploy(&server, &token, "blog", &after, DESTRUCTIVE).await;
        assert_eq!(res.status, 200, "{}", res.body);

        let found = stored(&server, ws).await;
        assert!(!found.contains("GONE") && found.contains("KEPT-Q"), "{found}");
        // 値の変わった2つの版（公開中の1つと過去の1つ）の署名だけが消え、公開中の版には署名し直す
        assert_eq!(read::<i64>(&server, ws, "SELECT count(*) FROM versions WHERE signature IS NULL").await, 2);
        let signed = yomi_server::signing_backfill::run_once(&server.pool, &server.state.keys).await.unwrap();
        assert_eq!((signed.signed, signed.failed), (1, 0));
        // 残る本文のリンクは、見張りに残る
        let links = "SELECT string_agg(c.url, ' ') FROM entry_links l JOIN link_checks c USING (url_hash)";
        assert_eq!(read::<String>(&server, ws, links).await, "https://other.example.test/KEPT-B");
        // 予約版は、予約のまま残る
        let pending = "SELECT count(*) FROM schedules WHERE state = 'pending' AND prepared -> 'fields' ->> 'title' = 'KEPT'";
        assert_eq!(read::<i64>(&server, ws, pending).await, 1);
        // 検索用のチャンクは、作り直すまで使わない
        assert_eq!(read::<i64>(&server, ws, "SELECT count(*) FROM search_chunks WHERE fields_key <> ''").await, 0);

        // 同じ名前のフィールドを足し直しても、前の値は戻らない
        assert_eq!(deploy(&server, &token, "blog", &before, "").await.status, 200);
        assert!(!stored(&server, ws).await.contains("GONE"));
    })
    .await;
}

/// 型を変えたフィールドの値は、新しい型で読めるものだけが残る。必須のフィールドで読めない値があれば、デプロイを止める。
#[tokio::test]
async fn retyped_fields_keep_only_readable_values() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let day = |kind: &str, required: bool| {
            template(
                &json!([{"name": "day", "type": kind, "required": required}]),
                &json!([]),
            )
        };
        assert_eq!(
            deploy(&server, &token, "blog", &day("text", true), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let (_, readable) = draft(
            &server,
            &root,
            ws,
            "post",
            json!({"title": "t", "slug": "a", "day": "2026-12-26"}),
        )
        .await;
        publish(&server, &root, &readable).await;
        let required = day("date", true);

        // 予約版の読めない値でも、公開中の版の読めない値でも止まり、何も変わらない
        let (_, unreadable) = draft(
            &server,
            &root,
            ws,
            "post",
            json!({"title": "t", "slug": "b", "day": "SOMEDAY"}),
        )
        .await;
        schedule(&server, &root, &unreadable).await;
        let res = deploy(&server, &token, "blog", &required, DESTRUCTIVE).await;
        assert!(
            res.status == 409 && res.body.contains("scheduled_value_missing:post.day"),
            "{} {}",
            res.status,
            res.body
        );
        let res = send(
            &server,
            "DELETE",
            &format!("{unreadable}/schedule"),
            &root,
            None,
        )
        .await;
        assert!(res.status < 300, "{}", res.body);
        publish(&server, &root, &unreadable).await;
        let res = deploy(&server, &token, "blog", &required, DESTRUCTIVE).await;
        assert!(
            res.status == 409 && res.body.contains("required_value_missing:post.day"),
            "{} {}",
            res.status,
            res.body
        );
        assert!(stored(&server, ws).await.contains("SOMEDAY"));

        // 必須でなければ、読めない値だけが消える
        let res = deploy(&server, &token, "blog", &day("date", false), DESTRUCTIVE).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let found = stored(&server, ws).await;
        assert!(
            !found.contains("SOMEDAY") && found.contains("2026-12-26"),
            "{found}"
        );
    })
    .await;
}

/// 消したコンテンツタイプの記事は中身ごと消え、予約も取り消される。型を足し直しても復元できず、公開中にも戻らない。
#[tokio::test]
async fn entries_of_a_removed_type_are_purged() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let note = json!([{"name": "note", "urlTemplate": "https://site.example.test/note/{slug}", "listLimit": 5, "fields": [
            {"name": "title", "type": "text", "required": true}, {"name": "slug", "type": "slug", "required": true}
        ]}]);
        let with_note = template(&json!([]), &note);
        assert_eq!(deploy(&server, &token, "blog", &with_note, "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        // まだ公開したことのない（署名の鍵のない）ワークスペースでも止まらない
        workspace_with_template(&server, &root, "B", "blog").await;
        let (_, kept) = draft(&server, &root, ws, "post", json!({"title": "KEPT", "slug": "a"})).await;
        publish(&server, &root, &kept).await;
        let (_, gone) = draft(&server, &root, ws, "note", json!({"title": "GONE-1", "slug": "a"})).await;
        publish(&server, &root, &gone).await;
        let (_, scheduled) = draft(&server, &root, ws, "note", json!({"title": "GONE-2", "slug": "b"})).await;
        schedule(&server, &root, &scheduled).await;
        write(&server, ws, "INSERT INTO review_requests (id, entry_id, requested_by, requested_revision, state, comment, closed_at)
            SELECT gen_random_uuid(), id, gen_random_uuid(), 1, 'rejected', 'COMMENT', now() FROM entries").await;

        let res = deploy(&server, &token, "blog", &template(&json!([]), &json!([])), DESTRUCTIVE).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let found = stored(&server, ws).await;
        assert!(!found.contains("GONE") && found.contains("KEPT"), "{found}");
        // 差し戻しのコメントも、消した記事の分だけ消える
        let reviewed = "SELECT string_agg(e.content_type, ',') FROM review_requests r JOIN entries e ON e.id = r.entry_id";
        assert_eq!(read::<String>(&server, ws, reviewed).await, "post");
        assert_eq!(read::<i64>(&server, ws, "SELECT count(*) FROM schedules WHERE state = 'pending'").await, 0);

        assert_eq!(deploy(&server, &token, "blog", &with_note, "").await.status, 200);
        let res = send(&server, "POST", &format!("{gone}/restore"), &root, None).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (409, Some("restore_period_over")), "{}", res.body);
        assert_eq!(read::<i64>(&server, ws, "SELECT count(*) FROM entries WHERE published_version_id IS NOT NULL").await, 1);
    })
    .await;
}

/// ワークスペースのロールで、文を実行する。
async fn write(server: &Server, ws: Uuid, sql: &'static str) {
    let db = workspace_db::lookup(&server.pool, ws)
        .await
        .unwrap()
        .unwrap();
    let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
    sqlx::query(sql).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
}

/// 前のデプロイが版に残した値（消したフィールド、グループの中、消したコンテンツタイプ）は、起動のときに一度だけ消える。
#[tokio::test]
async fn values_left_by_earlier_deployments_are_erased_once() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let faq = json!([{"name": "faq", "type": "group", "fields": [{"name": "q", "type": "text"}]}]);
        assert_eq!(deploy(&server, &token, "blog", &template(&faq, &json!([])), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let fields = |slug: &str| json!({"title": "KEPT", "slug": slug, "faq": [{"q": "KEPT-Q"}]});
        let (_, dirty) = draft(&server, &root, ws, "post", fields("dirty")).await;
        publish(&server, &root, &dirty).await;
        let (_, clean) = draft(&server, &root, ws, "post", fields("clean")).await;
        publish(&server, &root, &clean).await;
        let (_, scheduled) = draft(&server, &root, ws, "post", fields("scheduled")).await;
        schedule(&server, &root, &scheduled).await;
        let (_, typed) = draft(&server, &root, ws, "post", fields("typed")).await;
        publish(&server, &root, &typed).await;

        // 前のデプロイが残した形にする
        write(&server, ws, r#"UPDATE versions SET fields = jsonb_set(fields || '{"secret": "GONE-1"}', '{faq,0,note}', '"GONE-2"')
            WHERE fields ->> 'slug' = 'dirty'"#).await;
        write(&server, ws, r#"UPDATE schedules SET prepared = jsonb_set(prepared, '{fields,secret}', '"GONE-3"')"#).await;
        write(&server, ws, r#"UPDATE versions SET fields = fields || '{"title": "GONE-4"}' WHERE fields ->> 'slug' = 'typed'"#).await;
        write(&server, ws, "UPDATE entries SET content_type = 'note'
            WHERE id IN (SELECT entry_id FROM versions WHERE fields ->> 'slug' = 'typed')").await;

        // 新しく作ったワークスペースは対象でない
        yomi_server::schema::leftovers::erase_all(&server.state).await;
        assert!(stored(&server, ws).await.contains("GONE-1"));

        sqlx::query("UPDATE yomi.workspaces SET leftover_values = true").execute(&server.state.migration).await.unwrap();
        yomi_server::schema::leftovers::erase_all(&server.state).await;
        let found = stored(&server, ws).await;
        assert!(!found.contains("GONE"), "{found}");
        assert!(found.matches("KEPT-Q").count() >= 3, "{found}");
        // 値の残っていなかった版の署名は変わらず、消したコンテンツタイプの記事は公開中でなくなる
        let signed = "SELECT count(*) FROM versions WHERE signature IS NOT NULL AND fields ->> 'slug' = 'clean'";
        assert_eq!(read::<i64>(&server, ws, signed).await, 1);
        assert_eq!(read::<i64>(&server, ws, "SELECT count(*) FROM entries WHERE published_version_id IS NOT NULL").await, 2);
        assert_eq!(read::<i64>(&server, ws, "SELECT count(*) FROM schedules WHERE state = 'pending'").await, 1);
        // 前の切り替えが、今の名前の表に残した下書きも消える
        assert_eq!(read::<i64>(&server, ws, "SELECT count(*) FROM ct_post").await, 3);
        let waiting: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.workspaces WHERE leftover_values")
            .fetch_one(&server.pool).await.unwrap();
        assert_eq!(waiting, 0, "二度目は行わない");
    })
    .await;
}
