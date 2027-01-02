//! 公開: メディアの配信と、画像の変換（13-security.md「メディア」「画像の変換」）。
//!
//! | メソッド | パス | 内容 |
//! |---|---|---|
//! | GET | /media/{ws}/{file} | 配信（認証なし。名前はランダムで推測できない） |
//! | GET | /media/{ws}/{file}?w=640&format=webp | 幅と形式を変えた画像（`format` を省けば元の形式） |
//!
//! - 応答には、スクリプトの実行を禁じるヘッダー（CSPの sandbox、nosniff）を必ず付ける（INV-MED-03）。変換した画像も同じ。
//! - 配信はファイルを少しずつ送る（全体をメモリに読まない）。同時に配信する数（全体・接続元ごと・組織ごと。`media::slots`）と、
//!   送る時間（`media::serve`）に上限を付ける。
//! - 幅は設定の一覧（`media.transform_widths`）の中からだけ選べる。一覧にない幅、WebP 以外の形式は断る（INV-MED-07）。
//! - 一度作った画像は保存して次から返す。変換は同時に行う数に上限を付け、超えたら待たせずに 503 を返す（INV-MED-08）。
//!   変換にも、アップロードのときと同じ画素数と時間の上限を当てる。時間を超えたら 503 を返すが、変換は最後まで続けて保存し、
//!   次からはそれを返す。
//! - 変換した画像は、返すたびに元のファイルがあるかを確かめる。元を削除したら、保存したものが残っていても返さない
//!   （原則3、INV-MED-09）。
//! - 下書きや非公開の記事で使っているメディアも、URLを知っていれば取得できる（13-security.md「メディア」）。
//! - 保存先に届かない（S3互換の保存先が止まっているなど）ときは 503。ローカルに代わりに置くことはしない（01-architecture.md「メディア」）。

use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio::sync::{OwnedSemaphorePermit, oneshot};
use uuid::Uuid;

use super::AppState;
use super::extract::ClientIp;
use crate::media::process::Format;
use crate::media::removal;
use crate::media::running::RunningMark;
use crate::media::serve;
use crate::media::slots::Full;
use crate::media::storage::{Opened, Variant};
use crate::media::store;
use crate::media::transform::{self, Output};
use crate::organization_slots::Tenant;
use crate::rate_limit::Subject;
use crate::workspace_db;

/// メディアの応答のヘッダー（INV-MED-03）。セキュリティヘッダーの共通の値より先に付ける。
const MEDIA_HEADERS: &[(&str, &str)] = &[
    ("content-security-policy", "default-src 'none'; sandbox"),
    ("x-content-type-options", "nosniff"),
    // 公開サイトから画像として読み込めるようにする
    ("cross-origin-resource-policy", "cross-origin"),
    // 削除したら取得できなくなるよう、長くはキャッシュさせない
    ("cache-control", "public, max-age=3600"),
    ("content-disposition", "inline"),
];

/// 配信か変換が混んでいて断ったときに、やり直すまで待ってもらう秒数。
const BUSY_RETRY_AFTER_SECONDS: u64 = 5;

/// 配信しなかった理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refused {
    NotFound,
    /// 配信か変換が混んでいる（やり直してもらう）。
    Busy,
    /// 削除されていないかを照合できない（DB に届かない）か、保存先に届かない（S3互換の保存先が止まっているなど）。
    Unavailable,
    Failed,
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND.into_response(),
            Self::Busy => {
                with_retry_after(StatusCode::SERVICE_UNAVAILABLE, BUSY_RETRY_AFTER_SECONDS)
            }
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            Self::Failed => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
}

/// 変換の指定（URL の問い合わせ）。
#[derive(Debug, Deserialize)]
pub struct VariantQuery {
    w: Option<String>,
    format: Option<String>,
}

