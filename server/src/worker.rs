//! ジョブを実行する常駐の処理。サーバーの起動中、キューを見て実行する。
//! 時間のかかるフックのジョブがメールやWebhookを待たせないよう、複数の取り出し手で並べて動かす
//! （同時に実行する数はワークスペースごとに制限する。フックのジョブは、ワークスペースごとに1つずつ。`jobs::claim`）。

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::assist::{conflicts, tasks};
use crate::content::hooks;
use crate::http::{AppState, admin_scheduling};
use crate::jobs::{self, Claimed, Outcome, lease, lease::Interrupted};
use crate::mail;
use crate::periodic::{self, Task};
use crate::webhooks;

/// キューが空のときに、次に見るまで待つ時間。
const IDLE_WAIT: Duration = Duration::from_secs(1);
/// 並べて動かす取り出し手の数。
const WORKERS: usize = 4;

/// 止まるときに、実行中のジョブが終わるのを待つ時間。過ぎたら途中でやめて、ほかのプロセスに返す。
/// Docker が止める合図から強制終了までに待つ時間（既定は10秒）より短くする。
const STOP_GRACE: Duration = Duration::from_secs(5);
/// 取り出し手がすべて止まるのを待つ時間の上限。DB が応答しなくても、プロセスを終われるようにする
/// （返せなかったジョブは、占有の時間が過ぎた後にやり直される）。
const STOP_LIMIT: Duration = Duration::from_secs(8);

/// ジョブを1つ取り出して実行する。実行したら true。
pub async fn run_once(state: &AppState) -> Result<bool> {
    run_next(state, std::future::pending()).await
}

/// [`run_once`] と同じ。実行中に `stopping` が終わったら、途中でやめてジョブを返す。
async fn run_next(state: &AppState, stopping: impl Future<Output = ()>) -> Result<bool> {
    let lock_seconds = state.config.jobs.lock_seconds;
    let Some(job) = jobs::claim(&state.pool, &state.keys, lock_seconds).await? else {
        return Ok(false);
    };
    let job = Arc::new(job);
    let work = Box::pin(async {
        let result = if job.interrupted_too_often() {
            Err(Interrupted::Broken("interrupted"))
        } else {
            let (state, job) = (state.clone(), Arc::clone(&job));
            let work = async move { execute(&state, &job).await };
            lease::limited(lease::MAX_RUNNING, stopping, work).await
        };
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(Interrupted::Stopping) => {
                tracing::info!(job_id = %job.id, kind = %job.kind, "stopping: returned a running job to the queue");
                return jobs::release(&state.pool, &job).await;
            }
            Err(Interrupted::Broken(reason)) if job.interrupted_too_often() => {
                Outcome::Fail(reason)
            }
            Err(Interrupted::Broken(reason)) => Outcome::Retry(reason),
        };
        record(state, &job, outcome).await
    });
    match lease::hold(&state.pool, &job, lock_seconds, work).await {
        Some(recorded) => recorded?,
        None => {
            tracing::warn!(job_id = %job.id, kind = %job.kind, "lost the lock of a running job");
        }
    }
    Ok(true)
}

/// ジョブの結果を記録する。もうやり直さない失敗なら、先に [`given_up`] を行う。
async fn record(state: &AppState, job: &Claimed, outcome: Outcome) -> Result<()> {
    if let Outcome::Retry(reason) | Outcome::Fail(reason) = outcome {
        tracing::warn!(
            job_id = %job.id,
            kind = %job.kind,
            attempt = job.attempts,
            "job did not complete: {outcome:?}"
        );
        if !job.retries_after(outcome)
            && let Err(e) = given_up(state, job, reason).await
        {
            tracing::error!(job_id = %job.id, "cannot record a job that was given up: {e:#}");
            return jobs::postpone(&state.pool, job, reason).await;
        }
    }
    jobs::finish(&state.pool, job, outcome).await
}

/// もうやり直さないジョブの、待っている・実行中のまま残っている記録を、失敗にする（ジョブが自分で残していれば何もしない）。
async fn given_up(state: &AppState, job: &Claimed, reason: &'static str) -> Result<()> {
    let Some(payload) = &job.payload else {
        return Ok(());
    };
    match job.kind.as_str() {
        webhooks::JOB_KIND => webhooks::given_up(&state.pool, payload, job.attempts, reason).await,
        admin_scheduling::JOB_KIND => admin_scheduling::given_up(state, payload, reason).await,
        conflicts::JOB_KIND => conflicts::given_up(state, payload).await,
        tasks::JOB_KIND => tasks::given_up(state, payload).await,
        _ => Ok(()),
    }
}

