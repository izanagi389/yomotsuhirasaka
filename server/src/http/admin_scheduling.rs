//! 管理API: 予約公開（03-content-and-editing.md「予約公開（Q78）」、Q133、計画の9番）と、予約の時刻に公開するジョブ。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/workspaces/{ws}/entries/{id}/schedule | 開いている予約と、最後の予約 | 所属者・サーバー管理者 |
//! | PUT | /api/admin/workspaces/{ws}/entries/{id}/schedule | 予約する・予約し直す（`{revision, publishAt, unpublishAt?}`） | 公開できる人 |
//! | DELETE | /api/admin/workspaces/{ws}/entries/{id}/schedule | 予約を取り消す | 公開できる人 |
//! | GET | /api/admin/workspaces/{ws}/schedules | 「要対応」用: やり直している予約（公開できる人に）と、自分の予約で訂正による取り消しか失敗になったもの | 所属者・サーバー管理者 |
//!
//! - 予約のときに、公開と同じ検査と計算（スキーマ、公開前のフック、URL生成関数、URLの重なり、本文の変換）を済ませて保存する。
//!   その後の下書きの編集は予約版に影響しない。「訂正として公開」は予約できない（INV-SCHED-02）。
//! - 予約の時刻にジョブが公開する。公開日時は実際に公開した日時。公開できなければ理由を残してジョブの間隔でやり直し、
//!   予約の時刻から24時間たったら失敗にする。
//! - 開いているレビュー依頼は、予約した時点で「予約済み」として閉じる。
//! - Webhook: `entry.scheduled`（予約の時刻）と `entry.schedule_cancelled`（理由）。予約版の新しいURLは送らない。

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AppState;
use super::admin_entries::{db, parse, readable, reader, writable};
use super::admin_publishing::{
    notify_webhooks, publish_events, publisher, refused, schedule_hooks,
};
use super::admin_reviews::{Person, publisher_people};
use super::admin_unpublish_schedule::{self, Change};
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access::{Access, Role};
use crate::audit::action;
use crate::auth::session::Current;
use crate::content::entries::{self, Summary};
use crate::content::publishing::{self, Refused, Scripts};
use crate::content::scheduling::{self, Reason, Schedule, TimeCheck};
use crate::content::{applied_schema, reviews, unpublish_schedule};
use crate::jobs::{self, Outcome};
use crate::script::Host;
use crate::webhooks::{self, ScheduleEvent};
use crate::workspace_db;

/// 予約の時刻に公開するジョブの種類。
pub const JOB_KIND: &str = "scheduled_publish";
/// ジョブのやり直しの回数の上限（間隔は最大1時間なので、24時間を十分に超える）。
const MAX_ATTEMPTS: i32 = 64;

fn can_publish(access: &Access) -> bool {
    access.server_admin || matches!(access.role, Some(Role::Admin | Role::Editor))
}

/// 応答の予約。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleView {
    #[serde(flatten)]
    pub(super) schedule: Schedule,
    /// 予約した人（いまも公開できる人のときだけ。それ以外は null）。
    scheduled_by_person: Option<Person>,
}

