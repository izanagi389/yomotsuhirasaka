//! リンクと引用元の見張りの本体の結合テスト（本物のPostgreSQLと、HTTPS で待ち受ける相手を使う）。
//! 約束（INV-LNK-01〜04）は、`tests/invariants/link-watch.test.ts` で確かめる。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する（証明書を作るのに `openssl` を使う）。

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::content::*;
use common::server::*;
use common::with_scratch;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;
use yomi_server::link_check::runner;
use yomi_server::workspace_db;

const FAST: Duration = Duration::from_millis(1);

/// テスト用のCAと、localhost・127.0.0.1 の証明書を作る（鍵をリポジトリに置かないため、毎回作る）。
fn certificates() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yomi-link-check-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = r#"set -e
        key="ec -pkeyopt ec_paramgen_curve:P-256 -nodes"
        openssl req -x509 -newkey $key -days 2 -subj "/CN=test CA" \
          -addext "keyUsage=critical,keyCertSign" -keyout ca.key -out ca.pem
        openssl req -newkey $key -subj "/CN=localhost" -keyout peer.key -out peer.csr
        printf 'basicConstraints=critical,CA:FALSE\nsubjectAltName=DNS:localhost,IP:127.0.0.1,IP:127.0.0.2\n' > peer.ext
        openssl x509 -req -in peer.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -extfile peer.ext -out peer.pem"#;
    let done = std::process::Command::new("sh")
        .args(["-c", script])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    dir
}

