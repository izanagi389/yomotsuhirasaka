//! S3互換のメディアの保存先の結合テスト（本物の S3互換のサーバー。CI と手元では SeaweedFS）。
//!
//! 環境変数 `YOMI_TEST_S3_ENDPOINT`（と `_BUCKET`・`_ACCESS_KEY_ID`・`_SECRET_ACCESS_KEY`）があるときだけ実行する。
//! HTTP のサーバーを通すテストは、`YOMI_TEST_PG_SUPERUSER_URL` も要る。

mod common;

use std::path::PathBuf;

use common::content::*;
use common::server::*;
use common::with_scratch;
use image::ImageFormat;
use tokio::io::AsyncReadExt as _;
use uuid::Uuid;
use yomi_server::config::{Config, DatabaseConfig, S3Config};
use yomi_server::media::process::Format;
use yomi_server::media::storage::{Storage, Variant};

/// テスト用の S3互換のサーバー。
struct TestS3 {
    endpoint: String,
    bucket: String,
    access_key_id: String,
    secret: String,
}

impl TestS3 {
    fn from_env() -> Option<Self> {
        let var = |name: &str| std::env::var(name).ok().filter(|s| !s.is_empty());
        let Some(endpoint) = var("YOMI_TEST_S3_ENDPOINT") else {
            eprintln!("skipped: YOMI_TEST_S3_ENDPOINT is not set");
            return None;
        };
        Some(Self {
            endpoint,
            bucket: var("YOMI_TEST_S3_BUCKET").expect("YOMI_TEST_S3_BUCKET"),
            access_key_id: var("YOMI_TEST_S3_ACCESS_KEY_ID").expect("YOMI_TEST_S3_ACCESS_KEY_ID"),
            secret: var("YOMI_TEST_S3_SECRET_ACCESS_KEY").expect("YOMI_TEST_S3_SECRET_ACCESS_KEY"),
        })
    }

    /// 接続先のホストとポート（外部への送信の例外に入れる）。
    fn host_port(&self) -> String {
        let url = url::Url::parse(&self.endpoint).expect("YOMI_TEST_S3_ENDPOINT is a URL");
        format!(
            "{}:{}",
            url.host_str().expect("endpoint has a host"),
            url.port_or_known_default().expect("endpoint has a port")
        )
    }

    /// `config` の保存先をこのサーバーにする。`secret` は秘密のキーのファイルに書く値。
    fn apply(&self, config: &mut Config, endpoint: &str, secret: &str, allow_internal: bool) {
        let file = secret_file(secret);
        config.media.s3 = Some(S3Config {
            endpoint: endpoint.to_owned(),
            bucket: self.bucket.clone(),
            region: "us-east-1".to_owned(),
            path_style: true,
            access_key_id: self.access_key_id.clone(),
            secret_access_key_file: file,
        });
        if allow_internal {
            config.egress.internal_destination_exceptions = vec![self.host_port()];
        }
    }
}

fn secret_file(secret: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("yomi-test-s3-secret-{}", Uuid::new_v4().simple()));
    std::fs::write(&path, secret).unwrap();
    path
}

/// DB に接続しない保存先だけのテストに使う設定（DB の接続先は使われない）。
fn storage_config() -> Config {
    let db = DatabaseConfig {
        url: "postgres://unused@127.0.0.1/unused".to_owned(),
        password: "unused".to_owned(),
    };
    config(&db, &db)
}

fn storage(s3: &TestS3, endpoint: &str, secret: &str, allow_internal: bool) -> Storage {
    let mut cfg = storage_config();
    s3.apply(&mut cfg, endpoint, secret, allow_internal);
    let egress = yomi_server::egress::Egress::from_config(&cfg.egress).unwrap();
    Storage::from_config(&cfg.media, Some(&egress)).unwrap()
}

async fn read_all(storage: &Storage, ws: Uuid, name: &str) -> Option<Vec<u8>> {
    let mut opened = storage.open(ws, name).await.unwrap()?;
    let mut out = Vec::new();
    opened.reader.read_to_end(&mut out).await.unwrap();
    assert_eq!(opened.len, u64::try_from(out.len()).unwrap());
    Some(out)
}

fn name() -> String {
    format!("{}.png", Uuid::new_v4().simple())
}

const W320: Variant = Variant {
    width: 320,
    format: Format::Webp,
};
const W640: Variant = Variant {
    width: 640,
    format: Format::Webp,
};

