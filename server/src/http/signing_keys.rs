//! 公開版の署名の公開鍵の一覧（06-corrections-and-freshness.md「改ざんの検知」、INV-SIG-01, 03）。
//!
//! | メソッド | パス | 内容 | 権限 |
//! |---|---|---|---|
//! | GET | /.well-known/yomi-signing-keys/{ws} | ワークスペースの公開鍵の一覧（`{keys: [...]}`。使い終えた鍵も含む） | なし（公開） |
//!
//! - 公開鍵だけを返し、秘密鍵の列は読まない（INV-SIG-02）。
//! - ワークスペースIDを知らなければ見られない。ないワークスペースにも空の一覧を返し、ワークスペースがあるかどうかを漏らさない。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use uuid::Uuid;

use super::{ApiError, AppState};
use crate::signing::{self, PublicKey};

/// 共有のキャッシュに置いてよい時間。鍵を入れ替えた後、新しい鍵が届くまでの遅れはこの長さまで。
const CACHE_CONTROL: &str = "public, max-age=60";

#[derive(Serialize)]
struct Keys {
    keys: Vec<PublicKey>,
}

pub async fn well_known(
    State(state): State<AppState>,
    Path(ws): Path<String>,
) -> Result<Response, ApiError> {
    let ws = Uuid::parse_str(&ws).map_err(|_| ApiError::not_found())?;
    let keys = signing::public_keys(&state.pool, ws).await?;
    let mut res = Json(Keys { keys }).into_response();
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL),
    );
    Ok(res)
}
