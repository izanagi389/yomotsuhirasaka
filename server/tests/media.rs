//! メディアのアップロード・配信・削除と、ワークスペースの容量の上限の結合テスト（本物のPostgreSQLとHTTPを使う）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use std::time::Duration;

use common::content::*;
use common::organizations::{create_org, create_ws_in};
use common::server::*;
use common::with_scratch;
use image::ImageFormat;
use serde_json::{Value, json};
use yomi_server::config::DatabaseConfig;
use yomi_server::{worker, workspace_db};

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

fn error(res: &Resp) -> (u16, Option<String>) {
    (res.status, res.json_str("error"))
}

fn path_of(url: &str) -> &str {
    url.strip_prefix("https://yomi.example.test").unwrap()
}

#[tokio::test]
async fn uploading_serving_and_deleting_media() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(deploy(&server, &token, "blog", &blog_manifest(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let other_ws = workspace_with_template(&server, &root, "B", "blog").await;
        for (email, role) in [("editor@example.test", "editor"), ("author@example.test", "author"), ("viewer@example.test", "viewer")] {
            create_user(&server.pool, email, false).await;
            add_member(&server, ws, email, role).await;
        }
        let editor = login(&server, "editor@example.test", PASSWORD).await;
        let author = login(&server, "author@example.test", PASSWORD).await;
        let viewer = login(&server, "viewer@example.test", PASSWORD).await;
        let media = format!("/api/admin/workspaces/{ws}/media");

        // 権限: 閲覧者・他のワークスペースの人はアップロードできない
        assert_eq!(upload(&server, &media, &viewer, "image/png", &png(8, 8, 1)).await.status, 403);
        assert_eq!(upload(&server, &format!("/api/admin/workspaces/{other_ws}/media"), &editor, "image/png", &png(8, 8, 1)).await.status, 404);

        // 中身で形式を判定する。申告の形式は見ない
        let res = upload(&server, &media, &author, "text/plain", &png(20, 10, 1)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let uploaded = parse(&res);
        assert_eq!((uploaded["contentType"].as_str(), uploaded["width"].as_i64(), uploaded["height"].as_i64()), (Some("image/png"), Some(20), Some(10)));
        let url = uploaded["url"].as_str().unwrap().to_owned();
        let id = uploaded["id"].as_str().unwrap().to_owned();
        assert!(url.starts_with(&format!("https://yomi.example.test/media/{}/", ws.simple())), "{url}");
        for (bad, ct) in [
            (b"<html><script>alert(1)</script></html>".to_vec(), "image/png"),
            (b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>".to_vec(), "image/svg+xml"),
            (b"%PDF-1.4\n".to_vec(), "image/jpeg"),
            (Vec::new(), "image/png"),
        ] {
            let res = upload(&server, &media, &editor, ct, &bad).await;
            assert_eq!(error(&res), (415, Some("unsupported_media_type".into())), "{}", res.body);
        }
        // 画素数の上限（ヘッダーで巨大な大きさを宣言する画像）
        let mut huge = png(1, 1, 0);
        huge[16..24].copy_from_slice(&[0, 1, 0x86, 0xa0, 0, 1, 0x86, 0xa0]);
        let res = upload(&server, &media, &editor, "image/png", &huge).await;
        assert!(res.status == 422, "{}", res.body);
        // ファイルの大きさの上限
        let res = upload(&server, &media, &editor, "image/png", &vec![0u8; 21 * 1024 * 1024]).await;
        assert_eq!(res.status, 413, "{}", res.body);

        // 配信: 認証なしで取得できる。スクリプトの実行を禁じるヘッダーが付く（INV-MED-03）
        let res = request_bytes(&server, "GET", path_of(&url), &[], None).await;
        assert_eq!(res.status, 200);
        assert_eq!(res.header("content-type"), Some("image/png"));
        assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
        assert!(res.header("content-security-policy").unwrap().contains("sandbox"));
        assert_eq!(image::guess_format(&res.body).unwrap(), ImageFormat::Png);
        // 少しずつ送っても、大きさは先に伝える
        assert_eq!(res.header("content-length"), Some(res.body.len().to_string().as_str()));
        // 決まった形でないパスは見つからない
        let file = url.rsplit('/').next().unwrap().to_owned();
        for bad in [
            format!("/media/{}/..%2F..%2Fetc%2Fpasswd", ws.simple()),
            format!("/media/{}/{}", ws.simple(), file.replace(".png", ".svg")),
            format!("/media/{}/{}", other_ws.simple(), file),
            format!("/media/x/{file}"),
        ] {
            assert_eq!(request_bytes(&server, "GET", &bad, &[], None).await.status, 404, "{bad}");
        }

        // 一覧と1件: 閲覧者も読める。ファイル名は利用者が送ったものを使わない
        let list = get(&server, &media, &viewer).await;
        assert_eq!(list.status, 200);
        assert!(list.body.contains(&id));
        let detail = parse(&get(&server, &format!("{media}/{id}"), &viewer).await);
        assert_eq!(detail["usage"], json!([]));

        // 記事で使う: 下書きと版で使われていることが分かる
        let body = json!({"type": "doc", "content": [{"type": "image", "attrs": {"mediaId": id.to_uppercase(), "alt": "図"}}]});
        let create = json!({"contentType": "post", "fields": {"title": "画像", "slug": "with-image", "body": body}}).to_string();
        let res = send(&server, "POST", &format!("/api/admin/workspaces/{ws}/entries"), &editor, Some(&create)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let entry = parse(&res)["id"].as_str().unwrap().to_owned();
        assert_eq!(parse(&res)["fields"]["body"]["content"][0]["attrs"]["mediaId"], id.as_str(), "media IDs are normalized");
        let res = send(&server, "POST", &format!("/api/admin/workspaces/{ws}/entries/{entry}/publish"), &editor, Some("{\"revision\":1}")).await;
        assert_eq!(res.status, 200, "{}", res.body);
        let detail = parse(&get(&server, &format!("{media}/{id}"), &viewer).await);
        assert_eq!(detail["usage"], json!([{"entryId": entry, "locale": "ja", "inDraft": true, "versions": [1]}]));

        // 削除: 執筆者・閲覧者はできない。使われていれば確認を求め、force で削除する
        let item = format!("{media}/{id}");
        assert_eq!(send(&server, "DELETE", &item, &author, None).await.status, 403);
        assert_eq!(send(&server, "DELETE", &item, &viewer, None).await.status, 403);
        let res = send(&server, "DELETE", &item, &editor, None).await;
        assert_eq!(error(&res), (409, Some("media_in_use".into())));
        assert!(res.body.contains(&entry));
        assert_eq!(request_bytes(&server, "GET", path_of(&url), &[], None).await.status, 200, "not deleted yet");
        assert_eq!(send(&server, "DELETE", &format!("{item}?force=true"), &editor, None).await.status, 204);
        assert_eq!(request_bytes(&server, "GET", path_of(&url), &[], None).await.status, 404);
        assert!(!server.state.config.media.root.join(ws.simple().to_string()).join(&file).exists());
        assert_eq!(get(&server, &item, &viewer).await.status, 404);
        assert!(!get(&server, &media, &viewer).await.body.contains(&id));
        assert_eq!(send(&server, "DELETE", &format!("{item}?force=true"), &editor, None).await.status, 404);
        // 使われていないメディアは確認なしで削除できる
        let res = upload(&server, &media, &editor, "image/png", &png(8, 8, 2)).await;
        let unused = parse(&res)["id"].as_str().unwrap().to_owned();
        assert_eq!(send(&server, "DELETE", &format!("{media}/{unused}"), &editor, None).await.status, 204);

        // 容量の上限: サーバー管理者だけが変えられる（INV-MED-05）
        let limits = format!("/api/admin/workspaces/{ws}/limits");
        assert_eq!(parse(&get(&server, &limits, &viewer).await)["mediaBytes"], 5_i64 * 1024 * 1024 * 1024);
        assert_eq!(send(&server, "PUT", &limits, &editor, Some("{\"mediaBytes\":1000}")).await.status, 403);
        assert_eq!(send(&server, "PUT", &limits, &root, Some("{\"mediaBytes\":-1}")).await.status, 400);
        let first = upload(&server, &media, &editor, "image/png", &png(60, 60, 3)).await;
        assert_eq!(first.status, 201);
        let size = parse(&first)["bytes"].as_i64().unwrap();
        let res = send(&server, "PUT", &limits, &root, Some(&json!({"mediaBytes": size * 2 + 10}).to_string())).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(parse(&res)["mediaBytesUsed"], size);
        // 天井だけを変えても、容量の上限は変わらない（書いた項目だけを変える）
        let res = send(&server, "PUT", &limits, &root, Some("{\"embeddingTokensPerMonth\":10}")).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(parse(&res)["mediaBytes"], size * 2 + 10);
        assert_eq!(upload(&server, &media, &editor, "image/png", &png(60, 60, 3)).await.status, 201);
        let res = upload(&server, &media, &editor, "image/png", &png(60, 60, 3)).await;
        assert_eq!(error(&res), (413, Some("media_quota_exceeded".into())), "{}", res.body);
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.audit_log WHERE workspace_id = $1 AND action = 'workspace.limits_changed'")
            .bind(ws)
            .fetch_one(&server.pool)
            .await
            .unwrap();
        // 容量の上限の変更と、天井だけの変更の2回（変更のたびに残る）
        assert_eq!(n, 2);
        // 既定値に戻す
        let res = send(&server, "PUT", &limits, &root, Some("{\"mediaBytes\":null}")).await;
        assert_eq!(parse(&res)["mediaBytes"], 5_i64 * 1024 * 1024 * 1024);
        assert_eq!(upload(&server, &media, &editor, "image/png", &png(60, 60, 3)).await.status, 201);
        // 拒否されたアップロードのファイルは残らない
        let files = std::fs::read_dir(server.state.config.media.root.join(ws.simple().to_string())).unwrap().count();
        assert_eq!(files, 3);
    })
    .await;
}

/// 同時配信の枠が空いていなければ、ファイルを開かずに 503 を返す。
#[tokio::test]
async fn serving_is_refused_when_no_slot_is_free() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.media.max_concurrent_serves = 0;
        let server = start(cfg).await;
        let path = format!(
            "/media/{}/{}.png",
            uuid::Uuid::new_v4().simple(),
            "a".repeat(32)
        );
        assert_eq!(
            request_bytes(&server, "GET", &path, &[], None).await.status,
            503
        );
    })
    .await;
}