/// 書く・読む・あるか・消す。変換した画像は元と一緒に消え、ワークスペースを消せば、その下がすべて消える。
#[tokio::test]
async fn storing_reading_and_removing_objects() {
    let Some(s3) = TestS3::from_env() else { return };
    let storage = storage(&s3, &s3.endpoint, &s3.secret, true);
    let (ws, other_ws) = (Uuid::new_v4(), Uuid::new_v4());
    let (a, b) = (name(), name());
    // 大きめのファイル（何回かに分けて届く）
    let big: Vec<u8> = (0..3 * 1024 * 1024)
        .map(|i: u32| i.to_le_bytes()[0] ^ 0x5a)
        .collect();

    assert!(!storage.exists(ws, &a).await.unwrap());
    assert!(read_all(&storage, ws, &a).await.is_none());
    storage.put(ws, &a, &big).await.unwrap();
    storage.put(ws, &b, b"second").await.unwrap();
    storage.put(other_ws, &a, b"other workspace").await.unwrap();
    assert!(storage.exists(ws, &a).await.unwrap());
    assert_eq!(read_all(&storage, ws, &a).await.unwrap(), big);
    assert_eq!(
        read_all(&storage, other_ws, &a).await.unwrap(),
        b"other workspace"
    );

    // 変換した画像
    storage.put_variant(ws, &a, W320, b"w320").await.unwrap();
    storage.put_variant(ws, &a, W640, b"w640").await.unwrap();
    storage.put_variant(ws, &b, W320, b"b320").await.unwrap();
    let mut got = Vec::new();
    storage
        .open_variant(ws, &a, W640)
        .await
        .unwrap()
        .unwrap()
        .reader
        .read_to_end(&mut got)
        .await
        .unwrap();
    assert_eq!(got, b"w640");
    storage.remove_variants(ws, &b).await.unwrap();
    assert!(storage.open_variant(ws, &b, W320).await.unwrap().is_none());
    assert!(storage.exists(ws, &b).await.unwrap());

    // 元を消すと、変換した画像も消える。もうないものを消しても失敗しない
    storage.remove(ws, &a).await.unwrap();
    assert!(!storage.exists(ws, &a).await.unwrap());
    assert!(storage.open_variant(ws, &a, W320).await.unwrap().is_none());
    assert!(storage.open_variant(ws, &a, W640).await.unwrap().is_none());
    storage.remove(ws, &a).await.unwrap();

    // ワークスペースを消すと、その下だけが消える
    storage.put_variant(ws, &b, W320, b"b320").await.unwrap();
    storage.remove_workspace(ws).await.unwrap();
    assert!(!storage.exists(ws, &b).await.unwrap());
    assert!(storage.open_variant(ws, &b, W320).await.unwrap().is_none());
    assert!(storage.exists(other_ws, &a).await.unwrap());
    storage.remove_workspace(other_ws).await.unwrap();
    storage.remove_workspace(other_ws).await.unwrap();
}

/// 届かない・内部の宛先を例外に入れていない・鍵が違うときは、失敗を返す（ないものとは扱わない）。
#[tokio::test]
async fn unreachable_refused_or_unauthorized_storage_fails() {
    let Some(s3) = TestS3::from_env() else { return };
    let ws = Uuid::new_v4();
    let cases = [
        // 何も待ち受けていないポート
        (
            "unreachable",
            storage(&s3, "http://127.0.0.1:1", &s3.secret, true),
        ),
        // 内部の宛先を例外に入れていない（外部への送信の共通の仕組みが断る）
        ("internal", storage(&s3, &s3.endpoint, &s3.secret, false)),
        (
            "wrong secret",
            storage(&s3, &s3.endpoint, "not-the-secret", true),
        ),
    ];
    for (what, storage) in cases {
        assert!(storage.put(ws, &name(), b"x").await.is_err(), "{what}: put");
        assert!(storage.exists(ws, &name()).await.is_err(), "{what}: exists");
        assert!(storage.open(ws, &name()).await.is_err(), "{what}: open");
    }
}

/// サーバーを通して、アップロード・配信・削除が S3互換の保存先で動く。保存先に届かなければ 503 を返す。
#[tokio::test]
async fn serving_media_from_s3_and_503_when_it_is_down() {
    let Some(s3) = TestS3::from_env() else { return };
    with_scratch(|app, migration| async move {
        let mut up = config(&app, &migration);
        s3.apply(&mut up, &s3.endpoint, &s3.secret, true);
        let server = start(up).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(
            deploy(&server, &token, "blog", &blog_manifest(), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&server, &root, "S3", "blog").await;
        create_user(&server.pool, "editor@example.test", false).await;
        add_member(&server, ws, "editor@example.test", "editor").await;
        let editor = login(&server, "editor@example.test", PASSWORD).await;
        let media = format!("/api/admin/workspaces/{ws}/media");

        let res = upload(&server, &media, &editor, "image/png", &png(400, 200, 1)).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let uploaded: serde_json::Value = serde_json::from_str(&res.body).unwrap();
        let url = uploaded["url"].as_str().unwrap();
        let id = uploaded["id"].as_str().unwrap();
        let path = url
            .strip_prefix("https://yomi.example.test")
            .unwrap()
            .to_owned();
        let res = request_bytes(&server, "GET", &path, &[], None).await;
        assert_eq!(res.status, 200);
        // アップロードした画像は付加情報を落として書き直すので、中身ではなく形式と大きさを見る
        assert_eq!(
            image::load_from_memory(&res.body)
                .map(|i| (i.width(), i.height()))
                .ok(),
            Some((400, 200))
        );
        // 変換した画像も S3 に置いて配信する
        let res = request_bytes(
            &server,
            "GET",
            &format!("{path}?w=320&format=webp"),
            &[],
            None,
        )
        .await;
        assert_eq!(res.status, 200);
        assert_eq!(image::guess_format(&res.body).unwrap(), ImageFormat::WebP);

        // 保存先に届かないサーバー（同じ DB）: 配信もアップロードも 503（ないものとして 404 にしない）
        let mut down = config(&app, &migration);
        s3.apply(&mut down, "http://127.0.0.1:1", &s3.secret, true);
        let down = start(down).await;
        let editor_down = login(&down, "editor@example.test", PASSWORD).await;
        assert_eq!(
            request_bytes(&down, "GET", &path, &[], None).await.status,
            503
        );
        let res = upload(&down, &media, &editor_down, "image/png", &png(400, 200, 1)).await;
        assert_eq!(
            (res.status, res.json_str("error").as_deref()),
            (503, Some("media_storage_unavailable")),
            "{}",
            res.body
        );

        // 削除すると、元のファイルも変換した画像も配信されなくなる
        let res = send(&server, "DELETE", &format!("{media}/{id}"), &editor, None).await;
        assert_eq!(res.status, 204, "{}", res.body);
        assert_eq!(
            request_bytes(&server, "GET", &path, &[], None).await.status,
            404
        );
    })
    .await;
}
