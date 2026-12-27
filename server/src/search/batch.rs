//! 関連記事の一括計算（08-search-and-related.md「計算のタイミング」、INV-REL-02、M3）。
//!
//! - 毎日、設定の時刻（`[search] related_batch_hour_utc`、UTC）を過ぎたら、ワークスペースごとに1回だけジョブを積む
//!   （[`spawn_scheduler`]）。サーバーが止まっていて時刻を逃した日の分は、起動した後に1回だけ積む。
//!   サーバーが複数台でも、`yomi.related_batches` の行を書き換えた1台だけが積む。
//! - 管理APIの「今すぐ再計算」も、同じジョブを積む（毎日の分の記録は書き換えない）。同じワークスペースのジョブが待っている・
//!   実行中なら、新しく積まない。
//! - ジョブは、記事のベクトルがあるすべての記事の関連記事を計算し直し、返す一覧（`related::listed`）が変わった記事を
//!   Webhook（`entries.related_changed`）で知らせる。保存済みのベクトルを使うので、LLMの費用はかからない。
//!   時間の区切り（`JobsConfig::slice`）が来たら、そこまでの分を知らせ、残りは次のジョブに回す。
//!   途中で失敗してやり直したときは、前の試行で変わった記事は知らせない（便利のための通知で、一覧は正しく保たれる）。

use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use super::{related, switch};
use crate::config::Config;
use crate::jobs::{self, Outcome};
use crate::keys::KeyRing;
use crate::periodic::{self, Task};
use crate::{webhooks, workspace_db};

pub const JOB_KIND: &str = "related_batch";
const MAX_ATTEMPTS: i32 = 5;
/// 毎日の一括計算を積むかを見る間隔。
const CHECK_INTERVAL: Duration = Duration::from_secs(300);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    workspace_id: Uuid,
    /// 前のジョブが時間の区切りで止めた所（この記事の次から続ける）。始めからなら nil。
    #[serde(default)]
    after: Uuid,
}

/// ワークスペースの一括計算のジョブを積む。同じワークスペースのジョブが待っている・実行中なら積まずに false。
pub async fn enqueue<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    keys: &KeyRing,
    workspace_id: Uuid,
) -> Result<bool> {
    jobs::enqueue_unless_queued(
        executor,
        keys,
        Some(workspace_id),
        JOB_KIND,
        &serde_json::to_vec(&Job {
            workspace_id,
            after: Uuid::nil(),
        })?,
        MAX_ATTEMPTS,
        &dedupe_key(workspace_id),
    )
    .await
}

fn dedupe_key(workspace_id: Uuid) -> String {
    format!("{JOB_KIND}:{workspace_id}")
}

/// 残りを次のジョブに回す（今のジョブは取り出し済みなので、同じ `dedupe_key` でも別に積まれる）。
async fn continue_later(pool: &PgPool, keys: &KeyRing, ws: Uuid, after: Uuid) -> Result<()> {
    jobs::enqueue_debounced(
        pool,
        keys,
        Some(ws),
        JOB_KIND,
        &serde_json::to_vec(&Job {
            workspace_id: ws,
            after,
        })?,
        MAX_ATTEMPTS,
        &dedupe_key(ws),
        0.0,
    )
    .await
}

/// 今日の分（直近の予定の時刻の日）をまだ積んでいないワークスペースに、一括計算のジョブを積む。積んだワークスペースのIDを返す。
pub async fn schedule_due(pool: &PgPool, keys: &KeyRing, hour_utc: u8) -> Result<Vec<Uuid>> {
    let mut tx = pool.begin().await?;
    // 直近の予定の日 = (今 - 時刻) の日付（UTC）。行を書き換えた（または足した）ワークスペースだけが返る
    let due: Vec<Uuid> = sqlx::query_scalar(
        "WITH today AS (
           SELECT ((now() AT TIME ZONE 'UTC') - make_interval(hours => $1))::date AS d
         )
         INSERT INTO yomi.related_batches (workspace_id, last_run_on)
         SELECT w.id, today.d FROM yomi.workspaces w, today WHERE w.schema_state = 'ok'
         ON CONFLICT (workspace_id) DO UPDATE SET last_run_on = EXCLUDED.last_run_on
           WHERE yomi.related_batches.last_run_on < EXCLUDED.last_run_on
         RETURNING workspace_id",
    )
    .bind(i32::from(hour_utc))
    .fetch_all(&mut *tx)
    .await?;
    for ws in &due {
        enqueue(&mut *tx, keys, *ws).await?;
    }
    tx.commit().await?;
    Ok(due)
}

