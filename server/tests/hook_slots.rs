//! フックを動かす処理の枠と、関数を待つ間のDBの接続の結合テスト。
//!
//! - 公開などの、接続を持ったまま関数を動かす処理は、枠が空かなければ、接続を取らずに断る。
//! - 組織が2つ以上あるときは、1つの組織が枠を使い切れない。取り込みは、1つの組織で同時に1件まで。
//! - 下書きの保存とプレビューは、関数が終わるのを待つ間、接続を持たない（1つのワークスペースの遅い関数で、
//!   全体で共有する接続のプールを使い切らせない）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::content::*;
use common::organizations::{create_org, create_ws_in};
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};

/// 関数を待つ時間（ミリ秒）。時間の上限（既定は5秒）より短くする。
const SLOW_MS: u64 = 3000;

/// タイトルかスラッグが `slow` のときだけ遅い、保存前のフックと URL生成関数を持つテンプレート。
fn slow_manifest() -> String {
    let wait = format!("const end = Date.now() + {SLOW_MS}; while (Date.now() < end) {{}}");
    let mut m: Value = serde_json::from_str(&blog_manifest()).unwrap();
    let post = &mut m["contentTypes"][0];
    post["hooks"] = json!({"beforeSave": {"source": format!(
        "export default function ({{ entry }}) {{ if (entry.fields.title === 'slow') {{ {wait} }} return {{ fields: {{ subtitle: 'hooked' }} }}; }}"
    )}});
    post["urlFunction"] = json!({"source": format!(
        "export default function (e) {{ if (e.slug === 'slow') {{ {wait} }} return 'https://site.example.test/' + e.slug; }}"
    )});
    m.to_string()
}

/// `request` を送り、関数が動いている間（途中の1秒間）に、使われている接続がないことを確かめて、応答を返す。
async fn without_holding_a_connection(
    server: &Server,
    request: impl Future<Output = Resp>,
) -> Resp {
    let watch = async {
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        for _ in 0..10 {
            let used = server.pool.size() as usize - server.pool.num_idle();
            assert_eq!(used, 0, "a connection is held while the function runs");
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    };
    let started = std::time::Instant::now();
    let (res, ()) = tokio::join!(request, watch);
    // 調べた時間のあいだ、関数が動いていたこと
    assert!(
        started.elapsed().as_millis() >= u128::from(SLOW_MS),
        "the function did not run: {}",
        res.body
    );
    res
}

#[tokio::test]
async fn saving_and_previewing_hold_no_connection_while_functions_run() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &token, "blog", &slow_manifest(), "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let new = json!({"contentType": "post", "fields": {"title": "t", "slug": "s"}}).to_string();
        let res = send(&server, "POST", &entries, &root, Some(&new)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let entry = format!("{entries}/{}", res.json_str("id").unwrap());
        let draft = format!("{entry}/draft");

        // 下書きの保存。フックの直しも保存される
        let change =
            json!({"revision": 1, "fields": {"title": "slow", "slug": "slow"}}).to_string();
        let res = without_holding_a_connection(
            &server,
            send(&server, "PUT", &draft, &root, Some(&change)),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        let saved: Value = serde_json::from_str(&res.body).unwrap();
        assert_eq!(saved["fields"]["subtitle"], "hooked", "{saved}");

        // プレビュー用トークンの発行と、配信APIでの確認
        let res = without_holding_a_connection(
            &server,
            send(
                &server,
                "POST",
                &format!("{entry}/preview-tokens"),
                &root,
                Some("{}"),
            ),
        )
        .await;
        assert_eq!(
            (res.status, res.json_str("url").as_deref()),
            (201, Some("https://site.example.test/slow")),
            "{}",
            res.body
        );
        let preview = res.json_str("token").unwrap();
        let res = send(
            &server,
            "POST",
            &format!("/api/admin/workspaces/{ws}/api-keys"),
            &root,
            Some(r#"{"scopes":["read"]}"#),
        )
        .await;
        let auth = format!("Bearer {}", res.json_str("key").unwrap());
        let headers = [
            ("Authorization", auth.as_str()),
            ("X-Yomi-Preview-Token", preview.as_str()),
        ];
        let path = format!("/ws/{ws}/preview");
        let res =
            without_holding_a_connection(&server, request(&server, "GET", &path, &headers, None))
                .await;
        assert_eq!(res.status, 200, "{}", res.body);

        // フックを待つ間に下書きが変わったら、上書きせずに断る（INV-EDIT-01）
        let slow = json!({"revision": 2, "fields": {"title": "slow"}}).to_string();
        let fast = json!({"revision": 2, "fields": {"title": "fast"}}).to_string();
        let (first, second) =
            tokio::join!(send(&server, "PUT", &draft, &root, Some(&slow)), async {
                tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                send(&server, "PUT", &draft, &root, Some(&fast)).await
            });
        assert_eq!(second.status, 200, "{}", second.body);
        assert_eq!(
            (first.status, first.json_str("error").as_deref()),
            (409, Some("revision_conflict")),
            "{}",
            first.body
        );
        let now = get(&server, &entry, &root).await;
        assert!(now.body.contains("\"fast\""), "{}", now.body);

        // フックを待つ間にテンプレートが変わったら、古い形のまま保存しない
        let slow = json!({"revision": 3, "fields": {"title": "slow"}}).to_string();
        let mut changed: Value = serde_json::from_str(&slow_manifest()).unwrap();
        changed["contentTypes"][0]["fields"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name": "note", "type": "text"}));
        let changed = changed.to_string();
        let (saved, deployed) =
            tokio::join!(send(&server, "PUT", &draft, &root, Some(&slow)), async {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                deploy(&server, &token, "blog", &changed, "").await
            });
        assert_eq!(deployed.status, 200, "{}", deployed.body);
        assert_eq!(
            (saved.status, saved.json_str("error").as_deref()),
            (409, Some("revision_conflict")),
            "{}",
            saved.body
        );
    })
    .await;
}

#[tokio::test]
async fn publishing_is_refused_when_no_hook_slot_is_free() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(deploy(&server, &token, "blog", &blog_manifest(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "本文"}]}]});
        let res = send(&server, "POST", &entries, &root, Some(&json!({"contentType": "post", "fields": {"title": "t", "slug": "s", "body": body}}).to_string())).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let id = res.json_str("id").unwrap();
        let publish = format!("{entries}/{id}/publish");

        // 組織が1つだけなら、1つの組織ですべての枠を使える
        let mut all = Vec::new();
        for _ in 0..4 {
            all.push(server.state.hook_slot(ws).await.unwrap());
        }
        let res = send(&server, "POST", &publish, &root, Some(r#"{"revision":1}"#)).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (503, Some("server_busy")), "{}", res.body);
        drop(all);
        let res = send(&server, "POST", &publish, &root, Some(r#"{"revision":1}"#)).await;
        assert!(res.status < 300, "{}", res.body);
    })
    .await;
}

async fn api_key(server: &Server, root: &Login, ws: uuid::Uuid) -> String {
    let path = format!("/api/admin/workspaces/{ws}/api-keys");
    let scopes = r#"{"scopes":["read","register"]}"#;
    let res = send(server, "POST", &path, root, Some(scopes)).await;
    assert_eq!(res.status, 201, "{}", res.body);
    res.json_str("key").unwrap()
}

/// 1つの組織が、複数のワークスペースを使っても、ほかの組織の分の枠は残る（13-security.md「組織ごとの上限」）。
#[tokio::test]
async fn one_organization_cannot_take_every_slot() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &token, "blog", &blog_manifest(), "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let first = workspace_with_template(&server, &root, "A", "blog").await;
        let second = workspace_with_template(&server, &root, "B", "blog").await;
        let org = create_org(&server, &root, "other", "{}").await;
        let res = create_ws_in(&server, &root, org, "C").await;
        assert_eq!(res.status, 201, "{}", res.body);
        let other = res.json_str("id").unwrap().parse().unwrap();

        // フックの枠（全体で4つ）
        let state = &server.state;
        let mut held = Vec::new();
        for ws in [first, second, first] {
            held.push(state.hook_slot(ws).await.unwrap());
        }
        let (refused, others) = tokio::join!(state.hook_slot(second), state.hook_slot(other));
        let refused = refused.err().expect("over the share");
        assert_eq!(
            (refused.status.as_u16(), refused.code),
            (503, "server_busy")
        );
        assert!(others.is_ok());

        // 配信のクエリの枠（全体で12）。1つの組織は9まで
        let tenant = state.tenant(first).await.unwrap();
        let mut queries = Vec::new();
        for _ in 0..9 {
            queries.push(state.query_slots.shared.acquire(tenant).await.unwrap());
        }
        let auth = format!("Bearer {}", api_key(&server, &root, second).await);
        let auth = [("Authorization", auth.as_str())];
        let query = json!({"query": "{ __typename }"}).to_string();
        let path = format!("/ws/{second}/graphql");
        let register = format!("{path}/queries");
        let res = request(&server, "POST", &register, &auth, Some(&query)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let run = format!("{path}?id={}", res.json_str("id").unwrap());
        let res = request(&server, "GET", &run, &auth, None).await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (503, Some("delivery_busy")),
            "{}",
            res.body
        );
        // ほかの組織の分は残っている
        let tenant = state.tenant(other).await.unwrap();
        for _ in 0..3 {
            queries.push(state.query_slots.shared.acquire(tenant).await.unwrap());
        }
        drop(queries);
        let res = request(&server, "GET", &run, &auth, None).await;
        assert_eq!(res.status, 200, "{}", res.body);
    })
    .await;
}

