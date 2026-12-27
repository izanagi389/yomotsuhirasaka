//! 組み込みJSを、別のプロセスで動かす（04-hooks.md「実行方式」、2026-12-27）。
//!
//! 実行ごとに `yomi-server` 自身を `run-script` で起動し、標準入力と標準出力でやり取りする。組み込みJSの処理の中には、
//! 時間の上限の割り込みが効かないものがあるので、上限を過ぎたらプロセスごと止める。組み込みJSの実行の仕組みが異常終了しても、本体は落ちない。
//!
//! - 子のプロセスには、環境変数も、DBの接続や鍵も渡さない。ホスト関数の呼び出しには本体が答える（`host.rs`）。
//!   権限の宣言と時間の上限は、子の側の検査に頼らず、本体の側で確かめる。
//! - **OSの権限は分けていない**（同じ利用者、同じファイルとネットワーク）。QuickJS の欠陥で子が乗っ取られることへの守りではない。
//! - 待つ側が途中でやめたとき（接続を切られたなど）も、子のプロセスを止める。
//! - やり取りは、長さ（4バイト）と JSON の組。関数の返した値は JSON の文字列のまま渡す（入れ子の深さの上限を変えないため）。
//! - 子の標準エラー出力は捨てる（記事の内容を含みうる。原則7）。

use std::cell::Cell;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::process::{Child, Command};
use tokio::time::Instant;

use super::bridge::{Ask, HostCall, HostReply};
use super::runner::{self, Task};
use super::{Failure, Host, Limits, Permission};

/// 子のプロセスを動かすサブコマンド。
pub const SUBCOMMAND: &str = "run-script";
/// 時間の上限を過ぎてから、プロセスごと止めるまでの猶予。ふつうは、この間に子が自分で止まって理由を返す。
/// プロセスの起動にかかる時間も、ここに含む。
const GRACE: Duration = Duration::from_secs(1);

/// 子に最初に送るもの。
#[derive(Serialize, Deserialize)]
struct Start {
    memory_bytes: usize,
    time: Duration,
    task: Task,
}

/// 子から届くもの。
#[derive(Serialize, Deserialize)]
enum Message {
    Call(HostCall),
    /// 結果（返した値の JSON か、失敗の種類）。
    Done(Result<String, Failure>),
}

/// 動いている `yomi-server` のファイル。
pub fn own_program() -> io::Result<PathBuf> {
    if cfg!(target_os = "linux") {
        // 動いている間にファイルが新しい版に置き換えられても、同じ版で動かす
        Ok(PathBuf::from("/proc/self/exe"))
    } else {
        std::env::current_exe()
    }
}

/// 子のプロセスで `task` を動かし、結果を返す。`host` は、答えてよいホスト関数と、その答え手。
pub(super) async fn run(
    program: &Path,
    limits: Limits,
    task: Task,
    host: Option<(&Host, &[Permission])>,
) -> Result<Value, Failure> {
    let deadline = Instant::now() + limits.time;
    let mut child = spawn(program).map_err(|e| {
        tracing::error!("cannot start a process for a function: {e}");
        Failure::Internal
    })?;
    let start = Start {
        memory_bytes: limits.memory_bytes,
        time: limits.time,
        task,
    };
    let outcome = tokio::time::timeout_at(
        deadline + GRACE,
        converse(&mut child, &start, host, deadline),
    )
    .await;
    // 終わっていれば後始末だけ、動いていれば止める。止まったのを確かめてから戻る（呼ぶ側は、その後に実行の枠を返す）
    if let Err(e) = child.kill().await {
        tracing::error!("cannot stop the process of a function: {e}");
    }
    match outcome {
        Ok(Ok(done)) => decode(done?.into_bytes())
            .await
            .map_err(|_| Failure::InvalidResult),
        Ok(Err(e)) => {
            tracing::error!(
                "the process of a function ended unexpectedly: {:?}",
                e.kind()
            );
            Err(Failure::Internal)
        }
        Err(_) => Err(Failure::TimeLimit),
    }
}

fn spawn(program: &Path) -> io::Result<Child> {
    Command::new(program)
        .arg(SUBCOMMAND)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
}

