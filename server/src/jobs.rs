//! ジョブのキュー（PostgreSQL、`FOR UPDATE SKIP LOCKED`）。
//!
//! - 中身は暗号化の鍵で暗号化して保存する。AADにジョブのIDと種類を入れる。
//! - 終わったジョブは消す。送れなかったジョブは中身を消し、失敗の種類だけを残す。
//! - 失敗したら、間隔を延ばしながらやり直す（30秒から2倍ずつ、上限1時間）。
//! - 1つのワークスペースが取り出し手を占めないよう、同時に実行する数をワークスペースごとに制限する
//!   （13-security.md「ワークスペースごとの上限」、Q120）。ワークスペースのある組織が2つ以上あるときは、組織ごとにも
//!   制限する。インスタンス全体のジョブ（ワークスペースなし）は制限しない。
//! - 実行している間は占有を延ばし続ける（[`lease`]）。実行中にプロセスが落ちたジョブは、占有の時間の後にやり直すが、
//!   回数には上限がある（[`EXTRA_INTERRUPTED_ATTEMPTS`]）。

pub mod lease;

use anyhow::{Context, Result};
use sqlx::{PgExecutor, PgPool};
use tokio::time::Instant;
use uuid::Uuid;

use crate::keys::KeyRing;

const BASE_BACKOFF_SECONDS: f64 = 30.0;
const MAX_BACKOFF_SECONDS: f64 = 3600.0;
/// ワークスペースごとに1つずつ実行するジョブの種類（フック。時間がかかりうるため）。
pub const ONE_AT_A_TIME_PER_WORKSPACE: &str = crate::content::hooks::JOB_KIND;

/// ワークスペースごとに同時に実行するジョブの数（取り出し手は `worker::WORKERS` の4つ）。
pub const MAX_RUNNING_PER_WORKSPACE: i64 = 2;

/// 組織ごとに同時に実行するジョブの数（全プロセスの合計）。プロセスが1つのときの取り出し手の4分の3。
/// ワークスペースのある組織が1つだけなら、かけない（`organization_slots` と同じ）。
pub const MAX_RUNNING_PER_ORGANIZATION: i64 = 3;

/// 実行中にプロセスが落ちて結果を残せなかったジョブを、`max_attempts` を超えてやり直す回数（2026-12-27、持ち主の判断）。
/// 更新や再起動と重なっただけのジョブを失わず、プロセスを落とすジョブを際限なく繰り返さないため。
pub const EXTRA_INTERRUPTED_ATTEMPTS: i32 = 3;

pub(crate) fn aad(id: Uuid, kind: &str) -> Vec<u8> {
    format!("yomi:job:{kind}:{id}").into_bytes()
}

/// ジョブを積む。呼び出し側のトランザクションの中で積めば、操作と同時に確定する。
pub async fn enqueue<'e>(
    executor: impl PgExecutor<'e>,
    keys: &KeyRing,
    workspace_id: Option<Uuid>,
    kind: &str,
    payload: &[u8],
    max_attempts: i32,
) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let sealed = keys.encrypt(payload, &aad(id, kind))?;
    sqlx::query(
        "INSERT INTO yomi.jobs (id, workspace_id, kind, payload_enc, max_attempts)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(kind)
    .bind(sealed)
    .bind(max_attempts)
    .execute(executor)
    .await?;
    Ok(id)
}

/// まとめて1回だけ動かすジョブを積む（`delay_seconds` 後に実行）。まだ取り出されていない同じ `dedupe_key` の
/// ジョブがあれば、新しく積まずにその実行の時刻だけを延ばす（中身は最初に積んだもの）。
#[allow(clippy::too_many_arguments)]
pub async fn enqueue_debounced<'e>(
    executor: impl PgExecutor<'e>,
    keys: &KeyRing,
    workspace_id: Option<Uuid>,
    kind: &str,
    payload: &[u8],
    max_attempts: i32,
    dedupe_key: &str,
    delay_seconds: f64,
) -> Result<()> {
    let id = Uuid::new_v4();
    let sealed = keys.encrypt(payload, &aad(id, kind))?;
    sqlx::query(
        "INSERT INTO yomi.jobs (id, workspace_id, kind, payload_enc, max_attempts, dedupe_key, run_at)
         VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7))
         ON CONFLICT (dedupe_key) WHERE dedupe_key IS NOT NULL AND attempts = 0 AND failed_at IS NULL
         DO UPDATE SET run_at = EXCLUDED.run_at",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(kind)
    .bind(sealed)
    .bind(max_attempts)
    .bind(dedupe_key)
    .bind(delay_seconds)
    .execute(executor)
    .await?;
    Ok(())
}

