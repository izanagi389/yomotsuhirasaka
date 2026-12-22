//! 見張りのワークスペースごとの予定と設定（`yomi.link_check_runs`）。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// 選べる間隔（日）。
const INTERVAL_DAYS: std::ops::RangeInclusive<i32> = 1..=30;

/// 見張りの設定。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    /// 確かめる間隔（日）。null なら予定の確かめを止める。
    #[serde(deserialize_with = "Option::deserialize")]
    pub interval_days: Option<i32>,
}

impl Settings {
    pub fn problem(&self) -> Option<&'static str> {
        self.interval_days
            .is_some_and(|d| !INTERVAL_DAYS.contains(&d))
            .then_some("`intervalDays` must be between 1 and 30, or null to stop scheduled checks")
    }
}

/// 見張りの今の様子。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub interval_days: Option<i32>,
    /// 確かめている途中か、まもなく始める。
    pub running: bool,
    /// 次の予定の時刻（予定の確かめを止めていれば null）。
    pub next_run_at: Option<String>,
}

/// 予定の行がなければ作る（新しいワークスペースの行は、普段は常駐の処理が作る）。
async fn ensure(conn: &mut PgConnection, ws: Uuid) -> Result<()> {
    sqlx::query(
        "INSERT INTO yomi.link_check_runs (workspace_id) VALUES ($1)
         ON CONFLICT (workspace_id) DO NOTHING",
    )
    .bind(ws)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn overview(conn: &mut PgConnection, ws: Uuid) -> Result<Overview> {
    ensure(conn, ws).await?;
    let (interval_days, running, next_run_at) = sqlx::query_as(
        r#"SELECT interval_days, requested_at IS NOT NULL OR started_at IS NOT NULL,
                  CASE WHEN interval_days IS NOT NULL
                       THEN to_char(next_run_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"') END
           FROM yomi.link_check_runs WHERE workspace_id = $1"#,
    )
    .bind(ws)
    .fetch_one(conn)
    .await?;
    Ok(Overview {
        interval_days,
        running,
        next_run_at,
    })
}

/// 間隔を変える。短くしたら次の予定を早め、止めたら途中の確かめもやめる。
pub async fn change(conn: &mut PgConnection, ws: Uuid, settings: &Settings) -> Result<()> {
    ensure(conn, ws).await?;
    sqlx::query(
        "UPDATE yomi.link_check_runs SET interval_days = $2,
             next_run_at = LEAST(next_run_at, now() + make_interval(days => $2)),
             started_at = CASE WHEN $2 IS NOT NULL THEN started_at END,
             requested_at = CASE WHEN $2 IS NOT NULL THEN requested_at END
         WHERE workspace_id = $1 AND interval_days IS DISTINCT FROM $2",
    )
    .bind(ws)
    .bind(settings.interval_days)
    .execute(conn)
    .await?;
    Ok(())
}

/// 予定を待たずに始めるよう求める（途中の確かめがあれば、すべてのリンクを確かめ直す）。
pub async fn request(conn: &mut PgConnection, ws: Uuid) -> Result<()> {
    ensure(conn, ws).await?;
    sqlx::query("UPDATE yomi.link_check_runs SET requested_at = clock_timestamp(), retry_at = NULL WHERE workspace_id = $1")
        .bind(ws)
        .execute(conn)
        .await?;
    Ok(())
}

/// 始める時刻の来たワークスペース。
pub(super) async fn starting(pool: &PgPool) -> Result<Vec<Uuid>> {
    sqlx::query(
        "INSERT INTO yomi.link_check_runs (workspace_id) SELECT id FROM yomi.workspaces
         ON CONFLICT (workspace_id) DO NOTHING",
    )
    .execute(pool)
    .await?;
    Ok(sqlx::query_scalar(
        "SELECT workspace_id FROM yomi.link_check_runs
         WHERE (retry_at IS NULL OR retry_at <= now())
           AND (requested_at IS NOT NULL
                OR (started_at IS NULL AND interval_days IS NOT NULL AND next_run_at <= now()))
         ORDER BY requested_at NULLS LAST, next_run_at LIMIT 10",
    )
    .fetch_all(pool)
    .await?)
}

/// 今すぐ確かめる求めの時刻（なければ None）。リンクを集める前に読み、[`begin`] に渡す。
pub(super) async fn requested_at(pool: &PgPool, ws: Uuid) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT requested_at::text FROM yomi.link_check_runs WHERE workspace_id = $1",
    )
    .bind(ws)
    .fetch_one(pool)
    .await?)
}

/// リンクを集め終え、1回の確かめを始める。集めている間に来た次の求めは残し、予定を止められていたら始めない。
pub(super) async fn begin(pool: &PgPool, ws: Uuid, requested_at: Option<&str>) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.link_check_runs SET started_at = now(), retry_at = NULL,
             requested_at = CASE WHEN requested_at > $2::text::timestamptz OR $2 IS NULL THEN requested_at END
         WHERE workspace_id = $1 AND (requested_at IS NOT NULL OR interval_days IS NOT NULL)",
    )
    .bind(ws)
    .bind(requested_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// 途中のワークスペース。毎回違う順に見て、どれも進むようにする。
pub(super) async fn running(pool: &PgPool) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT workspace_id FROM yomi.link_check_runs
         WHERE started_at IS NOT NULL AND (retry_at IS NULL OR retry_at <= now()) ORDER BY random()",
    )
    .fetch_all(pool)
    .await?)
}

/// 次の予定の時刻まで終わらなかったか。
pub(super) async fn overdue(pool: &PgPool, ws: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT started_at + make_interval(days => COALESCE(interval_days, 7)) <= now()
         FROM yomi.link_check_runs WHERE workspace_id = $1 AND started_at IS NOT NULL",
    )
    .bind(ws)
    .fetch_optional(pool)
    .await?
    .unwrap_or(false))
}

/// 1回を終え、次の予定を決める。
pub(super) async fn finish(pool: &PgPool, ws: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.link_check_runs SET started_at = NULL, retry_at = NULL,
             next_run_at = GREATEST(now(), started_at + make_interval(days => COALESCE(interval_days, 7)))
         WHERE workspace_id = $1 AND started_at IS NOT NULL",
    )
    .bind(ws)
    .execute(pool)
    .await?;
    Ok(())
}

/// 失敗したワークスペースを、1時間後にやり直す。求めと、途中の回は残す。
pub(super) async fn postpone(pool: &PgPool, ws: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.link_check_runs SET retry_at = now() + interval '1 hour' WHERE workspace_id = $1",
    )
    .bind(ws)
    .execute(pool)
    .await?;
    Ok(())
}