/// 仕事を渡し、結果が届くまで、ホスト関数の呼び出しに答える。
async fn converse(
    child: &mut Child,
    start: &Start,
    host: Option<(&Host, &[Permission])>,
    deadline: Instant,
) -> io::Result<Result<String, Failure>> {
    let (Some(mut to_child), Some(mut from_child)) = (child.stdin.take(), child.stdout.take())
    else {
        return Err(io::ErrorKind::BrokenPipe.into());
    };
    send(&mut to_child, start).await?;
    loop {
        let call = match receive(&mut from_child, start.memory_bytes).await? {
            Message::Done(done) => return Ok(done),
            Message::Call(call) => call,
        };
        // 子は宣言した権限のホスト関数だけを置く。それでも届いたら、子が壊れているとみなす（INV-HOOK-02）
        let Some((host, _)) = host.filter(|(_, grants)| grants.contains(&call.permission())) else {
            return Err(io::ErrorKind::PermissionDenied.into());
        };
        let left = deadline.saturating_duration_since(Instant::now());
        send(&mut to_child, &host.answer(call, left).await).await?;
    }
}

async fn send(to: &mut (impl AsyncWrite + Unpin), value: &impl Serialize) -> io::Result<()> {
    let (length, bytes) = encode(value)?;
    to.write_all(&length).await?;
    to.write_all(&bytes).await?;
    to.flush().await
}

/// 1つ受け取る。`limit` バイトを超えるものは断る（子の言う長さのとおりには、先にメモリを取らない）。
async fn receive<T: DeserializeOwned + Send + 'static>(
    from: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<T> {
    let length = from.read_u32_le().await?;
    if usize::try_from(length).map_or(true, |length| length > limit) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    from.take(u64::from(length)).read_to_end(&mut bytes).await?;
    decode(bytes).await
}

/// JSON を読む。大きいことがあるので、tokio の処理を止めないよう、ブロッキング用のスレッドで行う。
async fn decode<T: DeserializeOwned + Send + 'static>(bytes: Vec<u8>) -> io::Result<T> {
    tokio::task::spawn_blocking(move || Ok(serde_json::from_slice(&bytes)?)).await?
}

fn encode(value: &impl Serialize) -> io::Result<([u8; 4], Vec<u8>)> {
    let bytes = serde_json::to_vec(value)?;
    let length = u32::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    Ok((length.to_le_bytes(), bytes))
}

/// 子のプロセスの本体（`yomi-server run-script`）。仕事を1つ受け取り、動かして、結果を返す。
pub fn child_main() -> io::Result<()> {
    let start: Start = read_from_parent()?;
    let limits = Limits {
        memory_bytes: start.memory_bytes,
        time: start.time,
        async_time: start.time,
    };
    // 本体が強制終了したときは、止めてもらえない。残って動き続けないよう、自分でも終わる
    std::thread::spawn(move || {
        std::thread::sleep(limits.time + 2 * GRACE);
        std::process::exit(1);
    });
    let timed_out = Rc::new(Cell::new(false));
    let broken = Rc::new(Cell::new(None));
    let ask: Ask = Rc::new({
        let (timed_out, broken) = (timed_out.clone(), broken.clone());
        move |call| {
            // 本体とのやり取りが切れたら、関数には続けさせない（`TimeLimit` は、関数が受けられない例外になる）
            let reply = write_to_parent(&Message::Call(call))
                .and_then(|()| read_from_parent())
                .unwrap_or_else(|e| {
                    broken.set(Some(e));
                    HostReply::TimeLimit
                });
            if matches!(reply, HostReply::TimeLimit) {
                timed_out.set(true);
            }
            reply
        }
    });
    let done = runner::perform(limits, &start.task, ask).map(|value| value.to_string());
    if let Some(e) = broken.take() {
        return Err(e);
    }
    // 本体の数える上限は、子の数える上限より少し早い
    let done = if timed_out.get() {
        Err(Failure::TimeLimit)
    } else {
        done
    };
    write_to_parent(&Message::Done(done))
}

fn read_from_parent<T: DeserializeOwned>() -> io::Result<T> {
    let mut from = io::stdin().lock();
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length);
    let mut bytes = Vec::new();
    from.take(u64::from(length)).read_to_end(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn write_to_parent(value: &impl Serialize) -> io::Result<()> {
    let (length, bytes) = encode(value)?;
    let mut to = io::stdout().lock();
    to.write_all(&length)?;
    to.write_all(&bytes)?;
    to.flush()
}
