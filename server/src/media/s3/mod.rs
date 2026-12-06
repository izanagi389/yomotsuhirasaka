//! S3互換のメディアの保存先（01-architecture.md「メディア」、13-security.md「メディア」「外部への送信」）。
//!
//! - 鍵の並びはローカルと同じ（`<ワークスペースIDの32桁>/<名前>`、変換した画像は `…/variants/<元の名前>/<幅>.<拡張子>`）。
//!   rclone などでそのまま移せる。
//! - 署名（SigV4）は rusty-s3 で、期限の短い署名付きの URL を作る。送信は外部への送信の共通の仕組み（`egress`）だけで行う。
//!   署名付きの URL は、そのまま使えば保存先を読み書きできるので、ログやエラーの文に出さない（状態コードと種類だけ）。
//! - 鍵は設定の固定のものだけを使う。環境変数やクラウドのメタデータサーバーからは取らない。
//! - やり直しは、読み出し（GET・HEAD）が接続できなかったときに1回だけ。保存先に届かないときは失敗を返す
//!   （配信は 503。ローカルに代わりに置くことはしない）。

mod reader;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use hyper::Method;
use hyper::header::{CONTENT_LENGTH, HeaderName, HeaderValue};
use rusty_s3::actions::{DeleteObjects, ListObjectsV2, ObjectIdentifier};
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use tokio::io::AsyncReadExt as _;

use super::storage::Opened;
use crate::config::S3Config;
use crate::egress::{Egress, EgressError, EgressRequest, EgressResponse, StreamLimits};

/// 署名付きの URL の有効期限。送る直前に作るので短くてよい（漏れても長くは使えない）。
const SIGNED_URL_LIFETIME: Duration = Duration::from_secs(60);
/// 読み出し（GET）の上限。配信の途中で保存先が止まっても、いつまでも待たない。
const READ_FIRST_BYTE: Duration = Duration::from_secs(10);
const READ_IDLE: Duration = Duration::from_secs(10);
const READ_TOTAL: Duration = Duration::from_secs(60);
/// 一覧・まとめて削除の応答の本文の上限（1000件の鍵の XML が収まる大きさ）。
const MAX_XML_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// まとめて削除できる鍵の数の上限（S3 の `DeleteObjects` の上限）。
const DELETE_BATCH: usize = 1000;

/// S3互換の保存先。
#[derive(Clone)]
pub struct S3 {
    inner: Arc<Inner>,
}

struct Inner {
    bucket: Bucket,
    credentials: Credentials,
    egress: Egress,
}

/// 鍵は出さない（バケットの名前と接続先だけ）。
impl std::fmt::Debug for S3 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3")
            .field("bucket", &self.inner.bucket.name())
            .field("base_url", &self.inner.bucket.base_url().as_str())
            .finish_non_exhaustive()
    }
}

impl S3 {
    /// 設定から作る（通信はしない）。秘密のキーはファイルから読む。
    pub fn new(config: &S3Config, egress: Egress) -> Result<Self> {
        let secret = std::fs::read_to_string(&config.secret_access_key_file)
            .context("cannot read media.s3.secret_access_key_file")?;
        let endpoint = config
            .endpoint
            .parse()
            .context("media.s3.endpoint is not a URL")?;
        let style = if config.path_style {
            UrlStyle::Path
        } else {
            UrlStyle::VirtualHost
        };
        let bucket = Bucket::new(
            endpoint,
            style,
            config.bucket.clone(),
            config.region.clone(),
        )
        .context("invalid media.s3 settings")?;
        Ok(Self {
            inner: Arc::new(Inner {
                bucket,
                credentials: Credentials::new(
                    config.access_key_id.clone(),
                    secret.trim().to_owned(),
                ),
                egress,
            }),
        })
    }

