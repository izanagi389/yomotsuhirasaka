//! MCP の下書きの作成と保存（07-ai-delivery.md「MCP」、INV-MCP-02・04・07・08）。
//!
//! - 中身は管理画面と同じ `entry_write` の処理。監査ログには MCP の操作として残す（INV-MCP-04）。
//! - 保存では編集のロックを渡さない。誰かが編集中なら、トークンの本人の編集中でも保存しない。引き継ぎの道具もない（INV-MCP-07）。
//! - リッチテキストのフィールドは、文字列なら Markdown として本文に直し、オブジェクトなら Tiptap の JSON のまま受け取る。
//!   Markdown で書き換えると失われる内容が今の本文にあるときは、保存を断る（INV-MCP-08）。

use rmcp::model::CallToolResult;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::draft::Writer;
use super::{ToolError, refused};
use crate::content::entries::{self, Draft};
use crate::http::entry_write::{self, Author, Changes, NewEntry, Via, Written};
use crate::http::error::ApiError;
use crate::schema::manifest::{ContentType, FieldType, Manifest};
use crate::script::FromMarkdown;
use crate::workspace_db;

const NOT_AN_EDITOR: &str = "Your role in this workspace cannot write drafts.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CreateArguments {
    content_type: String,
    locale: Option<String>,
    fields: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UpdateArguments {
    id: Uuid,
    revision: i64,
    fields: Map<String, Value>,
}

pub(super) async fn create(
    writer: &Writer,
    manifest: &Manifest,
    arguments: CreateArguments,
) -> Result<CallToolResult, ToolError> {
    let author = author(writer)?;
    let ct = entry_write::content_type_of(manifest, &arguments.content_type).map_err(tool_error)?;
    let mut fields = arguments.fields;
    from_markdown(writer, manifest, ct, &mut fields, None).await?;
    let new = NewEntry {
        content_type: arguments.content_type,
        locale: arguments.locale,
        fields,
    };
    let written = entry_write::create(&writer.state, &author, manifest, new)
        .await
        .map_err(tool_error)?;
    Ok(saved(written))
}

pub(super) async fn update(
    writer: &Writer,
    manifest: &Manifest,
    arguments: UpdateArguments,
) -> Result<CallToolResult, ToolError> {
    let author = author(writer)?;
    // Markdown で書き換えてよいかは、読んだときの本文で決める。保存のときに、リビジョン番号をもう一度照合する
    let mut tx = workspace_db::begin(&writer.state.pool, &writer.db).await?;
    let before = entries::draft(&mut tx, manifest, arguments.id).await?;
    tx.rollback().await?;
    let before = before.ok_or_else(|| refused("No entry has this ID."))?;
    if before.revision != arguments.revision {
        return Err(tool_error(crate::http::admin_entries::revision_conflict()));
    }
    let ct = manifest
        .content_type(&before.content_type)
        .ok_or_else(|| refused("No entry has this ID."))?;
    let mut fields = arguments.fields;
    from_markdown(writer, manifest, ct, &mut fields, Some(&before)).await?;
    let changes = Changes {
        id: arguments.id,
        revision: arguments.revision,
        fields,
        lock_id: None,
    };
    let written = entry_write::save(&writer.state, &author, manifest, changes)
        .await
        .map_err(tool_error)?;
    Ok(saved(written))
}

fn author(writer: &Writer) -> Result<Author<'_>, ToolError> {
    if !writer.member.can_edit {
        return Err(refused(NOT_AN_EDITOR));
    }
    Ok(Author {
        workspace_id: writer.workspace_id,
        db: &writer.db,
        user_id: writer.member.user_id,
        via: Via::Mcp,
    })
}

/// 保存した結果。保存は確定しているので、ここでは失敗し得る処理（本文の変換など）をしない
/// （失敗に見えると、相手がやり直して記事を重ねて作ってしまう）。中身は `get_draft` で読む。
fn saved((draft, hook_failure): Written) -> CallToolResult {
    let mut content = json!({
        "id": draft.id,
        "revision": draft.revision,
        "updatedAt": draft.updated_at,
    });
    if let Some(failure) = hook_failure {
        content["hookFailure"] = Value::from(failure.code());
    }
    CallToolResult::structured(content)
}

/// リッチテキストのフィールドに送られた Markdown を、本文（Tiptap の JSON）に置き換える。
async fn from_markdown(
    writer: &Writer,
    manifest: &Manifest,
    ct: &ContentType,
    fields: &mut Map<String, Value>,
    before: Option<&Draft>,
) -> Result<(), ToolError> {
    for field in ct.fields.iter().filter(|f| f.kind == FieldType::Richtext) {
        let Some(Value::String(markdown)) = fields.get(&field.name) else {
            continue;
        };
        let current = before
            .and_then(|d| d.fields.get(&field.name))
            .filter(|v| v.is_object());
        let converted = writer
            .state
            .scripts
            .body_from_markdown(writer.db.tenant, markdown, &manifest.body, current)
            .await
            .map_err(|failure| {
                refused(format!(
                    "`{}`: the Markdown could not be read: {}.",
                    field.name,
                    failure.describe()
                ))
            })?;
        let doc = match converted {
            FromMarkdown::Doc(doc) => doc,
            FromMarkdown::Problems(problems) => {
                return Err(refused(format!(
                    "`{}`: the Markdown uses what rich text does not allow: {}",
                    field.name,
                    problems.join("; ")
                )));
            }
            FromMarkdown::Lossy(_) => {
                return Err(refused(format!(
                    "`{}`: the current rich text has content that Markdown cannot express, \
                     so saving Markdown would lose it. Send this field as Tiptap JSON \
                     (see `richText` in get_draft) instead.",
                    field.name
                )));
            }
        };
        fields.insert(field.name.clone(), doc);
    }
    Ok(())
}

/// 管理APIと同じ検査で断ったことを、道具の結果にする。サーバーの中の失敗は、そのまま中の失敗として扱う。
fn tool_error(e: ApiError) -> ToolError {
    if e.status.is_server_error() {
        ToolError::Internal(anyhow::anyhow!("{}: {}", e.code, e.message))
    } else {
        refused(e.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mcp::read::parse;

    #[test]
    fn arguments_are_strict() {
        let object = |v: Value| v.as_object().cloned().unwrap_or_default();
        let id = Uuid::nil();
        assert!(
            parse::<CreateArguments>(object(json!({ "contentType": "post", "fields": {} })))
                .is_ok()
        );
        for extra in ["publish", "status", "publishAt", "lockId"] {
            let create = json!({ "contentType": "post", "fields": {}, extra: true });
            assert!(parse::<CreateArguments>(object(create)).is_err(), "{extra}");
            let update = json!({ "id": id, "revision": 1, "fields": {}, extra: true });
            assert!(parse::<UpdateArguments>(object(update)).is_err(), "{extra}");
        }
        for missing in ["id", "revision", "fields"] {
            let mut update = json!({ "id": id, "revision": 1, "fields": {} });
            update.as_object_mut().map(|o| o.remove(missing));
            assert!(
                parse::<UpdateArguments>(object(update)).is_err(),
                "{missing}"
            );
        }
    }
}