/// 届いたリクエスト（パスと、先頭の全体）。
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// HTTPS で待ち受け、パスごとに決めた応答を返す相手。`/page` は求められるたびに違う本文を返す。
async fn peer(certs: &Path) -> (u16, Seen) {
    let cert = CertificateDer::from_pem_file(certs.join("peer.pem")).unwrap();
    let key = PrivateKeyDer::from_pem_file(certs.join("peer.key")).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    // 例外にないアドレス（127.0.0.2）にも届きうるように、すべてのアドレスで待ち受ける
    let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (acceptor, log) = (acceptor.clone(), log.clone());
            tokio::spawn(async move {
                let Ok(mut s) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf).await {
                        Ok(n) if n > 0 => head.extend_from_slice(&buf[..n]),
                        _ => return,
                    }
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let path = head.split(' ').nth(1).unwrap().to_owned();
                let count = {
                    let mut log = log.lock().unwrap();
                    let lower = head.to_ascii_lowercase();
                    log.push((path.clone(), head));
                    (log.len(), lower)
                };
                // localhost 宛ての robots.txt だけは、いつも 503 を返す
                let busy = count.1.contains("host: localhost");
                let (status, extra, body) = match path.as_str() {
                    "/robots.txt" if busy => ("503 Service Unavailable", "", String::new()),
                    "/robots.txt" => ("200 OK", "", "User-agent: *\nDisallow: /private\n".into()),
                    "/gone" => ("404 Not Found", "", String::new()),
                    "/members" => ("403 Forbidden", "", String::new()),
                    "/moved" => ("302 Found", "Location: /target\r\n", String::new()),
                    "/same" => ("200 OK", "", "<p>変わらない本文</p>".into()),
                    _ => ("200 OK", "", format!("<p>本文 {}</p>", count.0)),
                };
                let res = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(res.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (port, seen)
}

struct Stage {
    server: Server,
    ws: Uuid,
    root: Login,
    editor: Login,
    port: u16,
    seen: Seen,
}

async fn stage(
    app: &yomi_server::config::DatabaseConfig,
    migration: &yomi_server::config::DatabaseConfig,
) -> Stage {
    let certs = certificates();
    let (port, seen) = peer(&certs).await;
    let mut cfg = config(app, migration);
    cfg.egress.extra_ca_files = vec![certs.join("ca.pem")];
    // Webhook などのための例外は、見張りには効かない
    cfg.egress.internal_destination_exceptions = vec!["127.0.0.2".to_owned()];
    cfg.egress.workspace_internal_destination_exceptions = vec!["127.0.0.2".to_owned()];
    cfg.link_check.internal_destinations = vec!["127.0.0.1".to_owned(), "localhost".to_owned()];
    let server = start(cfg).await;
    let (root, token) = root_with_deploy_token(&server).await;
    assert_eq!(
        deploy(&server, &token, "blog", &blog_manifest(), "")
            .await
            .status,
        200
    );
    let ws = workspace_with_template(&server, &root, "A", "blog").await;
    create_user(&server.pool, "editor@example.test", false).await;
    add_member(&server, ws, "editor@example.test", "editor").await;
    let editor = login(&server, "editor@example.test", PASSWORD).await;
    Stage {
        server,
        ws,
        root,
        editor,
        port,
        seen,
    }
}

impl Stage {
    fn url(&self, path: &str) -> String {
        format!("https://127.0.0.1:{}{path}", self.port)
    }

    async fn post(&self, path: &str, body: &Value) -> Value {
        let path = format!("/api/admin/workspaces/{}/entries{path}", self.ws);
        let res = send(
            &self.server,
            "POST",
            &path,
            &self.editor,
            Some(&body.to_string()),
        )
        .await;
        assert!((200..300).contains(&res.status), "{path}: {}", res.body);
        serde_json::from_str(&res.body).unwrap_or(Value::Null)
    }

    /// リンクを並べた記事を公開し、記事と版のIDを返す。
    async fn publish(&self, slug: &str, urls: &[String]) -> (String, Uuid) {
        let texts: Vec<Value> = urls
            .iter()
            .map(|u| json!({"type": "text", "text": "x", "marks": [{"type": "link", "attrs": {"href": u}}]}))
            .collect();
        let fields = json!({"title": "t", "slug": slug,
            "body": {"type": "doc", "content": [{"type": "paragraph", "content": texts}]}});
        let created = self
            .post("", &json!({"contentType": "post", "fields": fields}))
            .await;
        let id = created["id"].as_str().unwrap().to_owned();
        let published = self
            .post(&format!("/{id}/publish"), &json!({"revision": 1}))
            .await;
        let version = published["versionId"].as_str().unwrap().parse().unwrap();
        (id, version)
    }

    async fn tick(&self, interval: Duration) -> bool {
        let egress = self.server.state.egress.as_ref().unwrap();
        runner::run_once(&self.server.pool, egress, interval)
            .await
            .unwrap()
    }

    /// 1回の確かめを、終わるまで進める。
    async fn run(&self) {
        for _ in 0..200 {
            if !self.tick(FAST).await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("link checks do not finish");
    }

    async fn run_again(&self) {
        self.sql(
            "UPDATE yomi.link_check_runs SET next_run_at = now() WHERE interval_days IS NOT NULL",
        )
        .await;
        self.run().await;
    }

    async fn sql(&self, statement: &'static str) {
        sqlx::query(statement)
            .execute(&self.server.pool)
            .await
            .unwrap();
    }

    /// アプリの権限では変えられない、スキーマの状態を変える。
    async fn schema_state(&self, statement: &'static str) {
        sqlx::query(statement)
            .execute(&self.server.state.migration)
            .await
            .unwrap();
    }

    async fn begin(&self) -> sqlx::Transaction<'_, sqlx::Postgres> {
        let db = workspace_db::lookup(&self.server.pool, self.ws)
            .await
            .unwrap()
            .unwrap();
        workspace_db::begin(&self.server.pool, &db).await.unwrap()
    }

    async fn statuses(&self) -> BTreeMap<String, String> {
        let mut tx = self.begin().await;
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT url, status FROM link_checks")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        rows.into_iter().collect()
    }

    async fn call(&self, method: &str, path: &str, login: &Login, body: &Value) -> (u16, Value) {
        let path = format!("/api/admin/workspaces/{}{path}", self.ws);
        let body = body.to_string();
        let body = (method != "GET").then_some(body.as_str());
        let res = send(&self.server, method, &path, login, body).await;
        (
            res.status,
            serde_json::from_str(&res.body).unwrap_or(Value::Null),
        )
    }

    /// 記事のリンクの、管理APIが返す状態。
    async fn results(&self, entry: &str) -> BTreeMap<String, String> {
        let path = format!("/entries/{entry}/link-checks");
        let (status, body) = self.call("GET", &path, &self.editor, &Value::Null).await;
        assert_eq!(status, 200, "{body}");
        body["links"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| {
                let text = |k: &str| l[k].as_str().unwrap().to_owned();
                (text("url"), text("status"))
            })
            .collect()
    }

    /// 記事のリンクの結果（URL ごと）。
    async fn seen_results(&self, entry: &str, login: &Login) -> BTreeMap<String, Value> {
        let path = format!("/entries/{entry}/link-checks");
        let (_, body) = self.call("GET", &path, login, &Value::Null).await;
        let links = body["links"].as_array().unwrap().iter();
        links
            .map(|l| (l["url"].as_str().unwrap().to_owned(), l.clone()))
            .collect()
    }

    /// 「やること」のリンクの問題（記事と、そのリンクの状態）。
    async fn problems(&self) -> BTreeMap<String, Vec<(String, String)>> {
        let (status, body) = self.call("GET", "/todo", &self.editor, &Value::Null).await;
        assert_eq!(status, 200, "{body}");
        let items = body["items"].as_array().unwrap().iter();
        items
            .filter(|i| i["kind"] == "linkProblem")
            .map(|i| {
                let links = i["links"].as_array().unwrap().iter();
                let links = links.map(|l| {
                    let text = |k: &str| l[k].as_str().unwrap().to_owned();
                    (text("url"), text("status"))
                });
                (
                    i["entry"]["id"].as_str().unwrap().to_owned(),
                    links.collect(),
                )
            })
            .collect()
    }

    fn requested(&self, path: &str) -> usize {
        let seen = self.seen.lock().unwrap();
        seen.iter().filter(|(p, _)| p == path).count()
    }
}

#[tokio::test]
async fn links_of_published_entries_are_checked() {
    with_scratch(|app, migration| async move {
        let s = stage(&app, &migration).await;
        let blocked = format!("https://127.0.0.2:{}/internal", s.port);
        let expected = [
            (s.url("/same"), "ok"),
            (s.url("/page"), "ok"),
            (s.url("/gone"), "broken"),
            (s.url("/members"), "refused"),
            (s.url("/moved"), "redirected"),
            (s.url("/private/x"), "disallowedByRobots"),
            (blocked, "blocked"),
            ("http://plain.example/".to_owned(), "notHttps"),
        ];
        let urls: Vec<String> = expected.iter().map(|(u, _)| u.clone()).collect();
        let (entry, _) = s.publish("a", &urls).await;
        s.run().await;
        let mut want: BTreeMap<String, String> = expected
            .into_iter()
            .map(|(u, status)| (u, status.to_owned()))
            .collect();
        assert_eq!(s.statuses().await, want);
        // 転送先・禁じられた URL・例外にない内部のアドレスには接続しない。robots.txt は1回だけ読む
        for path in ["/target", "/private/x", "/internal"] {
            assert_eq!(s.requested(path), 0, "{path}");
        }
        assert_eq!(s.requested("/robots.txt"), 1);
        for (_, head) in s.seen.lock().unwrap().iter() {
            assert!(
                head.to_ascii_lowercase()
                    .contains("user-agent: yomi-link-check/"),
                "{head}"
            );
        }

        // 次の予定までは確かめない
        let before = s.seen.lock().unwrap().len();
        assert!(!s.tick(FAST).await);
        assert_eq!(s.seen.lock().unwrap().len(), before);

        // 次の回で、引用元の変化を見つける
        s.run_again().await;
        assert_eq!(s.statuses().await, want);
        want.insert(s.url("/page"), "changed".to_owned());
        assert_eq!(s.results(&entry).await, want);
        assert_eq!((s.requested("/page"), s.requested("/robots.txt")), (2, 1));
    })
    .await;
}

#[tokio::test]
async fn unpublished_entries_are_not_checked_and_erased_links_are_forgotten() {
    with_scratch(|app, migration| async move {
        let s = stage(&app, &migration).await;
        let (id, version) = s.publish("a", &[s.url("/same")]).await;
        // 間隔が長いので、robots.txt だけを読んで、リンクは間隔が空くのを待つ
        assert!(s.tick(Duration::from_hours(1)).await);
        assert_eq!((s.requested("/robots.txt"), s.requested("/same")), (1, 0));

        // 確かめを待っている間に非公開にしたら、間隔が空いても確かめない
        s.post(&format!("/{id}/unpublish"), &json!({})).await;
        s.sql("UPDATE yomi.link_check_hosts SET next_request_at = now() - interval '1 second'")
            .await;
        s.run().await;
        assert_eq!(s.requested("/same"), 0);

        // 本文を抹消したら、URL も残らない
        assert_eq!(s.statuses().await.len(), 1);
        let manifest = yomi_server::content::applied_schema(&s.server.pool, s.ws)
            .await
            .unwrap()
            .unwrap()
            .manifest;
        let mut tx = s.begin().await;
        yomi_server::content::erase::erase(&mut tx, &manifest, id.parse().unwrap(), version, &[])
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        assert!(s.statuses().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_unavailable_robots_txt_is_asked_once_per_run() {
    with_scratch(|app, migration| async move {
        let s = stage(&app, &migration).await;
        let urls: Vec<String> = (0..20)
            .map(|i| format!("https://localhost:{}/{i}", s.port))
            .collect();
        s.publish("a", &urls).await;
        let entries = "SELECT jsonb_agg(to_jsonb(e))::text FROM entries e";
        let before: String = {
            let mut tx = s.begin().await;
            sqlx::query_scalar(entries)
                .fetch_one(&mut *tx)
                .await
                .unwrap()
        };
        s.run().await;
        let statuses = s.statuses().await;
        assert_eq!(statuses.len(), 20);
        assert!(
            statuses.values().all(|v| v == "temporaryFailure"),
            "{statuses:?}"
        );
        let paths: Vec<String> = {
            let seen = s.seen.lock().unwrap();
            seen.iter().map(|(p, _)| p.clone()).collect()
        };
        assert_eq!(paths, ["/robots.txt"]);
        // 一時的な失敗は、3回続いたら知らせる
        s.run_again().await;
        assert!(s.problems().await.is_empty());
        s.run_again().await;
        assert_eq!(s.problems().await.into_values().next().unwrap().len(), 20);
        // 失敗しても、記事の状態と確認期限は変えない（INV-LNK-03）
        let mut tx = s.begin().await;
        let after: String = sqlx::query_scalar(entries)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(after, before);
    })
    .await;
}

#[tokio::test]
async fn problems_are_noticed_until_confirmed_or_excluded() {
    with_scratch(|app, migration| async move {
        let s = stage(&app, &migration).await;
        create_user(&s.server.pool, "author@example.test", false).await;
        add_member(&s.server, s.ws, "author@example.test", "author").await;
        let author = login(&s.server, "author@example.test", PASSWORD).await;
        create_user(&s.server.pool, "viewer@example.test", false).await;
        add_member(&s.server, s.ws, "viewer@example.test", "viewer").await;
        let viewer = login(&s.server, "viewer@example.test", PASSWORD).await;

        let (gone, moved, page) = (s.url("/gone"), s.url("/moved"), s.url("/page"));
        let (a, _) = s
            .publish("a", &[gone.clone(), moved.clone(), page.clone()])
            .await;
        let (b, _) = s.publish("b", std::slice::from_ref(&gone)).await;
        let pair = |u: &String, status: &str| (u.clone(), status.to_owned());
        // まだ確かめていない
        assert_eq!(s.results(&b).await, [pair(&gone, "pending")].into());
        s.run().await;
        s.run_again().await;
        let first = [
            (
                a.clone(),
                vec![
                    pair(&gone, "broken"),
                    pair(&moved, "redirected"),
                    pair(&page, "changed"),
                ],
            ),
            (b.clone(), vec![pair(&gone, "broken")]),
        ];
        assert_eq!(s.problems().await, first.into());

        // 閲覧者には知らせず、確認もできない。見ていたものと違えば断る。確認は、その記事のリンクだけに効く
        let (_, todo) = s.call("GET", "/todo", &viewer, &Value::Null).await;
        assert_eq!(todo["items"], json!([]));
        let confirm = format!("/entries/{a}/link-checks/confirm");
        let seen = s.seen_results(&a, &author).await;
        assert!(seen.values().all(|l| l["needsAttention"] == true), "{seen:?}");
        assert!(s.seen_results(&a, &viewer).await.values().all(|l| l["needsAttention"] == false));
        let body = |url: &String, status: &str| json!({"url": url, "status": status, "since": seen[url]["since"]});
        assert_eq!(s.call("POST", &confirm, &viewer, &body(&gone, "broken")).await.0, 403);
        assert_eq!(s.call("POST", &confirm, &author, &body(&gone, "changed")).await.0, 409);
        assert_eq!(s.call("POST", &confirm, &author, &body(&gone, "broken")).await.0, 204);
        assert_eq!(s.call("POST", &confirm, &author, &body(&page, "changed")).await.0, 204);
        // 同じ状態が続く間は出し直さず、引用元がまた変わったら知らせる
        s.run_again().await;
        let second = [
            (
                a.clone(),
                vec![pair(&moved, "redirected"), pair(&page, "changed")],
            ),
            (b.clone(), vec![pair(&gone, "broken")]),
        ];
        assert_eq!(s.problems().await, second.into());
        // 前に見た変化の確認で、新しい変化は消えない
        assert_eq!(s.call("POST", &confirm, &author, &body(&page, "changed")).await.0, 409);

        // 対象から外せるのは編集者以上。外したリンクは知らせず、ほかの記事になければ接続もしない
        let exclusion = format!("/entries/{a}/link-checks/exclusion");
        let exclude = |url: &str| json!({"url": url, "excluded": true});
        assert_eq!(
            s.call("PUT", &exclusion, &author, &exclude(&page)).await.0,
            403
        );
        assert_eq!(
            s.call("PUT", &exclusion, &s.editor, &exclude(&s.url("/other")))
                .await
                .0,
            404
        );
        for url in [&page, &moved] {
            assert_eq!(
                s.call("PUT", &exclusion, &s.editor, &exclude(url)).await.0,
                204
            );
        }
        let before = s.requested("/page");
        s.run_again().await;
        assert_eq!(s.requested("/page"), before);
        assert_eq!(s.results(&a).await[&page], "excluded");
        assert_eq!(
            s.problems().await,
            [(b.clone(), vec![pair(&gone, "broken")])].into()
        );

        // 非公開にして公開し直しても、外したままにする。戻せば、また確かめる
        s.post(&format!("/{a}/unpublish"), &json!({})).await;
        s.run_again().await;
        s.post(&format!("/{a}/publish"), &json!({"revision": 1})).await;
        s.run_again().await;
        assert_eq!((s.requested("/page"), &s.results(&a).await[&page][..]), (before, "excluded"));
        let include = json!({"url": page, "excluded": false});
        assert_eq!(s.call("PUT", &exclusion, &s.editor, &include).await.0, 204);
        s.run_again().await;
        assert_eq!(s.requested("/page"), before + 1);
        assert_eq!(s.call("PUT", &exclusion, &s.editor, &exclude(&page)).await.0, 204);

        // 直した版を公開したら、集め直しを待たずに知らせが消える
        let fields = json!({"title": "t", "slug": "b", "body": {"type": "doc", "content": []}});
        let path = format!("/entries/{b}/draft");
        let (status, saved) = s
            .call(
                "PUT",
                &path,
                &s.editor,
                &json!({"revision": 1, "fields": fields}),
            )
            .await;
        assert_eq!(status, 200, "{saved}");
        s.post(
            &format!("/{b}/publish"),
            &json!({"revision": saved["revision"]}),
        )
        .await;
        assert!(s.problems().await.is_empty());
        assert!(s.results(&b).await.is_empty());

        // 監査ログに URL は書かない
        let details: Vec<String> = sqlx::query_scalar(
            "SELECT to_jsonb(a)::text FROM yomi.audit_log a WHERE action LIKE 'link_check.%'",
        )
        .fetch_all(&s.server.pool)
        .await
        .unwrap();
        assert_eq!(details.len(), 4);
        assert!(details.iter().all(|d| !d.contains("https:")), "{details:?}");
    })
    .await;
}

#[tokio::test]
async fn checks_can_be_requested_and_stopped() {
    with_scratch(|app, migration| async move {
        let s = stage(&app, &migration).await;
        s.publish("a", &[s.url("/same")]).await;
        // 予定の確かめを止める（変えるのはワークスペースの管理者だけ）
        let path = "/link-checks/settings";
        let off = json!({"intervalDays": null});
        assert_eq!(s.call("PUT", path, &s.editor, &off).await.0, 403);
        for bad in [json!({"intervalDays": 0}), json!({"intervalDays": 31})] {
            assert_eq!(s.call("PUT", path, &s.root, &bad).await.0, 422, "{bad}");
        }
        assert_eq!(s.call("PUT", path, &s.root, &off).await.0, 200);
        assert!(!s.tick(FAST).await);
        assert_eq!(s.requested("/same"), 0);

        // 止めていても、今すぐ確かめられる。1時間に1回まで
        let overview = || async {
            s.call("GET", "/link-checks", &s.editor, &Value::Null)
                .await
                .1
        };
        assert_eq!(
            overview().await,
            json!({"available": true, "intervalDays": null, "running": false, "nextRunAt": null})
        );
        assert_eq!(
            s.call("POST", "/link-checks/run", &s.editor, &json!({}))
                .await
                .0,
            202
        );
        assert_eq!(overview().await["running"], true);
        assert_eq!(
            s.call("POST", "/link-checks/run", &s.editor, &json!({}))
                .await
                .0,
            429
        );
        s.run().await;
        assert_eq!(s.requested("/same"), 1);
        assert_eq!(overview().await["running"], false);
        assert!(!s.tick(FAST).await);

        // リンクを集められない間（移行待ちなど）も求めは残り、使えるようになったら動く
        s.sql("UPDATE yomi.link_check_runs SET requested_at = now()")
            .await;
        s.schema_state("UPDATE yomi.workspaces SET schema_state = 'none'")
            .await;
        assert!(!s.tick(FAST).await);
        s.schema_state("UPDATE yomi.workspaces SET schema_state = 'ok'")
            .await;
        assert!(!s.tick(FAST).await, "it waits before the next attempt");
        s.sql("UPDATE yomi.link_check_runs SET retry_at = now()")
            .await;
        s.run().await;
        assert_eq!(s.requested("/same"), 2);

        // 予定を戻す
        let (status, _) = s
            .call("PUT", path, &s.root, &json!({"intervalDays": 30}))
            .await;
        assert_eq!(status, 200);
        assert_eq!(overview().await["intervalDays"], 30);
    })
    .await;
}