/// 同じ `dedupe_key` のジョブが、待っている・実行中・やり直し待ちのどれでもないときだけ積む。積んだら true。
pub async fn enqueue_unless_queued<'e>(
    executor: impl PgExecutor<'e>,
    keys: &KeyRing,
    workspace_id: Option<Uuid>,
    kind: &str,
    payload: &[u8],
    max_attempts: i32,
    dedupe_key: &str,
) -> Result<bool> {
    let id = Uuid::new_v4();
    let sealed = keys.encrypt(payload, &aad(id, kind))?;
    let done = sqlx::query(
        "INSERT INTO yomi.jobs (id, workspace_id, kind, payload_enc, max_attempts, dedupe_key)
         SELECT $1, $2, $3, $4, $5, $6
         WHERE NOT EXISTS (SELECT 1 FROM yomi.jobs WHERE dedupe_key = $6 AND failed_at IS NULL)
         ON CONFLICT (dedupe_key) WHERE dedupe_key IS NOT NULL AND attempts = 0 AND failed_at IS NULL
         DO NOTHING",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(kind)
    .bind(sealed)
    .bind(max_attempts)
    .bind(dedupe_key)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 取り出したジョブ。
pub struct Claimed {
    pub id: Uuid,
    pub workspace_id: Option<Uuid>,
    pub kind: String,
    /// 復号した中身。復号できなければ None（そのジョブは失敗として扱う）。
    pub payload: Option<Vec<u8>>,
    pub attempts: i32,
    pub max_attempts: i32,
    /// 占有を始めた時刻（DBが記録する時刻より前なので、DBより先に期限が来たと見なす）。
    pub claimed_at: Instant,
}

impl Claimed {
    /// 実行中に何度も落ちて、やり直しの回数を使い切ったか。
    pub fn interrupted_too_often(&self) -> bool {
        self.attempts > self.max_attempts.saturating_add(EXTRA_INTERRUPTED_ATTEMPTS)
    }

    /// この結果の後に、もう一度やり直すか。
    pub fn retries_after(&self, outcome: Outcome) -> bool {
        matches!(outcome, Outcome::Retry(_)) && self.attempts < self.max_attempts
    }
}

type ClaimRow = (Uuid, Option<Uuid>, String, Option<Vec<u8>>, i32, i32);

/// 実行できるジョブを1つ取り出す（他の取り出し手と重ならない）。
/// 同時に実行している数が [`MAX_RUNNING_PER_WORKSPACE`] に達したワークスペースのジョブは後に回す。
/// 組織が2つ以上あるときの [`MAX_RUNNING_PER_ORGANIZATION`] も同じ。
/// フックのジョブ（[`ONE_AT_A_TIME_PER_WORKSPACE`]）は、同じワークスペースで実行中のものがあれば後に回す（Q120）。
/// 実行中の数を数えてから取り出すまでを、取り出し手の間で1つずつ行う（同時に数えると上限を超える）。
/// 取り出したジョブは `lock_seconds` の間、他の取り出し手から隠す（`jobs.lock_seconds`）。実行している間は
/// [`lease`] が延ばす。延ばされずに過ぎたら、取り出したプロセスが止まったものとして、やり直しの対象になる（INV-HA-03）。
pub async fn claim(pool: &PgPool, keys: &KeyRing, lock_seconds: u32) -> Result<Option<Claimed>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('yomi:jobs:claim', 0))")
        .execute(&mut *tx)
        .await?;
    // 接続と順番を待った時間は、占有の時間に入れない
    let claimed_at = Instant::now();
    let row: Option<ClaimRow> = sqlx::query_as(
        "WITH running AS (
             SELECT workspace_id, count(*) AS n, count(*) FILTER (WHERE kind = $2) AS hooks
             FROM yomi.jobs
             WHERE workspace_id IS NOT NULL AND failed_at IS NULL AND locked_until >= now()
             GROUP BY workspace_id
         ), full_organizations AS (
             SELECT w.organization_id
             FROM running r JOIN yomi.workspaces w ON w.id = r.workspace_id
             GROUP BY w.organization_id
             HAVING sum(r.n) >= $4
                AND EXISTS (SELECT 1 FROM yomi.workspaces o WHERE o.organization_id <> w.organization_id)
         )
         UPDATE yomi.jobs SET attempts = attempts + 1,
                locked_until = now() + make_interval(secs => $1)
         WHERE id = (
             SELECT j.id FROM yomi.jobs j
             LEFT JOIN running r ON r.workspace_id = j.workspace_id
             WHERE j.failed_at IS NULL AND j.run_at <= now()
               AND (j.locked_until IS NULL OR j.locked_until < now())
               AND COALESCE(r.n, 0) < $3
               AND NOT EXISTS (
                   SELECT 1 FROM yomi.workspaces w JOIN full_organizations f USING (organization_id)
                   WHERE w.id = j.workspace_id
               )
               AND (j.kind <> $2 OR COALESCE(r.hooks, 0) = 0)
             ORDER BY j.run_at
             FOR UPDATE OF j SKIP LOCKED
             LIMIT 1
         )
         RETURNING id, workspace_id, kind, payload_enc, attempts, max_attempts",
    )
    .bind(f64::from(lock_seconds))
    .bind(ONE_AT_A_TIME_PER_WORKSPACE)
    .bind(MAX_RUNNING_PER_WORKSPACE)
    .bind(MAX_RUNNING_PER_ORGANIZATION)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row.map(
        |(id, workspace_id, kind, sealed, attempts, max_attempts)| Claimed {
            payload: sealed.and_then(|s| keys.decrypt(&s, &aad(id, &kind)).ok()),
            id,
            workspace_id,
            kind,
            attempts,
            max_attempts,
            claimed_at,
        },
    ))
}