pub(super) async fn views(
    state: &AppState,
    ws: Uuid,
    list: Vec<Schedule>,
) -> Result<Vec<ScheduleView>, ApiError> {
    let ids: Vec<Uuid> = list.iter().map(|s| s.scheduled_by).collect();
    let people = publisher_people(state, ws, &ids).await?;
    Ok(list
        .into_iter()
        .map(|s| ScheduleView {
            scheduled_by_person: people.get(&s.scheduled_by).cloned(),
            schedule: s,
        })
        .collect())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntrySchedule {
    /// 開いている予約（やり直している間も）。
    open: Option<ScheduleView>,
    /// 最後の予約（閉じたものも。取り消しや失敗を示すため）。
    latest: Option<ScheduleView>,
}

async fn entry_schedule(state: &AppState, ws: Uuid, id: Uuid) -> Result<EntrySchedule, ApiError> {
    let db = db(state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    if !publishing::exists(&mut tx, id).await? {
        return Err(ApiError::not_found());
    }
    let open = scheduling::open(&mut tx, id).await?;
    let latest = scheduling::latest(&mut tx, id).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    // 最後の予約が開いている予約と同じなら、latest には入れない
    let latest = latest.filter(|l| open.as_ref().is_none_or(|o| o.id != l.id));
    let open = views(state, ws, open.into_iter().collect()).await?.pop();
    let latest = views(state, ws, latest.into_iter().collect()).await?.pop();
    Ok(EntrySchedule { open, latest })
}

pub async fn get_schedule(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<Json<EntrySchedule>, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    reader(&state, &current, ws).await?;
    Ok(Json(entry_schedule(&state, ws, id).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleRequest {
    /// 予約する下書きのリビジョン番号（読んだときの値）。
    revision: i64,
    /// 公開する時刻（RFC 3339）。
    publish_at: String,
    /// 訂正として公開の予約は受け付けない（送られたら断る）。
    #[serde(default)]
    correction: bool,
    #[serde(default)]
    correction_note: Option<serde_json::Value>,
    /// 公開を終える日時（項目がなければいまの予約のまま、null なら取り消す）。
    #[serde(default)]
    unpublish_at: Change,
}

fn invalid_time(message: &'static str) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_publish_at",
        message,
    )
}

pub async fn put_schedule(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
    JsonBody(req): JsonBody<ScheduleRequest>,
) -> Result<Json<EntrySchedule>, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    publisher(&state, &current, ws).await?;
    if req.correction || req.correction_note.is_some() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "cannot_schedule_correction",
            "Publishing as a correction cannot be scheduled. Publish the correction now.",
        ));
    }
    if !scheduling::well_formed_time(&req.publish_at) {
        return Err(invalid_time(
            "`publishAt` must be an RFC 3339 date and time.",
        ));
    }
    let db = db(&state, ws).await?;
    crate::signing::ensure(&state.pool, &state.keys, ws).await?;
    let _hook_slot = state.hook_slot(ws).await?;
    // 公開の終了の日時を過ぎて、まだ非公開にしていなければ、先に終わらせる（終わった予約が、新しい予約を失敗にしないように）
    admin_unpublish_schedule::finish(&state, &db, id).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    // 公開と同じロックを取り、テンプレートの切り替えと重ならないようにしてからスキーマを読む（`schema::switch`）。
    // 重なると、古いテンプレートで計算した予約版が、切り替えの後に保存される。署名はしない
    crate::signing::locked(&mut tx, &db, &state.keys, ws).await?;
    let applied = writable(&state, ws).await?;
    match scheduling::check_time(&mut tx, &req.publish_at, scheduling::MAX_AHEAD_SECONDS).await? {
        TimeCheck::Ok => {}
        TimeCheck::Invalid => {
            return Err(invalid_time("`publishAt` is not a valid date and time."));
        }
        TimeCheck::OutOfRange => {
            return Err(invalid_time(
                "`publishAt` must be in the future and within a year.",
            ));
        }
    }
    let scripts = Scripts {
        engine: &state.scripts,
        host: Host::new(state.pool.clone(), db.clone()),
    };
    let prepared =
        match publishing::prepare_scheduled(&mut tx, &applied.manifest, &scripts, id, req.revision)
            .await?
        {
            Ok(p) => p,
            Err(r) => return Err(refused(r)),
        };
    let schedule_id = Uuid::new_v4();
    let delay = scheduling::seconds_until(&mut tx, &req.publish_at).await?;
    let (_, created) = scheduling::create(
        &mut tx,
        schedule_id,
        id,
        &req.publish_at,
        req.revision,
        &prepared,
        current.user_id,
    )
    .await?;
    admin_unpublish_schedule::apply(&state, &mut tx, &db, id, &req.unpublish_at, current.user_id)
        .await?;
    if !unpublish_schedule::is_after_publish(&mut tx, id).await? {
        return Err(admin_unpublish_schedule::before_publish());
    }
    reviews::close(
        &mut tx,
        id,
        reviews::State::Scheduled,
        current.user_id,
        None,
    )
    .await?;
    let entry = webhooks::entry_ref(&mut tx, id).await?;
    // 公開のジョブは、予約と同じトランザクションで積む（確定の前に動いて、予約を見つけられずに終わらないように）
    workspace_db::leave_role(&mut tx).await?;
    jobs::enqueue_debounced(
        &mut *tx,
        &state.keys,
        Some(ws),
        JOB_KIND,
        &serde_json::to_vec(&Job {
            workspace_id: ws,
            schedule_id,
        })
        .map_err(anyhow::Error::from)?,
        MAX_ATTEMPTS,
        &format!("{JOB_KIND}:{schedule_id}"),
        delay,
    )
    .await?;
    workspace_db::enter_role(&mut tx, &db).await?;
    workspace_db::audit(
        &mut tx,
        &db,
        Some(ws),
        Some(current.user_id),
        action::ENTRY_SCHEDULED,
        &[id, schedule_id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    if let Some(entry) = entry {
        let event = ScheduleEvent::Scheduled {
            at: &created.publish_at,
        };
        if let Err(e) = webhooks::emit_schedule(&state.pool, &state.keys, ws, &entry, event).await {
            tracing::error!(workspace_id = %ws, entry_id = %id, "cannot queue webhooks: {e:#}");
        }
    }
    Ok(Json(entry_schedule(&state, ws, id).await?))
}

pub async fn delete_schedule(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    publisher(&state, &current, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    unpublish_schedule::lock(&mut tx, id).await?;
    let cancelled = scheduling::cancel(&mut tx, id, Reason::Cancelled, current.user_id)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "no_schedule",
                "This entry has no scheduled publication.",
            )
        })?;
    let entry = webhooks::entry_ref(&mut tx, id).await?;
    audit_cancel(
        &mut tx,
        &db,
        ws,
        id,
        Reason::Cancelled,
        current.user_id,
        cancelled.id,
    )
    .await?;
    admin_unpublish_schedule::cancel_if_idle(&mut tx, &db, id, Some(current.user_id)).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    after_cancel(&state, ws, id, entry, Reason::Cancelled).await;
    Ok(StatusCode::NO_CONTENT)
}