/// 取り込みは時間の上限がないので、1つの組織で同時に1件までにする。
#[tokio::test]
async fn an_organization_imports_one_at_a_time() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        let res = deploy(&server, &token, "blog", &slow_manifest(), "").await;
        assert_eq!(res.status, 200, "{}", res.body);
        let first = workspace_with_template(&server, &root, "A", "blog").await;
        let second = workspace_with_template(&server, &root, "B", "blog").await;
        let import = |ws: uuid::Uuid, slug: &str| {
            let body = json!({"entries": [{
                "key": slug, "locale": "ja", "originalUrl": format!("https://old.example.test/{slug}"),
                "fields": {"title": slug, "slug": slug, "body": {"type": "doc", "content": [
                    {"type": "paragraph", "content": [{"type": "text", "text": "本文"}]}
                ]}}
            }]})
            .to_string();
            let path = format!("/api/admin/workspaces/{ws}/imports");
            let (server, root) = (&server, &root);
            async move { send(server, "POST", &path, root, Some(&body)).await }
        };
        // 1件目の URL生成関数が動いている間に、同じ組織の別のワークスペースから始める
        let (slow, refused) = tokio::join!(import(first, "slow"), async {
            // 1件目が枠を取る（取り込みを始める）まで待つ
            while server.state.hook_slots.available() == 4 {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            import(second, "b").await
        });
        assert_eq!(slow.status, 201, "{}", slow.body);
        assert_eq!(
            (refused.status, refused.json_str("error").as_deref()),
            (429, Some("import_busy")),
            "{}",
            refused.body
        );
        // 終われば、次を始められる
        let res = import(second, "b").await;
        assert_eq!(res.status, 201, "{}", res.body);
    })
    .await;
}
