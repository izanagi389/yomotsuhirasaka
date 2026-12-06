//! 保存先から少しずつ届く本文（`EgressStream`）を、配信の読み出し（`AsyncRead`）として渡す。

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use hyper::body::Bytes;
use tokio::io::{AsyncRead, ReadBuf};

use crate::egress::{EgressError, EgressStream};

type NextChunk =
    Pin<Box<dyn Future<Output = (EgressStream, Result<Option<Bytes>, EgressError>)> + Send>>;

/// 読み出し。次のデータを待っている間は、本文の流れを待ちの中に預ける。
pub struct StreamReader {
    state: State,
    current: Bytes,
}

enum State {
    Idle(EgressStream),
    Waiting(NextChunk),
    Done,
}

impl StreamReader {
    pub fn new(stream: EgressStream) -> Self {
        Self {
            state: State::Idle(stream),
            current: Bytes::new(),
        }
    }
}

impl AsyncRead for StreamReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = &mut *self;
        while this.current.is_empty() {
            // 取り出してから次の状態を入れる（流れを待ちの中へ移すため）
            match std::mem::replace(&mut this.state, State::Done) {
                State::Done => return Poll::Ready(Ok(())),
                State::Idle(mut stream) => {
                    this.state = State::Waiting(Box::pin(async move {
                        let next = stream.next_chunk().await;
                        (stream, next)
                    }));
                }
                State::Waiting(mut next) => match next.as_mut().poll(cx) {
                    Poll::Pending => {
                        this.state = State::Waiting(next);
                        return Poll::Pending;
                    }
                    Poll::Ready((stream, Ok(Some(data)))) => {
                        this.current = data;
                        this.state = State::Idle(stream);
                    }
                    // 終わり（何も書かずに返す）
                    Poll::Ready((_, Ok(None))) => return Poll::Ready(Ok(())),
                    Poll::Ready((_, Err(e))) => return Poll::Ready(Err(std::io::Error::other(e))),
                },
            }
        }
        let n = this.current.len().min(buf.remaining());
        buf.put_slice(&this.current.split_to(n));
        Poll::Ready(Ok(()))
    }
}