/// ジョブの結果。失敗の理由は種類だけ（宛先や相手の応答の本文を含めない）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// しばらくしてからやり直す。
    Retry(&'static str),
    /// やり直しても成功しない。
    Fail(&'static str),
}

/// n回目の試行の後に待つ秒数。
pub fn backoff_seconds(attempts: i32) -> f64 {
    let exp = attempts.saturating_sub(1).clamp(0, 30);
    (BASE_BACKOFF_SECONDS * 2f64.powi(exp)).min(MAX_BACKOFF_SECONDS)
}

/// 占有を外し、間隔を空けてやり直す。
pub async fn postpone(pool: &PgPool, job: &Claimed, reason: &str) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.jobs SET locked_until = NULL, last_error = $2,
                run_at = now() + make_interval(secs => $3)
         WHERE id = $1 AND attempts = $4",
    )
    .bind(job.id)
    .bind(reason)
    .bind(backoff_seconds(job.attempts))
    .bind(job.attempts)
    .execute(pool)
    .await?;
    Ok(())
}

/// 終わっていないジョブを、待たせずにほかのプロセスへ返す（このプロセスが止まるとき）。
/// 返さないと、占有の時間が過ぎるまで実行中の数に入り、同じワークスペースと組織のほかのジョブまで待たせる。
/// 数えた回数は戻さない（止まるたびに落ちるのと同じに扱い、際限なく繰り返さない）。
pub async fn release(pool: &PgPool, job: &Claimed) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.jobs SET locked_until = NULL, run_at = now()
         WHERE id = $1 AND attempts = $2 AND failed_at IS NULL",
    )
    .bind(job.id)
    .bind(job.attempts)
    .execute(pool)
    .await
    .context("cannot return a job to the queue")?;
    Ok(())
}

/// 結果を記録する。別の取り出し手が取り直した後（`attempts` が進んでいる）なら、何も書かない。
pub async fn finish(pool: &PgPool, job: &Claimed, outcome: Outcome) -> Result<()> {
    match outcome {
        Outcome::Done => {
            sqlx::query("DELETE FROM yomi.jobs WHERE id = $1 AND attempts = $2")
                .bind(job.id)
                .bind(job.attempts)
                .execute(pool)
                .await?;
        }
        Outcome::Retry(reason) if job.retries_after(outcome) => {
            postpone(pool, job, reason).await?;
        }
        Outcome::Retry(reason) | Outcome::Fail(reason) => {
            sqlx::query(
                "UPDATE yomi.jobs SET locked_until = NULL, last_error = $2, failed_at = now(),
                        payload_enc = NULL
                 WHERE id = $1 AND attempts = $3",
            )
            .bind(job.id)
            .bind(reason)
            .bind(job.attempts)
            .execute(pool)
            .await
            .context("cannot record job failure")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_is_capped() {
        assert_eq!(backoff_seconds(1), 30.0);
        assert_eq!(backoff_seconds(2), 60.0);
        assert_eq!(backoff_seconds(3), 120.0);
        assert_eq!(backoff_seconds(8), 3600.0);
        assert_eq!(backoff_seconds(1000), 3600.0);
        assert_eq!(backoff_seconds(0), 30.0);
    }
}