/// 毎日の一括計算を積む常駐の処理。
pub fn spawn_scheduler(state: crate::http::AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let hour_utc = state.config.search.related_batch_hour_utc;
        let mut ticker = tokio::time::interval(CHECK_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            // 複数のプロセスで動かしても、1つのプロセスだけが積む（Q3）
            let scheduled = periodic::exclusively(
                &state.pool,
                Task::RelatedBatchScheduler,
                schedule_due(&state.pool, &state.keys, hour_utc),
            )
            .await;
            match scheduled {
                Ok(Some(Ok(_)) | None) => {}
                Ok(Some(Err(e))) | Err(e) => {
                    tracing::error!("related entries batch scheduler: {e:#}");
                }
            }
        }
    })
}

/// ジョブの本体。
pub async fn run(
    pool: &PgPool,
    keys: &KeyRing,
    config: &Config,
    payload: &[u8],
) -> Result<Outcome> {
    let Ok(job) = serde_json::from_slice::<Job>(payload) else {
        return Ok(Outcome::Fail("invalid_payload"));
    };
    let ws = job.workspace_id;
    let (changed, stopped_at) = run_workspace(pool, keys, config, &job).await?;
    notify(pool, keys, ws, changed).await?;
    if let Some(after) = stopped_at {
        continue_later(pool, keys, ws, after).await?;
    }
    Ok(Outcome::Done)
}

/// 返す一覧が変わった記事を、Webhook で知らせる。
async fn notify(pool: &PgPool, keys: &KeyRing, ws: Uuid, changed: Vec<Uuid>) -> Result<()> {
    if changed.is_empty() {
        return Ok(());
    }
    let Some(db) = workspace_db::lookup(pool, ws).await? else {
        return Ok(());
    };
    let mut refs = Vec::with_capacity(changed.len());
    let mut tx = workspace_db::begin(pool, &db).await?;
    for id in changed {
        if let Some(r) = webhooks::entry_ref(&mut tx, id).await? {
            refs.push(r);
        }
    }
    tx.commit().await?;
    webhooks::emit_related_changed(pool, keys, ws, &refs).await
}

/// ワークスペースの関連記事を計算し直す（[`related::recompute_all`] の結果を返す）。計算できないワークスペースは空。
async fn run_workspace(
    pool: &PgPool,
    keys: &KeyRing,
    config: &Config,
    job: &Job,
) -> Result<(Vec<Uuid>, Option<Uuid>)> {
    let time_up = Instant::now() + config.jobs.slice();
    let ws = job.workspace_id;
    let (Some(applied), Some(db)) = (
        crate::content::applied_schema(pool, ws).await?,
        workspace_db::lookup(pool, ws).await?,
    ) else {
        return Ok((Vec::new(), None));
    };
    let setup = crate::workspace_llm::embedding(pool, keys, config, ws).await?;
    let mut tx = workspace_db::begin(pool, &db).await?;
    let serving = switch::serving(setup.as_ref().map(|s| &s.llm), &mut tx).await?;
    tx.commit().await?;
    let (Some(s), Some(vs)) = (serving, super::vector_schema(pool).await?) else {
        return Ok((Vec::new(), None));
    };
    related::recompute_all(
        pool,
        &db,
        &applied.manifest,
        &vs,
        &s.embedding_model,
        s.embedding_dimensions,
        job.after,
        time_up,
    )
    .await
}
