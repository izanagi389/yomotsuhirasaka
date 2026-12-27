//! リクエストの本文を受け取る時間の上限（13-security.md「入口の上限」、2026-12-27）。
//!
//! 処理時間の上限をかけない経路（デプロイ、取り込み、テンプレートの切り替え）でも、本文をわざと遅く送って
//! 受付の枠を持ち続けられないようにする。本文を受け取り終えた後の処理の時間は、数えない。

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use hyper::body::{Frame, SizeHint};
use tokio::time::Sleep;

/// 上限を過ぎると、残りを読まずにエラーにする本文。
struct DeadlineBody {
    inner: Body,
    deadline: Pin<Box<Sleep>>,
    expired: Arc<AtomicBool>,
}

/// リクエストの本文に、受け取る時間の上限を付ける。返す印は、上限を過ぎて打ち切ったときに真になる。
pub fn limit(request: Request, time: Duration) -> (Request, Arc<AtomicBool>) {
    let expired = Arc::new(AtomicBool::new(false));
    let request = request.map(|inner| {
        Body::new(DeadlineBody {
            inner,
            deadline: Box::pin(tokio::time::sleep(time)),
            expired: expired.clone(),
        })
    });
    (request, expired)
}

impl HttpBody for DeadlineBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        if self.deadline.as_mut().poll(cx).is_ready() {
            self.expired.store(true, Ordering::Relaxed);
            return Poll::Ready(Some(Err(axum::Error::new(
                "the request body took too long",
            ))));
        }
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}