/// 1つの接続元が使える同時配信の数には上限がある。ゆっくり受け取る相手がいても、ほかの接続元には配信する。
#[tokio::test]
async fn one_client_cannot_hold_every_slot() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.media.max_concurrent_serves_per_ip = 1;
        let server = start(cfg).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(
            deploy(&server, &token, "blog", &blog_manifest(), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let url = uploaded_image(&server, &root, ws).await;

        let slow = server
            .state
            .media_serves
            .try_acquire("198.18.0.7".parse().unwrap());
        assert!(slow.is_ok());
        let res = fetch_from(&server, &url, "198.18.0.7").await;
        assert_eq!(res.status, 429);
        assert!(res.header("retry-after").is_some());
        assert_eq!(fetch_from(&server, &url, "198.18.0.8").await.status, 200);
        drop(slow);
        assert_eq!(fetch_from(&server, &url, "198.18.0.7").await.status, 200);
    })
    .await;
}

/// ワークスペースのある組織が2つ以上あるとき、1つの組織のメディアで同時配信の枠を使い切れない。
#[tokio::test]
async fn one_organization_cannot_hold_every_slot() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.media.max_concurrent_serves = 4;
        let server = start(cfg).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(
            deploy(&server, &token, "blog", &blog_manifest(), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let url = uploaded_image(&server, &root, ws).await;
        let other_org = create_org(&server, &root, "other", "{}").await;
        let res = create_ws_in(&server, &root, other_org, "B").await;
        assert_eq!(res.status, 201, "{}", res.body);
        let other_ws = res.json_str("id").unwrap().parse().unwrap();
        let other_url = uploaded_image(&server, &root, other_ws).await;

        let tenant = workspace_db::lookup(&server.pool, ws)
            .await
            .unwrap()
            .unwrap()
            .tenant;
        let slots = &server.state.media_serves;
        let mut held: Vec<_> = (1..=3)
            .map_while(|n| slots.charge(slots.try_acquire([198, 18, 1, n].into()).ok()?, tenant))
            .collect();
        assert_eq!(held.len(), 3);
        let res = fetch_from(&server, &url, "198.18.0.7").await;
        assert_eq!(res.status, 503);
        assert!(res.header("retry-after").is_some());
        assert_eq!(
            fetch_from(&server, &other_url, "198.18.0.7").await.status,
            200
        );
        held.pop();
        assert_eq!(fetch_from(&server, &url, "198.18.0.7").await.status, 200);
    })
    .await;
}

