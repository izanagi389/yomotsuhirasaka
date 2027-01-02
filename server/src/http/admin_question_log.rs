//! 管理API: 質問ログと「書くべき記事の候補」（09-qa-chatbot.md「質問ログ」、Q14, Q20, Q76、M4）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/workspaces/{ws}/question-log/settings | 有効か・保存期間・似た質問をまとめる近さの基準 | ワークスペースの管理者・サーバー管理者 |
//! | PUT | /api/admin/workspaces/{ws}/question-log/settings | 書いた項目だけを変える。無効にしたら、残っている質問文をすぐに消す | 同上（再認証） |
//! | GET | /api/admin/workspaces/{ws}/question-log | 候補（同じ質問をまとめたもの）を意味の近さでまとめたもの、埋め込みの作り直しの見積もり、直近の日ごとの件数 | 重い権限 viewQuestionLog を持つ人（再認証） |
//! | DELETE | /api/admin/workspaces/{ws}/question-log/candidates/{id} | 候補（同じ質問の記録すべて）を消す | 同上（再認証） |
//! | POST | /api/admin/workspaces/{ws}/question-log/candidates/delete | 候補を `ids`（1000件まで）でまとめて消す。まとまりは見るたびに計算するので、画面で見ていた質問だけが消えるように、まとまりではなく質問を指定する | 同上（再認証） |
//! | POST | /api/admin/workspaces/{ws}/question-log/reembedding | 今のモデルの埋め込みがない質問の埋め込みを、裏で作る（`answer::reembed`）。見積もりは、質問ログの応答の `reembedding`。作るものがなければ 409 | 同上（再認証） |
//!
//! - 質問ログの閲覧は重い操作なので、再認証を求め、見るたびに監査ログに残す（11-permissions-and-audit.md、13-security.md）。
//! - 監査ログには、質問文を書かない（原則7）。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use super::AppState;
use super::admin_entries::{db, parse};
use super::admin_publishing::holder;
use super::error::ApiError;
use super::extract::{AuthSession, JsonBody};
use crate::access::{self, Permission};
use crate::answer::group_slots::{Busy, SLOTS};
use crate::answer::groups::MAX_QUESTIONS;
use crate::answer::log::{self, Settings, SettingsChange, View};
use crate::answer::reembed;
use crate::audit::{self, action};
use crate::auth::session;
use crate::search::switch;
use crate::workspace_db;

pub async fn get_settings(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<Settings>, ApiError> {
    let ws = parse(&ws)?;
    access::workspace_admin_by_role(&state.pool, &current, ws).await??;
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let out = log::settings(&mut tx).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(out))
}

pub async fn put_settings(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
    JsonBody(change): JsonBody<SettingsChange>,
) -> Result<Json<Settings>, ApiError> {
    let ws = parse(&ws)?;
    access::workspace_admin_by_role(&state.pool, &current, ws).await??;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    let db = db(&state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let out = match log::change_settings(&mut tx, &change).await? {
        Ok(out) => out,
        Err(problem) => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_question_log_settings",
                format!("The question log settings are not valid: {problem}"),
            ));
        }
    };
    if change.enabled.is_some()
        || change.retention_days.is_some()
        || change.group_similarity.is_some()
    {
        workspace_db::audit_full(
            &mut tx,
            &db,
            Some(ws),
            Some(current.user_id),
            action::QUESTION_LOG_SETTINGS_CHANGED,
            &[],
            false,
            Some(&serde_json::json!({
                "enabled": out.enabled,
                "retentionDays": out.retention_days,
                "groupSimilarity": out.group_similarity,
            })),
        )
        .await?;
    }
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(Json(out))
}

