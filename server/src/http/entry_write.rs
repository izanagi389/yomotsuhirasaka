//! 記事の作成と下書きの保存。管理画面（`admin_entries`）と MCP（`mcp::draft`）で同じ処理を通す。
//!
//! - 送られた値を検査し、保存前のフック（beforeSave）の直しを重ねてから、もう一度検査して保存する。
//!   フックが失敗したら直さずに保存し、その種類を返す（`content/hooks.rs`）。保存の後、保存後のフック（afterSave）を積む。
//! - 下書きの保存は、送られたリビジョン番号が最新でなければ断り、何も書かない（INV-EDIT-01、Q185）。
//!   ほかの画面が編集中なら保存しない（INV-LOCK-01。保存ではロックを取らない）。
//! - 最後に MCP で書いたかを記事に残す（編集画面の「AIの道具が書いた下書き」。人が保存すると消える）。
//! - 監査ログ: 所属していないサーバー管理者が書いたとき（Q122）と、MCP で書いたとき（INV-MCP-04）に残す。
//!   記録は記事のIDと操作の種類だけで、内容は残さない（原則7）。

use axum::http::StatusCode;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::AppState;
use super::admin_entries::{entry_limit_reached, invalid, revision_conflict, writable};
use super::error::ApiError;
use crate::audit;
use crate::content::entries::{self, Draft, Saved};
use crate::content::fields::{self, Column};
use crate::content::hooks;
use crate::content::targets::Targets;
use crate::schema::manifest::{ContentType, FieldType, Manifest};
use crate::script::{Failure, Host};
use crate::workspace_db::{self, WorkspaceDb};

/// どこから書いたか（監査ログの記録を決める）。
#[derive(Debug, Clone, Copy)]
pub(super) enum Via {
    /// 管理画面と管理API。`server_admin` は、所属していないサーバー管理者として書いたか。
    Admin { server_admin: bool },
    /// MCP の下書きの道具。
    Mcp,
}

impl Via {
    fn is_mcp(self) -> bool {
        matches!(self, Self::Mcp)
    }

    fn created(self) -> Option<&'static str> {
        match self {
            Self::Admin { server_admin: true } => Some(audit::action::ENTRY_CREATED),
            Self::Admin {
                server_admin: false,
            } => None,
            Self::Mcp => Some(audit::action::ENTRY_MCP_CREATED),
        }
    }

    fn saved(self) -> Option<&'static str> {
        match self {
            Self::Admin { server_admin: true } => Some(audit::action::ENTRY_DRAFT_SAVED),
            Self::Admin {
                server_admin: false,
            } => None,
            Self::Mcp => Some(audit::action::ENTRY_MCP_DRAFT_SAVED),
        }
    }
}

/// 書く人と書く先。権限（作成・保存ができるロールか）は、呼ぶ側で確かめておく。
pub(super) struct Author<'a> {
    pub(super) workspace_id: Uuid,
    pub(super) db: &'a WorkspaceDb,
    pub(super) user_id: Uuid,
    pub(super) via: Via,
}

/// 新しい記事。
pub(super) struct NewEntry {
    pub(super) content_type: String,
    /// 省略時はテンプレートの既定のロケール。
    pub(super) locale: Option<String>,
    pub(super) fields: Map<String, Value>,
}

/// 下書きの変更。
pub(super) struct Changes {
    pub(super) id: Uuid,
    /// 保存の前に読んだリビジョン番号。
    pub(super) revision: i64,
    /// 変えるフィールドだけ（null で空にする）。
    pub(super) fields: Map<String, Value>,
    /// 編集のロック（記事の画面を開いたときに取ったもの）。MCP と、APIから直接保存するときは付けない。
    pub(super) lock_id: Option<Uuid>,
}

/// 保存した下書きと、保存前のフックが失敗したときのその種類。
pub(super) type Written = (Draft, Option<Failure>);

/// 送られたロケールか、既定のロケール。テンプレートにないロケールは断る。
pub(super) fn locale_of(manifest: &Manifest, locale: Option<String>) -> Result<String, ApiError> {
    let locale = locale.unwrap_or_else(|| manifest.default_locale.clone());
    if !manifest.locales.contains(&locale) {
        return Err(invalid(vec![
            "locale: not a locale of this workspace".to_owned(),
        ]));
    }
    Ok(locale)
}

pub(super) fn content_type_of<'m>(
    manifest: &'m Manifest,
    name: &str,
) -> Result<&'m ContentType, ApiError> {
    manifest
        .content_type(name)
        .ok_or_else(|| invalid(vec!["contentType: unknown content type".to_owned()]))
}

pub(super) async fn create(
    state: &AppState,
    author: &Author<'_>,
    manifest: &Manifest,
    new: NewEntry,
) -> Result<Written, ApiError> {
    let ct = content_type_of(manifest, &new.content_type)?;
    let locale = locale_of(manifest, new.locale)?;
    // 送られた値そのものが正しくなければ、フックを動かさずに断る
    fields::convert_all(manifest, ct, &new.fields).map_err(invalid)?;
    let id = Uuid::new_v4();
    let entry = serde_json::json!({ "id": id, "contentType": ct.name, "locale": locale });
    let (changes, hook_failure) = hooks::before_save(
        &state.scripts,
        Host::new(state.pool.clone(), author.db.clone()),
        manifest,
        ct,
        entry.as_object().cloned().unwrap_or_default(),
        &Map::new(),
        new.fields,
    )
    .await;
    let columns = fields::convert_all(manifest, ct, &changes).map_err(invalid)?;
    let mut tx = workspace_db::begin(&state.pool, author.db).await?;
    check_against_data(
        &mut tx,
        ct,
        id,
        &locale,
        &columns,
        &Targets::of(&ct.fields, &changes),
    )
    .await??;
    if !entries::room_for(&mut tx, state.config.limits.max_entries_per_workspace, 1).await? {
        return Err(entry_limit_reached());
    }
    entries::create(
        &mut tx,
        ct,
        id,
        &locale,
        Uuid::new_v4(),
        author.user_id,
        &columns,
    )
    .await?;
    entries::mark_written_by_mcp(&mut tx, id, author.via.is_mcp()).await?;
    let draft = entries::draft(&mut tx, manifest, id)
        .await?
        .ok_or_else(ApiError::internal)?;
    record(&mut tx, author, author.via.created(), id).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    schedule_after_save(state, ct, author.workspace_id, id, &locale).await;
    Ok((draft, hook_failure))
}