/// 画像を1つアップロードして、配信のパスを返す。
async fn uploaded_image(server: &Server, s: &Login, ws: uuid::Uuid) -> String {
    uploaded_png(server, s, ws, &png(60, 60, 3)).await
}

/// 渡した PNG をアップロードして、配信のパスを返す。
async fn uploaded_png(server: &Server, s: &Login, ws: uuid::Uuid, bytes: &[u8]) -> String {
    let media = format!("/api/admin/workspaces/{ws}/media");
    let res = upload(server, &media, s, "image/png", bytes).await;
    assert_eq!(res.status, 201, "{}", res.body);
    path_of(&res.json_str("url").unwrap()).to_owned()
}

async fn fetch_from(server: &Server, path: &str, ip: &str) -> RawResp {
    request_bytes(server, "GET", path, &[("X-Forwarded-For", ip)], None).await
}

/// 変換が時間の上限を超えると 503 を返すが、変換は続けて保存し、次の要求にはそれを返す。
#[tokio::test]
async fn a_slow_transform_is_kept_for_the_next_request() {
    with_scratch(|app, migration| async move {
        let (uploader, slow) = uploader_and_slow_server(&app, &migration).await;
        let (root, token) = root_with_deploy_token(&uploader).await;
        assert_eq!(
            deploy(&uploader, &token, "blog", &blog_manifest(), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&uploader, &root, "A", "blog").await;
        let variant = format!(
            "{}?w=320&format=webp",
            uploaded_png(&uploader, &root, ws, &png(400, 200, 1)).await
        );
        let free = slow.state.media_transforms.available_permits();

        let res = request_bytes(&slow, "GET", &variant, &[], None).await;
        assert_eq!(res.status, 503);
        assert!(res.header("retry-after").is_some());
        wait_for_transforms(&slow, free).await;
        // 時間の上限は0のままなので、返るのは保存したもの
        let res = request_bytes(&slow, "GET", &variant, &[], None).await;
        assert_eq!(res.status, 200);
        assert_eq!(res.header("content-type"), Some("image/webp"));
    })
    .await;
}

/// 応答を返した後に続く変換の間に元の画像を削除したら、変換した画像を保存先に残さない。同じ変換は重ねて始めない。
#[tokio::test]
async fn a_slow_transform_of_deleted_media_is_not_kept() {
    with_scratch(|app, migration| async move {
        let (uploader, slow) = uploader_and_slow_server(&app, &migration).await;
        let (root, token) = root_with_deploy_token(&uploader).await;
        assert_eq!(
            deploy(&uploader, &token, "blog", &blog_manifest(), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&uploader, &root, "A", "blog").await;
        // 削除を確定するまでに変換が終わらない大きさ
        let path = uploaded_png(&uploader, &root, ws, &png(3000, 2000, 1)).await;
        let file = path.rsplit('/').next().unwrap();
        let db = workspace_db::lookup(&uploader.pool, ws)
            .await
            .unwrap()
            .unwrap();
        let free = slow.state.media_transforms.available_permits();

        // 確定するまでは、ほかからは削除されていないように見える
        let mut tx = workspace_db::begin(&uploader.pool, &db).await.unwrap();
        sqlx::query("UPDATE media SET deleted_at = now() WHERE file = $1")
            .bind(file)
            .execute(&mut *tx)
            .await
            .unwrap();
        let variant = format!("{path}?w=1920&format=webp");
        let res = request_bytes(&slow, "GET", &variant, &[], None).await;
        assert_eq!(res.status, 503);
        // 続いている間に求め直しても、同じ変換を重ねない
        let res = request_bytes(&slow, "GET", &variant, &[], None).await;
        assert_eq!(res.status, 503);
        assert_eq!(slow.state.media_transforms.available_permits(), free - 1);
        tx.commit().await.unwrap();
        assert!(slow.state.media_transforms.available_permits() < free);
        wait_for_transforms(&slow, free).await;
        let stem = file.split_once('.').unwrap().0;
        let root_dir = &slow.state.config.media.root;
        let kept = root_dir.join(format!("{}/variants/{stem}", ws.simple()));
        assert!(!kept.exists());
    })
    .await;
}

/// 同じDBと保存先を使う2つのサーバー。2つ目は画像の処理の時間の上限が0なので、変換は必ず時間切れになる。
async fn uploader_and_slow_server(
    app: &DatabaseConfig,
    migration: &DatabaseConfig,
) -> (Server, Server) {
    let cfg = config(app, migration);
    let mut slow = config(app, migration);
    slow.media = cfg.media.clone();
    slow.media.processing_timeout_seconds = 0;
    slow.media.max_concurrent_transforms = 2;
    (start(cfg).await, start(slow).await)
}

/// 続いている変換がすべて終わるまで待つ。
async fn wait_for_transforms(server: &Server, free: usize) {
    for _ in 0..600 {
        if server.state.media_transforms.available_permits() == free {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("transforms did not finish");
}

/// 接続元ごとの回数（R17）。上限を超えたら、ファイルを開かずに 429 を返す。0 なら数えない。
#[tokio::test]
async fn serving_is_limited_per_client() {
    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.media.requests_per_ip_per_minute = 2;
        let server = start(cfg).await;
        let path = format!(
            "/media/{}/{}.png",
            uuid::Uuid::new_v4().simple(),
            "a".repeat(32)
        );
        for _ in 0..2 {
            assert_eq!(
                request_bytes(&server, "GET", &path, &[], None).await.status,
                404
            );
        }
        let res = request_bytes(&server, "GET", &path, &[], None).await;
        assert_eq!(res.status, 429);
        assert!(res.header("retry-after").is_some());
    })
    .await;

    with_scratch(|app, migration| async move {
        let mut cfg = config(&app, &migration);
        cfg.media.requests_per_ip_per_minute = 0;
        let server = start(cfg).await;
        let path = format!(
            "/media/{}/{}.png",
            uuid::Uuid::new_v4().simple(),
            "b".repeat(32)
        );
        for _ in 0..5 {
            assert_eq!(
                request_bytes(&server, "GET", &path, &[], None).await.status,
                404
            );
        }
    })
    .await;
}

/// 配信は、そのたびに DB で削除されていないかを照合する（原則3）。保存先からファイルを消せなかったときも、
/// 削除したメディアは元の画像も変換した画像も返さず、消すことはジョブで後からやり直す。
#[tokio::test]
async fn deleted_media_is_not_served_even_if_the_file_remains() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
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
        let media = format!("/api/admin/workspaces/{ws}/media");
        let ws_dir = server.state.config.media.root.join(ws.simple().to_string());
        let mut uploaded = Vec::new();
        for seed in [1, 2] {
            let res = upload(&server, &media, &editor, "image/png", &png(400, 200, seed)).await;
            assert_eq!(res.status, 201, "{}", res.body);
            let info = parse(&res);
            let path = path_of(info["url"].as_str().unwrap()).to_owned();
            let file = path.rsplit('/').next().unwrap().to_owned();
            uploaded.push((info["id"].as_str().unwrap().to_owned(), path, file));
        }

        // 削除の印だけが付き、ファイルが残っている（消す前に止まった）: どちらも返さない
        let (_, path, file) = &uploaded[0];
        let variant = format!("{path}?w=320&format=webp");
        assert_eq!(
            request_bytes(&server, "GET", &variant, &[], None)
                .await
                .status,
            200
        );
        let db = yomi_server::workspace_db::lookup(&server.pool, ws)
            .await
            .unwrap()
            .unwrap();
        let mut tx = yomi_server::workspace_db::begin(&server.pool, &db)
            .await
            .unwrap();
        sqlx::query("UPDATE media SET deleted_at = now() WHERE file = $1")
            .bind(file)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(ws_dir.join(file).exists());
        assert_eq!(
            request_bytes(&server, "GET", path, &[], None).await.status,
            404
        );
        assert_eq!(
            request_bytes(&server, "GET", &variant, &[], None)
                .await
                .status,
            404
        );

        // 保存先から消せない（変換した画像の置き場所をファイルでふさぐ）: 削除は終わり、返さず、ジョブで後から消す
        let (id, path, file) = &uploaded[1];
        let stem = file.split_once('.').unwrap().0;
        std::fs::create_dir_all(ws_dir.join("variants")).unwrap();
        std::fs::write(ws_dir.join("variants").join(stem), b"blocks removal").unwrap();
        let res = send(&server, "DELETE", &format!("{media}/{id}"), &editor, None).await;
        assert_eq!(res.status, 204, "{}", res.body);
        assert_eq!(
            request_bytes(&server, "GET", path, &[], None).await.status,
            404
        );
        let queued = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM yomi.jobs WHERE kind = 'media_removal'",
            )
            .fetch_one(&server.pool)
            .await
            .unwrap()
        };
        assert_eq!(queued().await, 1);
        std::fs::remove_file(ws_dir.join("variants").join(stem)).unwrap();
        // やり直しは間隔を空けてから行うので、待つ代わりに実行の時刻を今にする
        sqlx::query("UPDATE yomi.jobs SET run_at = now() WHERE kind = 'media_removal'")
            .execute(&server.pool)
            .await
            .unwrap();
        assert!(worker::run_once(&server.state).await.unwrap());
        assert_eq!(queued().await, 0);
    })
    .await;
}