/// ジョブの種類ごとの処理を動かす。
async fn execute(state: &AppState, job: &Claimed) -> Outcome {
    match (&job.payload, job.kind.as_str()) {
        (None, _) => Outcome::Fail("cannot_decrypt_payload"),
        (Some(payload), mail::JOB_KIND) => {
            mail::deliver(state.config.smtp.as_ref(), &state.issuer, payload).await
        }
        (Some(payload), webhooks::JOB_KIND) => webhooks::deliver(
            &state.pool,
            &state.keys,
            state.egress.as_ref(),
            payload,
            job.attempts,
            job.max_attempts,
        )
        .await
        .unwrap_or_else(|e| {
            tracing::error!(job_id = %job.id, "webhook delivery: {e:#}");
            Outcome::Retry("internal_error")
        }),
        (Some(payload), crate::content::urls::JOB_KIND) => {
            crate::content::urls::run(&state.pool, &state.keys, &state.scripts, payload)
                .await
                .unwrap_or_else(|e| {
                    tracing::error!(job_id = %job.id, "URL recomputation: {e:#}");
                    Outcome::Retry("internal_error")
                })
        }
        (Some(payload), admin_scheduling::JOB_KIND) => {
            admin_scheduling::run(state, payload, job.attempts)
                .await
                .unwrap_or_else(|e| {
                    tracing::error!(job_id = %job.id, "scheduled publication: {e:#}");
                    Outcome::Retry("internal_error")
                })
        }
        (Some(payload), crate::http::admin_unpublish_schedule::JOB_KIND) => {
            crate::http::admin_unpublish_schedule::run(state, payload)
                .await
                .unwrap_or_else(|e| {
                    tracing::error!(job_id = %job.id, "scheduled end of publication: {e:#}");
                    Outcome::Retry("internal_error")
                })
        }
        (Some(payload), crate::content::rerender::JOB_KIND) => {
            crate::content::rerender::run(&state.pool, &state.scripts, payload)
                .await
                .unwrap_or_else(|e| {
                    tracing::error!(job_id = %job.id, "re-rendering: {e:#}");
                    Outcome::Retry("internal_error")
                })
        }
        (Some(payload), crate::search::index::JOB_KIND) => crate::search::index::run(
            &state.pool,
            &state.keys,
            &state.config,
            state.egress.as_ref(),
            payload,
        )
        .await
        .unwrap_or_else(|e| {
            tracing::error!(job_id = %job.id, "search indexing: {e:#}");
            Outcome::Retry("internal_error")
        }),
        (Some(payload), crate::search::batch::JOB_KIND) => {
            crate::search::batch::run(&state.pool, &state.keys, &state.config, payload)
                .await
                .unwrap_or_else(|e| {
                    tracing::error!(job_id = %job.id, "related entries batch: {e:#}");
                    Outcome::Retry("internal_error")
                })
        }
        (Some(payload), crate::answer::reembed::JOB_KIND) => {
            crate::answer::reembed::run(state, payload)
                .await
                .unwrap_or_else(|e| {
                    tracing::error!(job_id = %job.id, "question re-embedding: {e:#}");
                    Outcome::Retry("internal_error")
                })
        }
        (Some(payload), conflicts::JOB_KIND) => {
            conflicts::run(state, payload).await.unwrap_or_else(|e| {
                tracing::error!(job_id = %job.id, "conflict detection: {e:#}");
                Outcome::Fail("internal_error")
            })
        }
        (Some(payload), tasks::JOB_KIND) => tasks::run(state, payload).await.unwrap_or_else(|e| {
            tracing::error!(job_id = %job.id, "editor assist: {e:#}");
            Outcome::Fail("internal_error")
        }),
        (Some(payload), hooks::JOB_KIND) => hooks::run(
            &state.pool,
            &state.keys,
            &state.scripts,
            state.egress.as_ref(),
            payload,
        )
        .await
        .unwrap_or_else(|e| {
            tracing::error!(job_id = %job.id, "hook: {e:#}");
            Outcome::Retry("internal_error")
        }),
        (Some(payload), crate::media::removal::JOB_KIND) => {
            crate::media::removal::run(&state.media_storage, payload).await
        }
        (Some(_), _) => Outcome::Fail("unknown_job_kind"),
    }
}

/// 動いている取り出し手。
pub struct Workers(JoinSet<()>);