    pub async fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
        let url = self
            .inner
            .bucket
            .put_object(Some(&self.inner.credentials), key);
        let res = self
            .send(EgressRequest {
                body: bytes.to_vec(),
                ..request(Method::PUT, &url)
            })
            .await
            .context("cannot write media object")?;
        expect_success(res.status, "cannot write media object")
    }

    /// 読み始める。なければ None。
    pub async fn open(&self, key: &str) -> Result<Option<Opened>> {
        let limits = StreamLimits {
            first_byte: READ_FIRST_BYTE,
            idle: READ_IDLE,
            total: READ_TOTAL,
            // 読む量は、応答の長さで切る（下の `take`）。大きさの上限は呼ぶ側が決める（ローカルと同じ）
            max_body_bytes: usize::MAX,
        };
        let stream = retry_once(|| async {
            let url = self
                .inner
                .bucket
                .get_object(Some(&self.inner.credentials), key);
            self.inner
                .egress
                .send_streaming(request(Method::GET, &url), limits)
                .await
        })
        .await
        .context("cannot read media object")?;
        match stream.status() {
            404 => Ok(None),
            200 => {
                let len = stream
                    .headers()
                    .get(CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .context("media object has no length")?;
                Ok(Some(Opened {
                    len,
                    // 長さより多く届いても、長さより先は読まない（配信の Content-Length と食い違わせない）
                    reader: Box::pin(reader::StreamReader::new(stream).take(len)),
                }))
            }
            status => bail!("cannot read media object: status {status}"),
        }
    }

    pub async fn exists(&self, key: &str) -> Result<bool> {
        let res = retry_once(|| async {
            let url = self
                .inner
                .bucket
                .head_object(Some(&self.inner.credentials), key);
            self.send(request(Method::HEAD, &url)).await
        })
        .await
        .context("cannot read media object metadata")?;
        match res.status {
            200 => Ok(true),
            404 => Ok(false),
            status => bail!("cannot read media object metadata: status {status}"),
        }
    }

    /// 消す（もうなければ何もしない）。
    pub async fn remove(&self, key: &str) -> Result<()> {
        let url = self
            .inner
            .bucket
            .delete_object(Some(&self.inner.credentials), key);
        let res = self
            .send(request(Method::DELETE, &url))
            .await
            .context("cannot remove media object")?;
        match res.status {
            // S3 は、ない鍵を消しても 204 を返す。互換のサーバーには 404 を返すものもある
            200 | 204 | 404 => Ok(()),
            status => bail!("cannot remove media object: status {status}"),
        }
    }

    /// `prefix`（`/` で終わる）の下をすべて消す。一覧を続きの印でたどり、1ページ（最大1000件）ずつまとめて消す。
    pub async fn remove_all(&self, prefix: &str) -> Result<()> {
        let mut token: Option<String> = None;
        loop {
            let page = self.list_page(prefix, token.as_deref()).await?;
            let keys: Vec<String> = page.contents.into_iter().map(|c| c.key).collect();
            for batch in keys.chunks(DELETE_BATCH) {
                self.delete_batch(batch).await?;
            }
            match page.next_continuation_token {
                // 続きの印が前と同じなら、いつまでも終わらないので止める
                Some(next) if token.as_ref() != Some(&next) => token = Some(next),
                Some(_) => bail!("cannot list media objects: the listing does not advance"),
                None => return Ok(()),
            }
        }
    }

    /// `prefix` の下の鍵の一覧の1ページ。
    async fn list_page(
        &self,
        prefix: &str,
        token: Option<&str>,
    ) -> Result<rusty_s3::actions::ListObjectsV2Response> {
        let mut action: ListObjectsV2<'_> = self
            .inner
            .bucket
            .list_objects_v2(Some(&self.inner.credentials));
        action.with_prefix(prefix);
        if let Some(t) = token {
            action.with_continuation_token(t.to_owned());
        }
        let res = self
            .send(EgressRequest {
                read_body_limit: Some(MAX_XML_RESPONSE_BYTES),
                ..request(Method::GET, &action)
            })
            .await
            .context("cannot list media objects")?;
        let body = xml_body(&res, "cannot list media objects")?;
        ListObjectsV2::parse_response(body)
            .map_err(|_| anyhow::anyhow!("cannot read the list of media objects"))
    }

    async fn delete_batch(&self, keys: &[String]) -> Result<()> {
        let objects: Vec<ObjectIdentifier> = keys
            .iter()
            .map(|k| ObjectIdentifier::new(k.clone()))
            .collect();
        let mut action: DeleteObjects<'_, _> = self
            .inner
            .bucket
            .delete_objects(Some(&self.inner.credentials), objects.iter());
        // 消せたものは返さず、消せなかったものだけを返してもらう
        action.set_quiet(true);
        let req = request(Method::POST, &action);
        let (body, md5) = action.body_with_md5();
        let md5 = HeaderValue::from_str(&md5).context("cannot remove media objects")?;
        let res = self
            .send(EgressRequest {
                headers: vec![(HeaderName::from_static("content-md5"), md5)],
                body: body.into_bytes(),
                read_body_limit: Some(MAX_XML_RESPONSE_BYTES),
                ..req
            })
            .await
            .context("cannot remove media objects")?;
        let body = xml_body(&res, "cannot remove media objects")?;
        let result = rusty_s3::actions::DeleteObjectsResponse::parse(body)
            .map_err(|_| anyhow::anyhow!("cannot read the result of removing media objects"))?;
        if !result.errors.is_empty() {
            // 鍵や相手の文は出さず、数と種類だけ
            let codes: std::collections::BTreeSet<&str> =
                result.errors.iter().map(|e| e.code.as_str()).collect();
            bail!(
                "cannot remove {} media objects ({})",
                result.errors.len(),
                codes.into_iter().collect::<Vec<_>>().join(", ")
            );
        }
        Ok(())
    }

    async fn send(&self, req: EgressRequest) -> Result<EgressResponse, EgressError> {
        self.inner.egress.send(req).await
    }
}

/// 署名付きの URL への、本文もヘッダーもない要求（署名は送る直前に作る）。
fn request<'a>(method: Method, action: &impl S3Action<'a>) -> EgressRequest {
    EgressRequest {
        method,
        url: action.sign(SIGNED_URL_LIFETIME).into(),
        headers: Vec::new(),
        body: Vec::new(),
        read_body_limit: None,
    }
}

/// 接続できなかった（名前解決を含む）ときだけ、1回だけやり直す。読み出しにだけ使う（書き込みは二重にしない）。
async fn retry_once<T, F, Fut>(mut send: F) -> Result<T, EgressError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, EgressError>>,
{
    match send().await {
        Err(EgressError::ConnectFailed | EgressError::DnsFailed) => send().await,
        other => other,
    }
}

fn expect_success(status: u16, what: &str) -> Result<()> {
    if (200..300).contains(&status) {
        Ok(())
    } else {
        bail!("{what}: status {status}")
    }
}

/// 成功した応答の XML の本文。
fn xml_body<'a>(res: &'a EgressResponse, what: &str) -> Result<&'a str> {
    expect_success(res.status, what)?;
    std::str::from_utf8(res.body.as_deref().unwrap_or_default())
        .map_err(|_| anyhow::anyhow!("{what}: the response is not text"))
}
