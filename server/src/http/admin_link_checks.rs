//! 管理API: リンクと引用元の見張り（06-corrections-and-freshness.md「リンクと引用元の見張り」、INV-LNK-01〜04）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/workspaces/{ws}/link-checks | 間隔、確かめている途中か、次の予定、このサーバーで動くか | 所属者・サーバー管理者 |
//! | PUT | /api/admin/workspaces/{ws}/link-checks/settings | 間隔を変える（`{intervalDays}`。1〜30、null で止める） | ワークスペースの管理者・サーバー管理者（再認証） |
//! | POST | /api/admin/workspaces/{ws}/link-checks/run | 予定を待たずに確かめる（1時間あたりの回数に上限） | 管理者・編集者・サーバー管理者 |
//! | GET | /api/admin/workspaces/{ws}/entries/{id}/link-checks | 記事の公開中の版にあるリンクの結果 | 所属者・サーバー管理者 |
//! | POST | /api/admin/workspaces/{ws}/entries/{id}/link-checks/confirm | 知らせを「確認した」にする（`{url, status, since}`。見ていた結果の値） | 執筆者以上・サーバー管理者 |
//! | PUT | /api/admin/workspaces/{ws}/entries/{id}/link-checks/exclusion | リンクを見張りの対象から外す・戻す（`{url, excluded}`） | 管理者・編集者・サーバー管理者 |
//!
//! - 相手の応答の本文と転送先のURLは保存していないので、返さない（INV-LNK-04）。
//! - 監査ログには、間隔の変更、今すぐ確かめる操作、対象から外す・戻す操作を残す。URL は本文の一部なので書かない（原則7）。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use super::AppState;
use super::admin_entries::{can_edit, db, editor, parse, readable, reader};
use super::admin_publishing::publisher;
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access;
use crate::audit::{self, action};
use crate::link_check::results::{self, Confirmed, LinkResult};
use crate::link_check::schedule::{self, Overview, Settings};
use crate::rate_limit::Subject;
use crate::workspace_db;

#[derive(Serialize)]
pub struct WorkspaceState {
    /// このサーバーで見張りが動くか（出口のプロキシがホスト名で中継する設定では動かない）。
    available: bool,
    #[serde(flatten)]
    overview: Overview,
}

fn available(state: &AppState) -> bool {
    state
        .egress
        .as_ref()
        .is_some_and(|e| e.for_link_checks().is_some())
}

pub async fn overview(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<WorkspaceState>, ApiError> {
    let ws = parse(&ws)?;
    reader(&state, &current, ws).await?;
    let mut conn = state.pool.acquire().await.map_err(anyhow::Error::from)?;
    Ok(Json(WorkspaceState {
        available: available(&state),
        overview: schedule::overview(&mut conn, ws).await?,
    }))
}

pub async fn put_settings(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
    JsonBody(settings): JsonBody<Settings>,
) -> Result<Json<Settings>, ApiError> {
    let ws = parse(&ws)?;
    access::workspace_admin_by_role(&state.pool, &current, ws).await??;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    if let Some(problem) = settings.problem() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_link_check_settings",
            format!("The link check settings are not valid: {problem}"),
        ));
    }
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    schedule::change(&mut tx, ws, &settings).await?;
    audit::record_full(
        &mut *tx,
        Some(ws),
        Some(current.user_id),
        action::LINK_CHECK_SETTINGS_CHANGED,
        &[],
        false,
        Some(&serde_json::json!({ "intervalDays": settings.interval_days })),
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(settings))
}

pub async fn run(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<StatusCode, ApiError> {
    let ws = parse(&ws)?;
    publisher(&state, &current, ws).await?;
    readable(&state, ws).await?;
    if !available(&state) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "link_checks_unavailable",
            "Link checks do not run with the egress settings of this server.",
        ));
    }
    state
        .count_request(
            Subject::LinkCheckNow(ws),
            state.config.link_check.check_now_per_hour,
        )
        .await?
        .map_err(|retry| {
            ApiError::too_many(
                "link_check_rate_limited",
                "Links of this workspace were checked on request recently. Try again later.",
                retry,
            )
        })?;
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    schedule::request(&mut tx, ws).await?;
    audit::record(
        &mut *tx,
        Some(ws),
        Some(current.user_id),
        action::LINK_CHECK_REQUESTED,
        &[],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Serialize)]
pub struct EntryLinks {
    links: Vec<LinkResult>,
}

pub async fn entry(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<Json<EntryLinks>, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    let access = reader(&state, &current, ws).await?;
    let applied = readable(&state, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM entries WHERE id = $1 AND deleted_at IS NULL)",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(anyhow::Error::from)?;
    if !exists {
        return Err(ApiError::not_found());
    }
    let mut links = results::of_entry(&mut tx, &applied.manifest, id).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    // 知らせは、記事を編集できる人だけに出す
    if !can_edit(&access) {
        for link in &mut links {
            link.needs_attention = false;
        }
    }
    Ok(Json(EntryLinks { links }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Confirm {
    url: String,
    status: String,
    since: String,
}

pub async fn confirm(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
    JsonBody(body): JsonBody<Confirm>,
) -> Result<StatusCode, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    editor(&state, &current, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    match results::confirm(&mut tx, id, &body.url, &body.status, &body.since).await? {
        Confirmed::Done => {}
        Confirmed::NoEntry => return Err(ApiError::not_found()),
        Confirmed::Outdated => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "link_check_outdated",
                "The state of this link has changed. Reload and try again.",
            ));
        }
    }
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Exclusion {
    url: String,
    excluded: bool,
}

pub async fn exclusion(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
    JsonBody(body): JsonBody<Exclusion>,
) -> Result<StatusCode, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    publisher(&state, &current, ws).await?;
    let applied = readable(&state, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let changed = results::set_excluded(&mut tx, &applied.manifest, id, &body.url, body.excluded)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if changed {
        let action = if body.excluded {
            action::LINK_CHECK_EXCLUDED
        } else {
            action::LINK_CHECK_INCLUDED
        };
        workspace_db::audit(&mut tx, &db, Some(ws), Some(current.user_id), action, &[id]).await?;
    }
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}