pub async fn view(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<Json<View>, ApiError> {
    let ws = parse(&ws)?;
    holder(&state, &current, ws, Permission::ViewQuestionLog).await?;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    let db = db(&state, ws).await?;
    // DBから読む前に枠を取り、計算が終わるまで持つ（待っている間は埋め込みをメモリに持たない。計算のスレッドは
    // 切断では止まらないので、要求と一緒に枠を手放すと、いくつでも重なる）
    let slot = SLOTS.acquire(&db).await.map_err(|Busy| grouping_busy())?;
    // 枠を待つ間に、権限が外れていることがある（原則3）
    holder(&state, &current, ws, Permission::ViewQuestionLog).await?;
    // LLM の設定が読めない（鍵の不備など）ときは、意味ではまとめずに見せる（質問ログの閲覧に LLM は要らない）
    let embedding = crate::workspace_llm::embedding(&state.pool, &state.keys, &state.config, ws)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(workspace = %ws, "questions are not grouped, the LLM settings are unreadable: {e:#}");
            None
        });
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let model = switch::serving(embedding.as_ref().map(|s| &s.llm), &mut tx).await?;
    let stored = log::read(&mut tx, model.as_ref()).await?;
    workspace_db::audit(
        &mut tx,
        &db,
        Some(ws),
        Some(current.user_id),
        action::QUESTION_LOG_VIEWED,
        &[],
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    let reembedding = reembed::status(&state.pool, ws, model.as_ref(), &stored).await?;
    let out = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        stored.into_view(reembedding)
    })
    .await
    .map_err(anyhow::Error::from)?;
    Ok(Json(out))
}

/// 質問をまとめる計算の枠が、待つ時間の上限までに空かなかった。
fn grouping_busy() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "question_grouping_busy",
        "Too many questions are being grouped. Try again later.",
    )
}

#[derive(Serialize)]
pub struct Started {
    /// 新しくジョブを積んだか（同じワークスペースの作り直しが待っている・実行中なら false）。
    queued: bool,
}

pub async fn start_reembedding(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
) -> Result<(StatusCode, Json<Started>), ApiError> {
    let ws = parse(&ws)?;
    holder(&state, &current, ws, Permission::ViewQuestionLog).await?;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    let db = db(&state, ws).await?;
    let (model, stored) = reembed::load(&state, &db, ws).await?;
    let estimate = reembed::status(&state.pool, ws, model.as_ref(), &stored)
        .await?
        .filter(|r| r.questions > 0)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "nothing_to_reembed",
                "There are no questions that need new embeddings.",
            )
        })?;
    // 積むのと監査ログの記録は、一緒に確定する（どちらも共通のスキーマ）
    let mut tx = state.pool.begin().await.map_err(anyhow::Error::from)?;
    let queued = reembed::enqueue(&mut *tx, &state.keys, ws).await?;
    if queued {
        audit::record_full(
            &mut *tx,
            Some(ws),
            Some(current.user_id),
            action::QUESTION_LOG_REEMBEDDING_STARTED,
            &[],
            false,
            Some(&serde_json::json!({
                "questions": estimate.questions,
                "estimatedTokens": estimate.estimated_tokens,
            })),
        )
        .await?;
    }
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok((StatusCode::ACCEPTED, Json(Started { queued })))
}

pub async fn delete_candidate(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path((ws, id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    delete(&state, &current, &ws, &[id]).await
}

/// まとめて消す候補の `id`。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    ids: Vec<String>,
}

pub async fn delete_candidates(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(ws): Path<String>,
    JsonBody(selection): JsonBody<Selection>,
) -> Result<StatusCode, ApiError> {
    delete(&state, &current, &ws, &selection.ids).await
}

async fn delete(
    state: &AppState,
    current: &session::Current,
    ws: &str,
    ids: &[String],
) -> Result<StatusCode, ApiError> {
    let ws = parse(ws)?;
    holder(state, current, ws, Permission::ViewQuestionLog).await?;
    if !current.reauth_fresh {
        return Err(ApiError::reauth_required());
    }
    if ids.len() > MAX_QUESTIONS {
        return Err(ApiError::bad_request(format!(
            "ids: at most {MAX_QUESTIONS} questions can be deleted at once"
        )));
    }
    // 候補のIDは、正規化した質問文のハッシュ（16進の64文字）
    if ids
        .iter()
        .any(|id| id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(ApiError::not_found());
    }
    let db = db(state, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, &db).await?;
    let deleted = log::delete_candidates(&mut tx, ids).await?;
    if deleted == 0 {
        return Err(ApiError::not_found());
    }
    workspace_db::audit_full(
        &mut tx,
        &db,
        Some(ws),
        Some(current.user_id),
        action::QUESTION_LOG_CANDIDATE_DELETED,
        &[],
        false,
        Some(&serde_json::json!({ "questions": deleted })),
    )
    .await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    Ok(StatusCode::NO_CONTENT)
}
