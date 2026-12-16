//! 管理API: 公開の終了の予約（03-content-and-editing.md「公開の終了の予約」）と、日時を過ぎた記事を非公開にするジョブ。
//!
//! | メソッド | パス | 内容 |
//! |---|---|---|
//! | PUT | /api/admin/workspaces/{ws}/entries/{id}/unpublish-schedule | 予約する・日時を変える（`{unpublishAt}`） |
//! | DELETE | /api/admin/workspaces/{ws}/entries/{id}/unpublish-schedule | 予約を取り消す |
//!
//! - 公開できる人だけ。公開（`publish`）と公開の予約（`schedule`）の本文の `unpublishAt` でも、同じ操作の中で決められる。
//! - 日時を過ぎた記事は、ジョブを待たずに見えなくなる（`content::unpublish_schedule::not_ended`）。ジョブは、非公開にして、
//!   手で非公開にしたときと同じ Webhook とフックを送るだけ。
//! - 予約と取り消しは、誰が行っても監査ログに残す。予定どおりに終わったことは残さない（予約公開と同じ）。
//! - 非公開と同じく、移行待ちの間も受け付ける。

use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::AppState;
use super::admin_entries::{db, parse};
use super::admin_publishing::{notify_webhooks, publisher, schedule_hooks};
use super::admin_scheduling::fail_publish_schedule;
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::audit::action;
use crate::content::scheduling::{self, TimeCheck};
use crate::content::{publishing, unpublish_schedule};
use crate::jobs::{self, Outcome};
use crate::webhooks::{self, EntryEvent, ScheduleEvent};
use crate::workspace_db::{self, WorkspaceDb};

/// 日時を過ぎた記事を非公開にするジョブの種類。
pub const JOB_KIND: &str = "scheduled_unpublish";
/// ジョブのやり直しの回数の上限（失敗しうるのはDBの一時的な不調だけ）。
const MAX_ATTEMPTS: i32 = 64;
/// 終了の日時を過ぎて公開できなかった予約公開の理由。
const TIME_PASSED: &str = "unpublish_time_passed";

/// 公開と公開の予約の本文の `unpublishAt`。
#[derive(Debug, Default)]
pub enum Change {
    /// 項目がない（いまの予約のまま）。
    #[default]
    Keep,
    /// null（予約を取り消す）。
    Cancel,
    /// 日時（予約する・変える）。
    Set(String),
}

impl<'de> Deserialize<'de> for Change {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Option::<String>::deserialize(d)?.map_or(Change::Cancel, Change::Set))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnpublishRequest {
    /// 公開を終える日時（RFC 3339）。
    unpublish_at: String,
}

/// 日時を過ぎた記事を非公開にするジョブの中身。
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    workspace_id: Uuid,
    entry_id: Uuid,
}

fn invalid_time(message: &'static str) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_unpublish_at",
        message,
    )
}

pub(super) fn before_publish() -> ApiError {
    invalid_time("The end of publication must be after the scheduled publication.")
}

fn refused(r: unpublish_schedule::Refused) -> ApiError {
    use unpublish_schedule::Refused;
    match r {
        Refused::NotFound => ApiError::not_found(),
        Refused::NotPublished => ApiError::new(
            StatusCode::CONFLICT,
            "nothing_to_unpublish",
            "This entry is neither published nor scheduled to be published.",
        ),
        Refused::BeforePublish => before_publish(),
    }
}

/// 呼び出し側のトランザクションの中で予約し、ジョブを積み、監査ログに残す。
async fn set(
    state: &AppState,
    tx: &mut Transaction<'_, Postgres>,
    db: &WorkspaceDb,
    id: Uuid,
    unpublish_at: &str,
    actor: Uuid,
) -> Result<(), ApiError> {
    if !scheduling::well_formed_time(unpublish_at) {
        return Err(invalid_time(
            "`unpublishAt` must be an RFC 3339 date and time.",
        ));
    }
    match scheduling::check_time(tx, unpublish_at, unpublish_schedule::MAX_AHEAD_SECONDS).await? {
        TimeCheck::Ok => {}
        TimeCheck::Invalid => {
            return Err(invalid_time("`unpublishAt` is not a valid date and time."));
        }
        TimeCheck::OutOfRange => {
            return Err(invalid_time(
                "`unpublishAt` must be in the future and within five years.",
            ));
        }
    }
    unpublish_schedule::set(tx, id, unpublish_at)
        .await?
        .map_err(refused)?;
    let delay = scheduling::seconds_until(tx, unpublish_at).await?;
    // 予約と同じトランザクションで積む。日時を変えたときは、待っているジョブの時刻だけを変える
    // （取り消した予約のジョブが動いても、日時を過ぎた予約がなければ何もしない）
    workspace_db::leave_role(tx).await?;
    jobs::enqueue_debounced(
        &mut **tx,
        &state.keys,
        Some(db.workspace_id),
        JOB_KIND,
        &serde_json::to_vec(&Job {
            workspace_id: db.workspace_id,
            entry_id: id,
        })
        .map_err(anyhow::Error::from)?,
        MAX_ATTEMPTS,
        &format!("{JOB_KIND}:{}:{id}", db.workspace_id),
        delay,
    )
    .await?;
    workspace_db::enter_role(tx, db).await?;
    workspace_db::audit(
        tx,
        db,
        Some(db.workspace_id),
        Some(actor),
        action::ENTRY_UNPUBLISH_SCHEDULED,
        &[id],
    )
    .await?;
    Ok(())
}