/// 予約の取り消しを、取り消しと同じトランザクションで監査ログに記録する。訂正による取り消しは、決定どおり分けて記録する（Q133）。
pub(super) async fn audit_cancel(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    db: &workspace_db::WorkspaceDb,
    ws: Uuid,
    id: Uuid,
    reason: Reason,
    actor: Uuid,
    schedule_id: Uuid,
) -> Result<(), ApiError> {
    let act = if reason == Reason::Corrected {
        action::SCHEDULE_CANCELLED_BY_CORRECTION
    } else {
        action::SCHEDULE_CANCELLED
    };
    workspace_db::audit(tx, db, Some(ws), Some(actor), act, &[id, schedule_id]).await?;
    Ok(())
}

/// 予約を取り消した後（コミットの後）: Webhook。監査ログは [`audit_cancel`] でコミットの前に書く。
pub(super) async fn after_cancel(
    state: &AppState,
    ws: Uuid,
    id: Uuid,
    entry: Option<webhooks::EntryRef>,
    reason: Reason,
) {
    if let Some(entry) = entry {
        let event = ScheduleEvent::Cancelled {
            reason: reason.as_str(),
        };
        if let Err(e) = webhooks::emit_schedule(&state.pool, &state.keys, ws, &entry, event).await {
            tracing::error!(workspace_id = %ws, entry_id = %id, "cannot queue webhooks: {e:#}");
        }
    }
}

/// 一覧の1件（予約と、記事の要約）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    schedule: ScheduleView,
    entry: Summary,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lists {
    /// やり直している予約（公開できる人にだけ）。
    retrying: Vec<Item>,
    /// 自分の予約で、訂正による取り消しか失敗になったもの。
    attention: Vec<Item>,
}

