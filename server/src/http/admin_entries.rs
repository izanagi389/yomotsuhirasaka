//! 管理API: 記事と下書き。
//!
//! | メソッド | パス | 内容 |
//! |---|---|---|
//! | GET | /api/admin/workspaces/{ws}/entries | 記事の一覧 |
//! | POST | /api/admin/workspaces/{ws}/entries | 記事を作る（下書き） |
//! | GET | /api/admin/workspaces/{ws}/entries/{id} | 記事の下書き |
//! | PUT | /api/admin/workspaces/{ws}/entries/{id}/draft | 下書きを保存する（リビジョン番号の照合つき） |
//!
//! - 読むのは所属者全員（閲覧者も下書きを見られる。Q192）とサーバー管理者。
//! - 作成と保存は管理者・編集者・執筆者とサーバー管理者（執筆者は他の人の記事も編集できる。Q192）。
//!   サーバー管理者が所属せずに書いたときは、そのワークスペースの監査ログに残す（Q122）。
//! - 移行待ちのワークスペースでは、作成と保存を受け付けない（INV-SCH-04）。
//! - 作成と保存の中身は `entry_write`（MCP と共通）。下書きの保存は、送られたリビジョン番号が最新でなければ 409 にする
//!   （INV-EDIT-01、Q185）。保存前のフックが失敗したときは、応答の `hookFailure` で知らせる。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::AppState;
use super::entry_write::{self, Author, Changes, NewEntry, Via, Written};
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access::{self, Access, Role};
use crate::auth::session::Current;
use crate::content::entries::{self, Draft, Summary};
use crate::content::{Applied, applied_schema};
use crate::script::Failure;
use crate::workspace_db;

pub(super) fn parse(id: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(id).map_err(|_| ApiError::not_found())
}

/// 記事を作成・保存できる立場か（Q192）。
pub(super) fn can_edit(access: &Access) -> bool {
    access.server_admin || matches!(access.role, Some(Role::Admin | Role::Editor | Role::Author))
}

pub(super) fn not_deployed() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "schema_not_deployed",
        "No template has been deployed to this workspace yet.",
    )
}

// 呼び出し側はその場で一覧を作って渡すので、所有権ごと受け取る
#[allow(clippy::needless_pass_by_value)]
pub(super) fn invalid(problems: Vec<String>) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_entry",
        format!("The entry is not valid: {}", problems.join("; ")),
    )
}

/// 読むためのスキーマ。
pub(super) async fn readable(state: &AppState, ws: Uuid) -> Result<Applied, ApiError> {
    applied_schema(&state.pool, ws)
        .await?
        .ok_or_else(not_deployed)
}

/// 書くためのスキーマ（読むためのものと同じ。移行待ちの状態はない）。
pub(super) async fn writable(state: &AppState, ws: Uuid) -> Result<Applied, ApiError> {
    readable(state, ws).await
}

pub(super) async fn reader(
    state: &AppState,
    current: &Current,
    ws: Uuid,
) -> Result<Access, ApiError> {
    Ok(access::member(&state.pool, current, ws).await??)
}

pub(super) async fn editor(
    state: &AppState,
    current: &Current,
    ws: Uuid,
) -> Result<Access, ApiError> {
    let access = reader(state, current, ws).await?;
    if !can_edit(&access) {
        return Err(access::Denied::Forbidden.into());
    }
    Ok(access)
}

pub(super) async fn db(state: &AppState, ws: Uuid) -> Result<workspace_db::WorkspaceDb, ApiError> {
    workspace_db::lookup(&state.pool, ws)
        .await?
        .ok_or_else(ApiError::not_found)
}

pub async fn list(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<Vec<Summary>>, ApiError> {
    let ws = parse(&ws)?;
    reader(&state, &current, ws).await?;
    let applied = readable(&state, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let out = entries::list(&mut tx, &applied.manifest).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(out))
}

pub async fn get(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<Json<Draft>, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    reader(&state, &current, ws).await?;
    let applied = readable(&state, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let draft = entries::draft(&mut tx, &applied.manifest, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(draft))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateEntry {
    content_type: String,
    /// 省略時はテンプレートの既定のロケール。
    locale: Option<String>,
    #[serde(default)]
    fields: Map<String, Value>,
}

/// 保存した下書き（保存前のフックが失敗したときは、その種類を添える）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedDraft {
    #[serde(flatten)]
    draft: Draft,
    #[serde(skip_serializing_if = "Option::is_none")]
    hook_failure: Option<&'static str>,
}

impl From<Written> for SavedDraft {
    fn from((draft, hook_failure): Written) -> Self {
        Self {
            draft,
            hook_failure: hook_failure.map(Failure::code),
        }
    }
}

/// 記事の数の上限に達している。
pub(super) fn entry_limit_reached() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "entry_limit_reached",
        "This workspace has reached its entry limit.",
    )
}

pub async fn create(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
    JsonBody(req): JsonBody<CreateEntry>,
) -> Result<(StatusCode, Json<SavedDraft>), ApiError> {
    let ws = parse(&ws)?;
    let access = editor(&state, &current, ws).await?;
    let applied = writable(&state, ws).await?;
    let db = db(&state, ws).await?;
    let author = author(&access, &db, &current);
    let new = NewEntry {
        content_type: req.content_type,
        locale: req.locale,
        fields: req.fields,
    };
    let written = entry_write::create(&state, &author, &applied.manifest, new).await?;
    Ok((StatusCode::CREATED, Json(SavedDraft::from(written))))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveDraft {
    /// 保存の前に読んだリビジョン番号。
    revision: i64,
    /// 変えるフィールドだけ（null で空にする）。
    #[serde(default)]
    fields: Map<String, Value>,
    /// 編集のロック（記事の画面を開いたときに取ったもの）。APIから直接保存するときは付けない。
    #[serde(default)]
    lock_id: Option<Uuid>,
}

pub(super) fn revision_conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "revision_conflict",
        "The draft was changed by someone else. Reload it and apply your changes again.",
    )
}

pub async fn save_draft(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
    JsonBody(req): JsonBody<SaveDraft>,
) -> Result<Json<SavedDraft>, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    let access = editor(&state, &current, ws).await?;
    let applied = writable(&state, ws).await?;
    let db = db(&state, ws).await?;
    let author = author(&access, &db, &current);
    let changes = Changes {
        id,
        revision: req.revision,
        fields: req.fields,
        lock_id: req.lock_id,
    };
    let written = entry_write::save(&state, &author, &applied.manifest, changes).await?;
    Ok(Json(SavedDraft::from(written)))
}

/// 管理APIから書く人（所属していないサーバー管理者なら、監査ログに残す。Q122）。
fn author<'a>(access: &Access, db: &'a workspace_db::WorkspaceDb, current: &Current) -> Author<'a> {
    Author {
        workspace_id: access.workspace_id,
        db,
        user_id: current.user_id,
        via: Via::Admin {
            server_admin: access.server_admin,
        },
    }
}