pub async fn serve(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Path((ws, file)): Path<(String, String)>,
    Query(query): Query<VariantQuery>,
) -> Response {
    // 接続元ごとの回数（第三者の確認の R17）。帯域は別にリバースプロキシや CDN で守る
    let per_minute = state.config.media.requests_per_ip_per_minute;
    if per_minute > 0 {
        match state.count_request(Subject::MediaIp(ip), per_minute).await {
            Ok(Ok(())) => {}
            Ok(Err(retry_after)) => {
                return with_retry_after(StatusCode::TOO_MANY_REQUESTS, retry_after);
            }
            Err(e) => return e.into_response(),
        }
    }
    let Some((ws, format)) = store::served_file(&ws, &file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let variant = match variant_of(&state, &query, format) {
        Ok(v) => v,
        Err(status) => return status.into_response(),
    };
    let slot = match state.media_serves.try_acquire(ip) {
        Ok(slot) => slot,
        Err(Full::Client) => {
            return with_retry_after(StatusCode::TOO_MANY_REQUESTS, BUSY_RETRY_AFTER_SECONDS);
        }
        Err(Full::Instance) => return Refused::Busy.into_response(),
    };
    // 削除したメディアは、保存先にファイルが残っていても返さない（原則3）
    let tenant = match ensure_live(&state, ws, &file).await {
        Ok(tenant) => tenant,
        Err(refused) => return refused.into_response(),
    };
    let Some(slot) = state.media_serves.charge(slot, tenant) else {
        return Refused::Busy.into_response();
    };
    let opened = match variant {
        None => opened_or_refused(state.media_storage.open(ws, &file).await),
        Some(v) => transformed(&state, ws, &file, format, v).await,
    };
    let opened = match opened {
        Ok(o) => o,
        Err(refused) => {
            if refused == Refused::Busy {
                crate::metrics::transform_refused();
            }
            return refused.into_response();
        }
    };
    let served_format = variant.map_or(format, |(v, _)| v.format);
    let mut res = serve::file_body(opened.reader, opened.len, slot, serve::SendLimits::DEFAULT)
        .into_response();
    with_media_headers(&mut res, served_format);
    res
}

/// 変換の指定を確かめる。指定がなければ None（元のファイル）。幅は一覧にあるものだけ（INV-MED-07）。
fn variant_of(
    state: &AppState,
    query: &VariantQuery,
    source: Format,
) -> Result<Option<(Variant, Output)>, StatusCode> {
    let Some(w) = query.w.as_deref() else {
        // 幅のない形式だけの指定は受け付けない（作られる画像の種類を増やさない）
        return if query.format.is_some() {
            Err(StatusCode::BAD_REQUEST)
        } else {
            Ok(None)
        };
    };
    // 数字だけを受け付ける（`+200` や `200px` は断る）
    let width = (!w.is_empty() && w.bytes().all(|b| b.is_ascii_digit()))
        .then(|| w.parse::<u32>().ok())
        .flatten()
        .filter(|w| state.config.media.transform_widths.contains(w))
        .ok_or(StatusCode::BAD_REQUEST)?;
    let output = Output::from_query(query.format.as_deref()).ok_or(StatusCode::BAD_REQUEST)?;
    Ok(Some((
        Variant {
            width,
            format: output.format(source),
        },
        output,
    )))
}

/// 変換した画像を読み始める。保存したものがなければ作って保存する。元がなければ 404。
async fn transformed(
    state: &AppState,
    ws: Uuid,
    file: &str,
    source_format: Format,
    (variant, output): (Variant, Output),
) -> Result<Opened, Refused> {
    let storage = &state.media_storage;
    // 元が削除されていないことは、呼ぶ前に DB で照合している（INV-MED-09）
    match storage.open_variant(ws, file, variant).await {
        Ok(Some(opened)) => return Ok(opened),
        Ok(None) => {}
        // 読めなければ作り直す
        Err(e) => tracing::error!("cannot open transformed image: {e:#}"),
    }
    let key = (ws, file.to_owned(), variant);
    // 時間の上限を超えて続いている同じ変換があれば、重ねて始めない
    if state.running_transforms.is_overdue(&key) {
        return Err(Refused::Busy);
    }
    // 同時に行う変換の数の上限。待たせずに断る（INV-MED-08）。元を読む前に取る（断る要求でメモリを使わない）
    let Ok(slot) = state.media_transforms.clone().try_acquire_owned() else {
        return Err(Refused::Busy);
    };
    let media = &state.config.media;
    let source = match storage.read(ws, file, media.max_file_bytes).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Err(Refused::NotFound),
        Err(e) => return Err(unavailable("cannot read media file", &e)),
    };
    let job = Transform {
        ws,
        file: file.to_owned(),
        source,
        source_format,
        variant,
        output,
    };
    let limit = Duration::from_secs(u64::from(media.processing_timeout_seconds));
    let mark = state.running_transforms.start(key, Instant::now() + limit);
    let (finished, transformed) = oneshot::channel();
    // 応答を待つ時間が過ぎても、要求が切れても、変換と保存は最後まで続ける。変換のスレッドは止められないので、結果を
    // 捨てると、時間のかかる画像は求められるたびに同じ変換を繰り返し、いつまでも返せない
    let made = tokio::spawn(job.run(state.clone(), slot, mark, finished));
    // 時間の上限は変換にだけ当てる。保存先への書き込みには、保存先の時間の上限がある
    if tokio::time::timeout(limit, transformed).await.is_err() {
        return Err(Refused::Busy);
    }
    let bytes = made.await.map_err(|e| {
        tracing::error!("image transform stopped: {e}");
        Refused::Failed
    })??;
    Ok(Opened {
        len: bytes.len() as u64,
        reader: Box::pin(std::io::Cursor::new(bytes)),
    })
}

