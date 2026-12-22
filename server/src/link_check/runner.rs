//! 見張りの常駐の処理（06-corrections-and-freshness.md「リンクと引用元の見張り」）。
//!
//! - ワークスペースごとに、予定の時刻になったら公開中の記事のリンクを集めて1回の確かめを始める（`yomi.link_check_runs`）。
//! - 確かめは少しずつ進める。1つのワークスペースのリンクが多くても、ほかのワークスペースを待たせない。
//! - 複数のプロセスで動かしても、1つのプロセスだけが行う（`periodic`）。途中で止まっても、印（`due`）の残りから続ける。
//! - 記事の公開状態と確認期限には触れない（INV-LNK-03）。

use std::time::Duration;

use anyhow::{Context as _, Result};
use sqlx::PgPool;
use tokio::task::JoinSet;
use uuid::Uuid;

use super::page::Checked;
use super::{links, page, store};
use crate::content;
use crate::egress::Egress;
use crate::http::AppState;
use crate::periodic::{self, Task};
use crate::workspace_db::{self, WorkspaceDb};

/// 確かめるものがないとき（または失敗したとき）の、次に見るまでの時間。
const IDLE: Duration = Duration::from_secs(10);
/// 確かめている途中の、次に見るまでの時間。
const BUSY: Duration = Duration::from_secs(1);
/// 1つのワークスペースの確かめの間隔（日）。
const INTERVAL_DAYS: i32 = 7;
/// リンクを集めるときに、1つのトランザクションで読む記事の数。
const COLLECT_BATCH: i64 = 100;
/// 1回の処理で確かめる URL の数と、そのうち1つのワークスペースの数。
const PER_TICK: usize = 32;
const PER_WORKSPACE: i64 = 8;
/// 並べて送る数。
const PARALLEL: usize = 8;

/// 見張りの常駐の処理を始める。送信の仕組みがない・見張りを動かさない設定なら、何もしない。
pub fn spawn(state: AppState) {
    let Some(egress) = state.egress.clone() else {
        return;
    };
    // 出口のプロキシがホスト名で中継する設定（起動時に警告している）
    if egress.for_link_checks().is_none() {
        return;
    }
    let interval = Duration::from_secs(state.config.link_check.host_interval_seconds.into());
    tokio::spawn(async move {
        loop {
            let work = run_once(&state.pool, &egress, interval);
            let next = match periodic::exclusively(&state.pool, Task::LinkCheck, work).await {
                Ok(Some(Ok(true))) => BUSY,
                Ok(Some(Ok(false)) | None) => IDLE,
                Ok(Some(Err(e))) | Err(e) => {
                    tracing::error!("link checks: {e:#}");
                    IDLE
                }
            };
            tokio::time::sleep(next).await;
        }
    });
}

/// 予定の来たワークスペースの確かめを始め、途中のものを少し進める。まだ残りがあれば true。
/// 1つのワークスペースの失敗で、ほかのワークスペースを止めない。
pub async fn run_once(pool: &PgPool, egress: &Egress, host_interval: Duration) -> Result<bool> {
    sqlx::query(
        "INSERT INTO yomi.link_check_runs (workspace_id) SELECT id FROM yomi.workspaces
         ON CONFLICT (workspace_id) DO NOTHING",
    )
    .execute(pool)
    .await?;
    let starting: Vec<Uuid> = sqlx::query_scalar(
        "SELECT workspace_id FROM yomi.link_check_runs
         WHERE started_at IS NULL AND next_run_at <= now() ORDER BY next_run_at LIMIT 10",
    )
    .fetch_all(pool)
    .await?;
    for ws in starting {
        if let Err(e) = start(pool, ws).await {
            tracing::error!(workspace = %ws, "collecting links to check: {e:#}");
            postpone(pool, ws).await?;
        }
    }
    // 毎回違う順に見て、どのワークスペースも進むようにする
    let running: Vec<Uuid> = sqlx::query_scalar(
        "SELECT workspace_id FROM yomi.link_check_runs WHERE started_at IS NOT NULL ORDER BY random()",
    )
    .fetch_all(pool)
    .await?;
    let mut batch = Vec::new();
    for ws in &running {
        if batch.len() >= PER_TICK {
            break;
        }
        match pick(pool, *ws).await {
            Ok(picked) => batch.extend(picked),
            Err(e) => {
                tracing::error!(workspace = %ws, "choosing links to check: {e:#}");
                postpone(pool, *ws).await?;
            }
        }
    }
    check_all(pool, egress, host_interval, batch).await;
    Ok(!running.is_empty())
}

/// 公開中の記事のリンクを集め、1回の確かめを始める。
async fn start(pool: &PgPool, ws: Uuid) -> Result<()> {
    let (Some(db), Some(applied)) = (
        workspace_db::lookup(pool, ws).await?,
        content::applied_schema(pool, ws).await?,
    ) else {
        // 移行待ちなど。後でまた試す
        return postpone(pool, ws).await;
    };
    let own = links::OwnHosts::of(&applied.manifest);
    let mut after = None;
    loop {
        let mut tx = workspace_db::begin(pool, &db).await?;
        let rows = store::published(&mut tx, after, COLLECT_BATCH).await?;
        let mut found = Vec::new();
        for (entry_id, version_id, content_type, fields) in &rows {
            let fields = serde_json::from_str(fields).context("a published version is not JSON")?;
            let links = links::in_fields(&applied.manifest, content_type, &fields, &own);
            found.push((*entry_id, *version_id, links));
        }
        store::replace_links(&mut tx, &found).await?;
        tx.commit().await?;
        match rows.last() {
            Some((id, ..)) => after = Some(*id),
            None => break,
        }
    }
    let mut tx = workspace_db::begin(pool, &db).await?;
    store::begin_run(&mut tx).await?;
    tx.commit().await?;
    sqlx::query("UPDATE yomi.link_check_runs SET started_at = now() WHERE workspace_id = $1")
        .bind(ws)
        .execute(pool)
        .await?;
    Ok(())
}

