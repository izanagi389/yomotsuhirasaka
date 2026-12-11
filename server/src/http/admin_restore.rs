//! 管理API: 削除した記事の一覧と復元（03-content-and-editing.md「記事の削除と復元」、2026-12-11、INV-DEL-01〜03）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/workspaces/{ws}/deleted-entries | 復元できる期間のうちの、削除した記事（新しく削除した順）と、期間の日数 | 管理者・編集者・サーバー管理者 |
//! | POST | /api/admin/workspaces/{ws}/entries/{id}/restore | 削除した記事を下書きとして戻す | 同上 |
//! | GET | /api/admin/workspaces/{ws}/deleted-entries/settings | 復元できる日数 | ワークスペースの管理者・サーバー管理者 |
//! | PUT | /api/admin/workspaces/{ws}/deleted-entries/settings | 復元できる日数を変える（`{retentionDays}`。1〜365） | 同上（再認証） |
//!
//! - 復元できるのは、記事を削除できる人（管理者と編集者。11-permissions-and-audit.md）。
//! - 復元は公開し直さない。同じスラッグを別の記事が使っていれば `slug_taken` で断り、何も変えない。
//! - 復元と一覧は、いまのスキーマで下書きを読むので、スキーマが使える状態のときだけ受け付ける（移行待ちの間は断る）。
//! - 復元と期間の変更は、誰が行っても監査ログに残す。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Serialize;

use super::AppState;
use super::admin_entries::{db, parse, readable};
use super::admin_publishing::publisher;
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access;
use crate::audit::action;
use crate::content::restore::{self, Deleted, Refused, Settings};
use crate::workspace_db;

fn refused(r: Refused) -> ApiError {
    match r {
        Refused::NotFound => ApiError::not_found(),
        Refused::Expired => ApiError::new(
            StatusCode::CONFLICT,
            "restore_period_over",
            "This entry was deleted too long ago to be restored.",
        ),
        Refused::ContentTypeMissing => ApiError::new(
            StatusCode::CONFLICT,
            "content_type_missing",
            "The content type of this entry is not in the current schema.",
        ),
        Refused::SlugTaken => ApiError::new(
            StatusCode::CONFLICT,
            "slug_taken",
            "Another entry in this locale already uses the URL of this entry.",
        ),
        Refused::TranslationExists => ApiError::new(
            StatusCode::CONFLICT,
            "translation_exists",
            "This entry already has a translation in that locale.",
        ),
    }
}

/// 削除した記事の一覧。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedList {
    /// 削除から復元できる日数。
    pub retention_days: i32,
    pub entries: Vec<Deleted>,
}

pub async fn list(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<DeletedList>, ApiError> {
    let ws = parse(&ws)?;
    publisher(&state, &current, ws).await?;
    let applied = readable(&state, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let retention_days = restore::settings(&mut tx).await?.retention_days;
    let entries = restore::list(&mut tx, &applied.manifest).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(DeletedList {
        retention_days,
        entries,
    }))
}

pub async fn restore(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let (ws, id) = (parse(&ws)?, parse(&id)?);
    publisher(&state, &current, ws).await?;
    let applied = readable(&state, ws).await?;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    restore::restore(&mut tx, &applied.manifest, id)
        .await?
        .map_err(refused)?;
    workspace_db::audit(
        &mut tx,
        &db,
        Some(ws),
        Some(current.user_id),
        action::ENTRY_RESTORED,
        &[id],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_settings(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<Settings>, ApiError> {
    let ws = parse(&ws)?;
    access::workspace_admin_by_role(&state.pool, &current, ws).await??;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let out = restore::settings(&mut tx).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(out))
}

pub async fn put_settings(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
    JsonBody(change): JsonBody<Settings>,
) -> Result<Json<Settings>, ApiError> {
    let ws = parse(&ws)?;
    access::workspace_admin_by_role(&state.pool, &current, ws).await??;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let out = restore::change_settings(&mut tx, &change)
        .await?
        .map_err(|problem| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_restore_settings",
                format!("The restore settings are not valid: {problem}"),
            )
        })?;
    workspace_db::audit_full(
        &mut tx,
        &db,
        Some(ws),
        Some(current.user_id),
        action::RESTORE_SETTINGS_CHANGED,
        &[],
        false,
        Some(&serde_json::json!({ "retentionDays": out.retention_days })),
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(out))
}