/// 画像の変換1件。
struct Transform {
    ws: Uuid,
    file: String,
    source: Vec<u8>,
    source_format: Format,
    variant: Variant,
    output: Output,
}

impl Transform {
    /// 変換して保存する。枠は、変換と保存が終わるまで持ち続ける（応答を返した後に続くものも、同時に行う数に数える。INV-MED-08）。
    /// 変換が終わったら（失敗でも）`finished` で知らせる。
    async fn run(
        self,
        state: AppState,
        slot: OwnedSemaphorePermit,
        mark: RunningMark,
        finished: oneshot::Sender<()>,
    ) -> Result<Vec<u8>, Refused> {
        let _held = (slot, mark);
        let Self {
            ws,
            file,
            source,
            source_format,
            variant,
            output,
        } = self;
        let max_pixels = state.config.media.max_pixels;
        let transformed = tokio::task::spawn_blocking(move || {
            transform::transform(&source, source_format, variant.width, output, max_pixels)
        });
        let transformed = transformed.await;
        // 時間切れか切断で、もう待っていないこともある
        let _ = finished.send(());
        let bytes = match transformed {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(rejected)) => {
                // 保存した画像は検査してエンコードし直したものなので、ここには来ないはず
                tracing::error!("cannot transform media file: {rejected:?}");
                return Err(Refused::Failed);
            }
            Err(e) => {
                tracing::error!("image transform stopped: {e}");
                return Err(Refused::Failed);
            }
        };
        // 変換の間に元が削除されていたら、保存しない
        ensure_live(&state, ws, &file).await?;
        let storage = &state.media_storage;
        if let Err(e) = storage.put_variant(ws, &file, variant, &bytes).await {
            // 保存できなくても、作った画像は返す（次の要求でまた作る）
            tracing::error!("cannot save transformed image: {e:#}");
        }
        // 保存の間に元が削除されていたら、作ったものを消して返さない
        if let Err(refused) = ensure_live(&state, ws, &file).await {
            if refused == Refused::NotFound {
                removal::remove_or_retry(&state.pool, &state.keys, storage, ws, Some(&file)).await;
            }
            return Err(refused);
        }
        Ok(bytes)
    }
}

/// 削除されていないメディアのファイルかを、DB で照合する（原則3。保存先にファイルがあるかは信用しない）。
/// ワークスペースが削除されていれば見つからない。あれば、ワークスペースの属する組織を返す。
async fn ensure_live(state: &AppState, ws: Uuid, file: &str) -> Result<Option<Tenant>, Refused> {
    let live = async {
        let Some(db) = workspace_db::lookup(&state.pool, ws).await? else {
            return anyhow::Ok(None);
        };
        let mut tx = workspace_db::begin(&state.pool, &db).await?;
        let live = store::is_live_file(&mut tx, file).await?;
        Ok(live.then_some(db.tenant))
    }
    .await;
    match live {
        Ok(Some(tenant)) => Ok(tenant),
        Ok(None) => Err(Refused::NotFound),
        Err(e) => Err(unavailable("cannot check media record", &e)),
    }
}

fn opened_or_refused(opened: anyhow::Result<Option<Opened>>) -> Result<Opened, Refused> {
    match opened {
        Ok(Some(opened)) => Ok(opened),
        Ok(None) => Err(Refused::NotFound),
        Err(e) => Err(unavailable("cannot open media file", &e)),
    }
}

/// DB か保存先に届かなかったことを記録して、503 にする（13-security.md「メディア」。S3互換の保存先が止まっているなど）。
fn unavailable(what: &str, e: &anyhow::Error) -> Refused {
    tracing::error!("{what}: {e:#}");
    Refused::Unavailable
}

fn with_retry_after(status: StatusCode, seconds: u64) -> Response {
    let mut res = status.into_response();
    if let Ok(v) = HeaderValue::from_str(&seconds.to_string()) {
        res.headers_mut().insert(header::RETRY_AFTER, v);
    }
    res
}

fn with_media_headers(res: &mut Response, format: Format) {
    let headers = res.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(format.content_type()),
    );
    for (name, value) in MEDIA_HEADERS {
        headers.insert(*name, HeaderValue::from_static(value));
    }
}