pub async fn lists(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<Lists>, ApiError> {
    let ws = parse(&ws)?;
    let access = reader(&state, &current, ws).await?;
    let applied = readable(&state, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let retrying = if can_publish(&access) {
        scheduling::retrying(&mut tx).await?
    } else {
        Vec::new()
    };
    let attention = scheduling::needing_attention(&mut tx, current.user_id).await?;
    let summaries: HashMap<Uuid, Summary> = entries::list(&mut tx, &applied.manifest)
        .await?
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    tx.commit().await.map_err(anyhow::Error::from)?;
    let attach = |list: Vec<ScheduleView>| -> Vec<Item> {
        list.into_iter()
            .filter_map(|s| {
                summaries
                    .get(&s.schedule.entry_id)
                    .cloned()
                    .map(|entry| Item { schedule: s, entry })
            })
            .collect()
    };
    Ok(Json(Lists {
        retrying: attach(views(&state, ws, retrying).await?),
        attention: attach(views(&state, ws, attention).await?),
    }))
}

/// 予約の時刻に公開するジョブの中身。
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    workspace_id: Uuid,
    schedule_id: Uuid,
}

/// 予約の時刻に、予約版を公開する。公開できなければやり直し（`Outcome::Retry`）、24時間たったら失敗にする。
pub async fn run(state: &AppState, payload: &[u8], attempts: i32) -> anyhow::Result<Outcome> {
    let Ok(job) = serde_json::from_slice::<Job>(payload) else {
        return Ok(Outcome::Fail("invalid_payload"));
    };
    let ws = job.workspace_id;
    let Some(db) = workspace_db::lookup(&state.pool, ws).await? else {
        return Ok(Outcome::Done);
    };
    // テンプレートの切り替えの後の予約版は、組み込みJSで計算し直す。その枠は、トランザクションを始める前に取る
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let recompute = scheduling::needs_recompute(&mut tx, job.schedule_id).await?;
    tx.commit().await?;
    let _hook_slot = if recompute {
        match state.hook_slot(ws).await {
            Ok(permit) => Some(permit),
            Err(e) if e.status == axum::http::StatusCode::SERVICE_UNAVAILABLE => {
                return Ok(Outcome::Retry("server_busy"));
            }
            Err(_) => return Ok(Outcome::Retry("internal_error")),
        }
    } else {
        None
    };
    // 署名の鍵がなければ作る（公開のトランザクションの中では作らない）
    crate::signing::ensure(&state.pool, &state.keys, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    // 使っている鍵を読んで共有のロックを掛ける（公開の途中で入れ替えさせない）
    let signer = crate::signing::locked(&mut tx, &db, &state.keys, ws).await?;
    // 鍵のロックを待つ間にテンプレートが切り替わっていることがあるので、スキーマはロックの後に読む（`schema::switch`）。
    // まだテンプレートを適用していないワークスペースには、予約もない
    let Some(applied) = applied_schema(&state.pool, ws).await? else {
        return Ok(Outcome::Done);
    };
    let Some((entry_id, by, prepared, elapsed)) =
        scheduling::take_due(&mut tx, job.schedule_id).await?
    else {
        // 取り消し・予約し直し・公開済み
        return Ok(Outcome::Done);
    };
    // やり直しているうちに公開の終了の日時を過ぎたら、公開せずに失敗にする
    if unpublish_schedule::is_ended(&mut tx, entry_id).await? {
        drop(tx);
        admin_unpublish_schedule::finish(state, &db, entry_id).await?;
        return Ok(Outcome::Done);
    }
    if prepared.recompute && !recompute {
        // 枠を確かめた後に切り替わった。枠を取ってからやり直す
        return Ok(Outcome::Retry("template_switched"));
    }
    let scripts = publishing::Scripts {
        engine: &state.scripts,
        host: crate::script::Host::new(state.pool.clone(), db.clone()),
    };
    let failure: &'static str = match publishing::publish_prepared(
        &mut tx,
        &applied.manifest,
        &scripts,
        entry_id,
        &prepared,
        by,
        publishing::VersionLimits::from_config(&state.config.limits),
        &signer,
    )
    .await?
    {
        Ok(published) => {
            scheduling::mark_published(&mut tx, job.schedule_id).await?;
            let entry = webhooks::entry_ref(&mut tx, entry_id).await?;
            tx.commit().await?;
            let events = publish_events(&published);
            notify_webhooks(state, ws, &events, entry).await;
            schedule_hooks(state, ws, entry_id, events[0], Some(published.version_id)).await;
            return Ok(Outcome::Done);
        }
        Err(Refused::UrlTaken) => "url_taken",
        Err(Refused::NotFound) => "entry_not_found",
        Err(Refused::TooManyVersions) => "too_many_versions",
        Err(Refused::Reference(p)) => p.code(),
        Err(_) => "cannot_publish",
    };
    if elapsed >= scheduling::GIVE_UP_AFTER_SECONDS {
        give_up(state, &db, tx, entry_id, job.schedule_id, failure).await?;
        return Ok(Outcome::Done);
    }
    // 次にやり直す時刻は、ジョブのやり直しの間隔と同じ
    scheduling::mark_retry(
        &mut tx,
        job.schedule_id,
        failure,
        jobs::backoff_seconds(attempts),
    )
    .await?;
    tx.commit().await?;
    Ok(Outcome::Retry(failure))
}

/// 予約を失敗にして確定し、Webhook で知らせる。
async fn give_up(
    state: &AppState,
    db: &workspace_db::WorkspaceDb,
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    entry_id: Uuid,
    schedule_id: Uuid,
    failure: &str,
) -> anyhow::Result<()> {
    let failed = fail_publish_schedule(&mut tx, db, entry_id, schedule_id, failure).await?;
    admin_unpublish_schedule::cancel_if_idle(&mut tx, db, entry_id, None).await?;
    let entry = webhooks::entry_ref(&mut tx, entry_id).await?;
    tx.commit().await?;
    if failed && let Some(entry) = entry {
        let event = ScheduleEvent::Cancelled { reason: "failed" };
        webhooks::emit_schedule(&state.pool, &state.keys, db.workspace_id, &entry, event).await?;
    }
    Ok(())
}

/// もうやり直さないジョブの予約がまだ開いていれば、失敗にする。
pub async fn given_up(state: &AppState, payload: &[u8], reason: &str) -> anyhow::Result<()> {
    let Ok(job) = serde_json::from_slice::<Job>(payload) else {
        return Ok(());
    };
    let Some(db) = workspace_db::lookup(&state.pool, job.workspace_id).await? else {
        return Ok(());
    };
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let Some(entry_id) = scheduling::pending_entry(&mut tx, job.schedule_id).await? else {
        return Ok(());
    };
    // 予約に触れる前に記事をロックする（ロックの順をそろえる）。削除した記事の予約は、削除のときに取り消されている
    if !unpublish_schedule::lock(&mut tx, entry_id).await? {
        return Ok(());
    }
    give_up(state, &db, tx, entry_id, job.schedule_id, reason).await
}

/// 予約を失敗にし、監査ログに残す（呼び出し側のトランザクションの中で）。もう閉じていれば false。
pub(super) async fn fail_publish_schedule(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    db: &workspace_db::WorkspaceDb,
    entry_id: Uuid,
    schedule_id: Uuid,
    error: &str,
) -> anyhow::Result<bool> {
    if scheduling::mark_failed(tx, schedule_id, error)
        .await?
        .is_none()
    {
        return Ok(false);
    }
    workspace_db::audit(
        tx,
        db,
        Some(db.workspace_id),
        None,
        action::SCHEDULE_FAILED,
        &[entry_id, schedule_id],
    )
    .await?;
    Ok(true)
}

/// その場の公開・訂正としての公開・非公開・削除で、開いている予約を取り消す（呼び出し側のトランザクションの中で）。
pub(super) async fn cancel_in(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    reason: Reason,
    current: &Current,
) -> anyhow::Result<Option<Schedule>> {
    scheduling::cancel(tx, id, reason, current.user_id).await
}