pub(super) async fn save(
    state: &AppState,
    author: &Author<'_>,
    manifest: &Manifest,
    changes: Changes,
) -> Result<Written, ApiError> {
    let id = changes.id;
    let mut tx = workspace_db::begin(&state.pool, author.db).await?;
    let before = entries::draft(&mut tx, manifest, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let ct = manifest
        .content_type(&before.content_type)
        .ok_or_else(ApiError::not_found)?;
    fields::convert_all(manifest, ct, &changes.fields).map_err(invalid)?;
    let (merged, hook_failure) = if ct.hooks.before_save.is_some() {
        // フックを待つ間は、DBの接続を持ち続けない（接続のプールは全体で共有する）。その間に下書きが変わっていれば、
        // 下の `entries::save` がリビジョン番号で断る
        tx.commit().await.map_err(anyhow::Error::from)?;
        let entry =
            serde_json::json!({ "id": id, "contentType": ct.name, "locale": before.locale });
        let out = hooks::before_save(
            &state.scripts,
            Host::new(state.pool.clone(), author.db.clone()),
            manifest,
            ct,
            entry.as_object().cloned().unwrap_or_default(),
            &before.fields,
            changes.fields,
        )
        .await;
        // 待つ間にテンプレートが変わっていたら、古い形で書かずに、画面を読み直してもらう
        if writable(state, author.workspace_id).await?.manifest != *manifest {
            return Err(revision_conflict());
        }
        tx = workspace_db::begin(&state.pool, author.db).await?;
        out
    } else {
        (changes.fields, None)
    };
    let columns = fields::convert_all(manifest, ct, &merged).map_err(invalid)?;
    check_against_data(
        &mut tx,
        ct,
        id,
        &before.locale,
        &columns,
        &Targets::of(&ct.fields, &merged),
    )
    .await??;
    if crate::content::locks::blocking_save(&mut tx, id, changes.lock_id)
        .await?
        .is_some()
    {
        return Err(super::admin_locks::entry_locked());
    }
    // フックに渡した下書きが、送った人の見ていたものと違えば断る（送られた番号のほうが新しく、フックを待つ間に
    // 下書きがそこまで進んだときは、下の `entries::save` では気づけない）
    if before.revision != changes.revision {
        return Err(revision_conflict());
    }
    match entries::save(&mut tx, ct, id, changes.revision, &columns).await? {
        Saved::Ok(_) => {}
        Saved::Conflict => return Err(revision_conflict()),
    }
    entries::mark_written_by_mcp(&mut tx, id, author.via.is_mcp()).await?;
    let draft = entries::draft(&mut tx, manifest, id)
        .await?
        .ok_or_else(ApiError::internal)?;
    record(&mut tx, author, author.via.saved(), id).await?;
    tx.commit().await.map_err(anyhow::Error::from)?;
    schedule_after_save(state, ct, author.workspace_id, id, &before.locale).await;
    Ok((draft, hook_failure))
}

async fn record(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    author: &Author<'_>,
    action: Option<&'static str>,
    id: Uuid,
) -> Result<(), ApiError> {
    if let Some(action) = action {
        workspace_db::audit(
            tx,
            author.db,
            Some(author.workspace_id),
            Some(author.user_id),
            action,
            &[id],
        )
        .await?;
    }
    Ok(())
}

/// 参照・スラッグ・画像のフィールドの検査（ワークスペースのデータと照らし合わせるもの）。
/// 参照と画像は、グループの中も同じ規則で確かめる（`content/targets.rs`）。
async fn check_against_data(
    conn: &mut sqlx::PgConnection,
    ct: &ContentType,
    entry_id: Uuid,
    locale: &str,
    columns: &[(String, Column)],
    targets: &Targets,
) -> Result<Result<(), ApiError>, ApiError> {
    for (name, value) in columns {
        if let (Some(FieldType::Slug), Column::Text(Some(slug))) =
            (ct.field(name).map(|f| f.kind), value)
            && entries::slug_taken(conn, ct, locale, slug, entry_id).await?
        {
            return Ok(Err(ApiError::new(
                StatusCode::CONFLICT,
                "slug_taken",
                format!("Another entry in this locale already uses this value of `{name}`."),
            )));
        }
    }
    let unknown = targets.unknown(conn).await?;
    if !unknown.is_empty() {
        return Ok(Err(invalid(unknown)));
    }
    Ok(Ok(()))
}

/// 保存後のフックを積む。積めなくても保存は確定しているので、記録して続ける。
async fn schedule_after_save(state: &AppState, ct: &ContentType, ws: Uuid, id: Uuid, locale: &str) {
    if let Err(e) = hooks::schedule_after_save(&state.pool, &state.keys, ct, ws, id, locale).await {
        tracing::error!(workspace_id = %ws, entry_id = %id, "cannot queue the afterSave hook: {e:#}");
    }
}