impl Workers {
    /// 取り出し手がすべて止まるのを待つ（止まるのは [`spawn`] に渡した合図の後）。
    /// 待つのは [`STOP_LIMIT`] まで。
    pub async fn stopped(mut self) {
        let all = async { while self.0.join_next().await.is_some() {} };
        if timeout(STOP_LIMIT, all).await.is_err() {
            tracing::warn!("some jobs were not returned to the queue before stopping");
        }
    }
}

/// 取り出し手を始める。`stop` が true になったら、新しいジョブを取り出さない。
/// 実行中のジョブは [`STOP_GRACE`] だけ待ち、終わらなければほかのプロセスに返す。
pub fn spawn(state: &AppState, stop: &watch::Receiver<bool>) -> Workers {
    Workers(
        (0..WORKERS)
            .map(|_| work(state.clone(), stop.clone()))
            .collect(),
    )
}

async fn work(state: AppState, stop: watch::Receiver<bool>) {
    while !*stop.borrow() {
        let stopping = async {
            stop_requested(stop.clone()).await;
            sleep(STOP_GRACE).await;
        };
        match run_next(&state, stopping).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => tracing::error!("job worker: {e:#}"),
        }
        tokio::select! {
            () = sleep(IDLE_WAIT) => {}
            () = stop_requested(stop.clone()) => {}
        }
    }
}

/// 止まる合図を待つ。合図を送る側がなくなったら、合図は来ないものとして待ち続ける。
pub async fn stop_requested(mut stop: watch::Receiver<bool>) {
    if stop.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// 保存期間を過ぎたログインの履歴と監査ログ（と、復元できる期間を過ぎた記事の中身）を、設定の間隔で削除する常駐の処理（INV-AUD-07、計画の14番）。
pub fn spawn_sweeper(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let every = Duration::from_secs(state.config.login_history.sweep_interval_seconds.into());
        let mut ticker = tokio::time::interval(every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            // 複数のプロセスで動かしても、1つのプロセスだけが行う（Q3）
            if let Err(e) = periodic::exclusively(&state.pool, Task::Sweeper, sweep(&state)).await {
                tracing::error!("sweeper: {e:#}");
            }
        }
    })
}

/// 保存期間や寿命を過ぎた記録を、1回分削除する。
async fn sweep(state: &AppState) {
    if let Err(e) =
        crate::auth::devices::sweep(&state.pool, state.config.login_history.retention_seconds).await
    {
        tracing::error!("login history sweeper: {e:#}");
    }
    if let Err(e) = crate::auth::passkeys::sweep_challenges(&state.pool).await {
        tracing::error!("passkey challenge sweeper: {e:#}");
    }
    if let Err(e) = crate::notifications::sweep(&state.pool).await {
        tracing::error!("notification reads sweeper: {e:#}");
    }
    // 保存期間を過ぎた質問ログ（INV-LOG-02）
    if let Err(e) = crate::answer::log::sweep(&state.pool).await {
        tracing::error!("question log sweeper: {e:#}");
    }
    // 区切りの終わった回数の制限の数え
    if let Err(e) = crate::rate_limit::sweep(&state.pool).await {
        tracing::error!("rate limit sweeper: {e:#}");
    }
    // しばらく使われていない、見張りのホストの状態
    if let Err(e) = crate::link_check::hosts::sweep(&state.pool).await {
        tracing::error!("link check hosts sweeper: {e:#}");
    }
    // 寿命の過ぎた回答キャッシュ
    if let Err(e) = crate::answer::cache::sweep(&state.pool).await {
        tracing::error!("answer cache sweeper: {e:#}");
    }
    // 残す時間を過ぎた支援の結果（候補がなくなった構成案も）
    if let Err(e) = crate::assist::conflicts::sweep(&state.pool).await {
        tracing::error!("conflict detection sweeper: {e:#}");
    }
    // 復元できる期間を過ぎた、削除した記事の中身（03-content-and-editing.md「記事の削除と復元」）
    match crate::content::restore::sweep(&state.pool).await {
        Ok(n) if n > 0 => tracing::info!(
            purged = n,
            "deleted entries: removed contents past the restore period"
        ),
        Ok(_) => {}
        Err(e) => tracing::error!("deleted entries sweeper: {e:#}"),
    }
    // 保存期間を過ぎた監査ログ（専用のロールの関数だけが消せる。送り終えていない記録は残す）
    match sqlx::query_scalar::<_, i64>("SELECT yomi.purge_audit_log()")
        .fetch_one(&state.pool)
        .await
    {
        Ok(n) if n > 0 => tracing::info!(
            deleted = n,
            "audit log: removed records past the retention period"
        ),
        Ok(_) => {}
        Err(e) => tracing::error!("audit log purge: {e:#}"),
    }
}