/// 失敗したワークスペースを、1時間後にやり直す。
async fn postpone(pool: &PgPool, ws: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.link_check_runs SET started_at = NULL, next_run_at = now() + interval '1 hour'
         WHERE workspace_id = $1",
    )
    .bind(ws)
    .execute(pool)
    .await?;
    Ok(())
}

/// 確かめる URL 1件。
struct Target {
    db: WorkspaceDb,
    url_hash: Vec<u8>,
    url: String,
}

/// ワークスペースの、この回にまだ確かめていない URL を選ぶ。なければ、この回を終える。
async fn pick(pool: &PgPool, ws: Uuid) -> Result<Vec<Target>> {
    let Some(db) = workspace_db::lookup(pool, ws).await? else {
        return Ok(Vec::new());
    };
    let mut tx = workspace_db::begin(pool, &db).await?;
    let mut due = store::due(&mut tx, PER_WORKSPACE).await?;
    tx.commit().await?;
    // 次の予定の時刻まで終わらない回は打ち切る（残りは、次の回で先に選ばれる）
    let overdue: bool = sqlx::query_scalar(
        "SELECT started_at + make_interval(days => $2) <= now()
         FROM yomi.link_check_runs WHERE workspace_id = $1 AND started_at IS NOT NULL",
    )
    .bind(ws)
    .bind(INTERVAL_DAYS)
    .fetch_optional(pool)
    .await?
    .unwrap_or(false);
    if overdue {
        due.clear();
    }
    if due.is_empty() {
        sqlx::query(
            "UPDATE yomi.link_check_runs
             SET next_run_at = GREATEST(now(), started_at + make_interval(days => $2)), started_at = NULL
             WHERE workspace_id = $1",
        )
        .bind(ws)
        .bind(INTERVAL_DAYS)
        .execute(pool)
        .await?;
    }
    Ok(due
        .into_iter()
        .map(|(url_hash, url)| Target {
            db: db.clone(),
            url_hash,
            url,
        })
        .collect())
}

/// 選んだ URL を、[`PARALLEL`] 件ずつ並べて確かめる。
async fn check_all(pool: &PgPool, egress: &Egress, host_interval: Duration, batch: Vec<Target>) {
    let mut tasks = JoinSet::new();
    for target in batch {
        if tasks.len() >= PARALLEL {
            log_failure(tasks.join_next().await);
        }
        let (pool, egress) = (pool.clone(), egress.clone());
        tasks.spawn(async move {
            let done = check(&pool, &egress, host_interval, &target).await;
            if done.is_err() {
                // 同じ URL を繰り返し試して、同じホストのほかの URL を待たせないように、次の回に回す
                skip(&pool, &target).await?;
            }
            done
        });
    }
    while let Some(done) = tasks.join_next().await {
        log_failure(Some(done));
    }
}

fn log_failure(done: Option<Result<Result<()>, tokio::task::JoinError>>) {
    // URL は本文の一部なので、ログには書かない。パニックの文言にも、扱っていた内容が入りうる
    match done {
        Some(Ok(Err(e))) => tracing::error!("checking a link: {e:#}"),
        Some(Err(e)) => tracing::error!(panic = e.is_panic(), "checking a link was aborted"),
        Some(Ok(Ok(()))) | None => {}
    }
}

async fn check(
    pool: &PgPool,
    egress: &Egress,
    host_interval: Duration,
    target: &Target,
) -> Result<()> {
    // 使う瞬間に、今の公開状態と照合する（原則3）。送っている間はトランザクションを持たない
    let mut tx = workspace_db::begin(pool, &target.db).await?;
    let linked = store::still_linked(&mut tx, &target.url_hash).await?;
    tx.commit().await?;
    if !linked {
        return Ok(());
    }
    let (seen, whole_host) = match page::check(egress, pool, &target.url, host_interval).await? {
        Checked::Busy => return Ok(()),
        Checked::Link(seen) => (seen, false),
        Checked::Host(seen) => (seen, true),
    };
    let mut tx = workspace_db::begin(pool, &target.db).await?;
    let results: Vec<_> = store::memories(&mut tx, &target.url_hash, whole_host)
        .await?
        .into_iter()
        .map(|(url_hash, memory)| {
            let (status, memory) = memory.next(&seen);
            (url_hash, status, memory)
        })
        .collect();
    store::record(&mut tx, &results).await?;
    tx.commit().await?;
    Ok(())
}

async fn skip(pool: &PgPool, target: &Target) -> Result<()> {
    let mut tx = workspace_db::begin(pool, &target.db).await?;
    store::skip(&mut tx, &target.url_hash).await?;
    tx.commit().await?;
    Ok(())
}
