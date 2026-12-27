//! 取り出したジョブの占有を、実行している間だけ延ばし続ける（13-security.md「ジョブの占有」）。
//!
//! 取り出し手は `jobs.lock_seconds` の間だけジョブを隠す。延ばさないと、長くかかるジョブを、まだ動いているのに別の
//! 取り出し手が始めてしまう。延ばすのは自分が取り出した回（`attempts`）の分だけ。延ばせずに時間が過ぎたときは、ほかの
//! 取り出し手が始めていることがあるので、実行をやめる。

use std::time::Duration;

use sqlx::PgPool;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout};

use super::{Claimed, Outcome};

/// 1つのジョブを続けて動かす時間の上限。終わらないジョブが、取り出し手をふさぎ続けないため（2026-12-27、持ち主の判断）。
pub const MAX_RUNNING: Duration = Duration::from_secs(3600);

/// 占有の時間のうちに、延ばす機会をこの回数だけ作る（1回失敗しても、過ぎる前にやり直せる）。
const RENEWALS_PER_LOCK: u32 = 3;
/// 延ばせなかったときに、次に試すまでの時間。
const RETRY_WAIT: Duration = Duration::from_secs(1);

/// 占有を延ばしながら `work`（ジョブの実行と、結果の記録）を進める。占有を失ったら `work` を捨てて None を返す。
pub async fn hold<T>(
    pool: &PgPool,
    job: &Claimed,
    lock_seconds: u32,
    work: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        // 同時にそろったら、終わったほうを採る
        biased;
        done = work => Some(done),
        () = keep(pool, job, lock_seconds) => None,
    }
}

/// ジョブが、自分の結果を出す前に終わった理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interrupted {
    /// 時間の上限を過ぎた・パニックした（理由の種類）。
    Broken(&'static str),
    /// このプロセスが止まる。
    Stopping,
}

/// `work` を、`max_running` を過ぎるか `stopping` が終わるまで動かす。先にどちらかになったら捨てる。
/// 別のタスクで動かすので、`work` がパニックしても、呼び出し側は止まらない。
pub async fn limited(
    max_running: Duration,
    stopping: impl Future<Output = ()>,
    work: impl Future<Output = Outcome> + Send + 'static,
) -> Result<Outcome, Interrupted> {
    let mut task = JoinSet::new();
    task.spawn(work);
    let result = tokio::select! {
        biased;
        done = task.join_next() => match done {
            Some(Ok(outcome)) => Ok(outcome),
            _ => Err(Interrupted::Broken("panicked")),
        },
        () = stopping => Err(Interrupted::Stopping),
        () = tokio::time::sleep(max_running) => Err(Interrupted::Broken("timed_out")),
    };
    // 止まるのを待ってから返す（結果を記録した後に、書き込みが続かないように）。止める前に終わっていたら、その結果を使う
    task.abort_all();
    match task.join_next().await {
        Some(Ok(outcome)) => Ok(outcome),
        _ => result,
    }
}

/// 占有を延ばし続ける。占有を失ったら返る。
async fn keep(pool: &PgPool, job: &Claimed, lock_seconds: u32) {
    let lock = Duration::from_secs(lock_seconds.max(1).into());
    let every = lock / RENEWALS_PER_LOCK;
    let mut renewed_at = job.claimed_at;
    let mut next = renewed_at + every;
    loop {
        sleep_until(next).await;
        let sent = Instant::now();
        let left = (renewed_at + lock).saturating_duration_since(sent);
        match timeout(left, renew(pool, job, lock)).await {
            Ok(Ok(true)) => {
                renewed_at = sent;
                next = sent + every;
            }
            Ok(Ok(false)) => return,
            Ok(Err(e)) => {
                tracing::warn!(job_id = %job.id, "cannot extend the lock of a job: {e}");
                next = Instant::now() + RETRY_WAIT;
            }
            Err(_) => {}
        }
        if Instant::now() >= renewed_at + lock {
            return;
        }
    }
}

/// 占有を今から `lock` だけ延ばす。自分の占有でなくなっていれば false。
async fn renew(pool: &PgPool, job: &Claimed, lock: Duration) -> sqlx::Result<bool> {
    let done = sqlx::query(
        "UPDATE yomi.jobs SET locked_until = now() + make_interval(secs => $3)
         WHERE id = $1 AND attempts = $2 AND locked_until IS NOT NULL AND failed_at IS NULL",
    )
    .bind(job.id)
    .bind(job.attempts)
    .bind(lock.as_secs_f64())
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}