/// 予約の取り消しを監査ログに残す（取り消していなければ何もしない）。
async fn audit_cancel(
    tx: &mut Transaction<'_, Postgres>,
    db: &WorkspaceDb,
    id: Uuid,
    cancelled: bool,
    actor: Option<Uuid>,
) -> anyhow::Result<()> {
    if cancelled {
        workspace_db::audit(
            tx,
            db,
            Some(db.workspace_id),
            actor,
            action::UNPUBLISH_SCHEDULE_CANCELLED,
            &[id],
        )
        .await?;
    }
    Ok(())
}

/// 公開と公開の予約の本文の `unpublishAt` を、その操作と同じトランザクションで反映する（公開・予約を済ませた後に呼ぶ）。
pub(super) async fn apply(
    state: &AppState,
    tx: &mut Transaction<'_, Postgres>,
    db: &WorkspaceDb,
    id: Uuid,
    change: &Change,
    actor: Uuid,
) -> Result<(), ApiError> {
    match change {
        Change::Keep => {}
        Change::Cancel => {
            let cancelled = unpublish_schedule::cancel(tx, id).await?;
            audit_cancel(tx, db, id, cancelled, Some(actor)).await?;
        }
        Change::Set(at) => set(state, tx, db, id, at, actor).await?,
    }
    Ok(())
}

/// 公開中でも公開の予約の待ちでもなくなっていれば、公開の終了の予約も取り消す（非公開・削除などと同じトランザクションで呼ぶ）。
pub(super) async fn cancel_if_idle(
    tx: &mut Transaction<'_, Postgres>,
    db: &WorkspaceDb,
    id: Uuid,
    actor: Option<Uuid>,
) -> anyhow::Result<()> {
    let cancelled = unpublish_schedule::cancel_if_idle(tx, id).await?;
    audit_cancel(tx, db, id, cancelled, actor).await
}

pub async fn put(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
    JsonBody(req): JsonBody<UnpublishRequest>,
) -> Result<StatusCode, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    publisher(&state, &current, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    set(&state, &mut tx, &db, id, &req.unpublish_at, current.user_id).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    publisher(&state, &current, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let cancelled = unpublish_schedule::cancel(&mut tx, id).await?;
    if !cancelled {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "no_unpublish_schedule",
            "This entry has no scheduled end of publication.",
        ));
    }
    audit_cancel(&mut tx, &db, id, cancelled, Some(current.user_id)).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// ジョブを1つ実行する。
pub async fn run(state: &AppState, payload: &[u8]) -> anyhow::Result<Outcome> {
    let Ok(job) = serde_json::from_slice::<Job>(payload) else {
        return Ok(Outcome::Fail("invalid_payload"));
    };
    if let Some(db) = workspace_db::lookup(&state.pool, job.workspace_id).await? {
        finish(state, &db, job.entry_id).await?;
    }
    Ok(Outcome::Done)
}

/// 日時を過ぎた記事を非公開にし、Webhook とフックを送る。日時を過ぎた予約がなければ何もしない。
/// 終える日時は公開の予約の時刻より後なので、まだ公開できていない予約公開があれば、公開せずに失敗にする。
pub(super) async fn finish(state: &AppState, db: &WorkspaceDb, id: Uuid) -> anyhow::Result<()> {
    let ws = db.workspace_id;
    let mut tx = workspace_db::begin(&state.pool, db).await?;
    if !unpublish_schedule::take_due(&mut tx, id).await? {
        return Ok(());
    }
    let was_published = publishing::unpublish(&mut tx, id).await? == Some(true);
    let failed = match scheduling::open(&mut tx, id).await? {
        Some(s) => fail_publish_schedule(&mut tx, db, id, s.id, TIME_PASSED).await?,
        None => false,
    };
    let entry = webhooks::entry_ref(&mut tx, id).await?;
    tx.commit().await?;
    if failed && let Some(entry) = &entry {
        let event = ScheduleEvent::Cancelled { reason: "failed" };
        if let Err(e) = webhooks::emit_schedule(&state.pool, &state.keys, ws, entry, event).await {
            tracing::error!(workspace_id = %ws, entry_id = %id, "cannot queue webhooks: {e:#}");
        }
    }
    if was_published {
        notify_webhooks(state, ws, &[EntryEvent::Unpublished], entry).await;
        schedule_hooks(state, ws, id, EntryEvent::Unpublished, None).await;
    }
    Ok(())
}
