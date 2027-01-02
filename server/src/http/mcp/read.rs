//! MCP の読む道具（検索・一覧・1件の取得）。
//!
//! - 返すのは、AI向けの素材になる公開中の記事だけ（`delivery::ai::is_material`。INV-MCP-01）。
//!   判定は、配信API・サイト内検索と同じ層を通し、呼ぶたびに今の状態と照合する（原則3）。
//! - 中身は、記事のMarkdown版で返す。検索の結果には、抜粋・パンくず・アンカーを載せない
//!   （抜粋は検索の対象のフィールドから作るので、Markdown版に挙げていないフィールドの内容が混ざり得る）。

use std::sync::Arc;

use rmcp::model::{
    CallToolResult, ContentBlock, JsonObject, Tool as ToolDefinition, ToolAnnotations,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Reader, ToolError, refused};
use crate::content::applied_schema;
use crate::delivery::needs::Needs;
use crate::delivery::{MAX_OFFSET, ai, data};
use crate::http::admin_media;
use crate::schema::manifest::Manifest;
use crate::search::access::Audience;
use crate::search::query::{self, MAX_FIRST, Mode, Unavailable};
use crate::search::site;
use crate::workspace_db;

/// 一覧の件数の既定と上限。
const LIST_DEFAULT: i64 = 50;
const LIST_MAX: i64 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Search,
    List,
    Get,
}

impl Tool {
    const ALL: [Self; 3] = [Self::Search, Self::List, Self::Get];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Search => "search_entries",
            Self::List => "list_entries",
            Self::Get => "get_entry",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    fn definition(self) -> ToolDefinition {
        let locale = json!({
            "type": "string",
            "description": "Content locale, such as \"ja\". Defaults to the workspace's default locale.",
        });
        let (description, properties, required) = match self {
            Self::Search => (
                "Search published entries by meaning and keywords. Returns one result per entry, best match first. Read an entry with get_entry.",
                json!({
                    "query": { "type": "string", "description": "What to look for." },
                    "locale": locale,
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_FIRST, "default": query::DEFAULT_FIRST },
                }),
                json!(["query"]),
            ),
            Self::List => (
                "List published entries in a locale, most recently updated first. When more entries follow, the result has nextOffset.",
                json!({
                    "locale": locale,
                    "limit": { "type": "integer", "minimum": 1, "maximum": LIST_MAX, "default": LIST_DEFAULT },
                    "offset": { "type": "integer", "minimum": 0, "maximum": MAX_OFFSET, "default": 0 },
                }),
                json!([]),
            ),
            Self::Get => (
                "Get one published entry as Markdown, with its metadata and corrections.",
                json!({
                    "id": { "type": "string", "format": "uuid", "description": "Entry ID from search_entries or list_entries." },
                }),
                json!(["id"]),
            ),
        };
        let mut schema = JsonObject::new();
        schema.insert("type".into(), Value::from("object"));
        schema.insert("properties".into(), properties);
        schema.insert("required".into(), required);
        schema.insert("additionalProperties".into(), Value::from(false));
        ToolDefinition::new(self.name(), description, Arc::new(schema))
            .with_annotations(ToolAnnotations::new().read_only(true))
    }
}

pub(super) fn tools() -> Vec<ToolDefinition> {
    Tool::ALL.into_iter().map(Tool::definition).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArguments {
    query: String,
    locale: Option<String>,
    limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArguments {
    locale: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetArguments {
    id: Uuid,
}

pub(super) async fn call(
    reader: &Reader,
    tool: Tool,
    arguments: JsonObject,
) -> Result<CallToolResult, ToolError> {
    let applied = applied_schema(&reader.state.pool, reader.workspace_id)
        .await?
        .ok_or_else(|| refused("No template has been deployed to this workspace yet."))?;
    let manifest = &applied.manifest;
    match tool {
        Tool::Search => search(reader, manifest, parse(arguments)?).await,
        Tool::List => list(reader, manifest, parse(arguments)?).await,
        Tool::Get => get(reader, manifest, &parse(arguments)?).await,
    }
}

/// 引数を読む。読めない理由（`serde_json` の文）は、相手が自分で直せるように返す（ログには残さない）。
pub(super) fn parse<T: DeserializeOwned>(arguments: JsonObject) -> Result<T, ToolError> {
    serde_json::from_value(Value::Object(arguments))
        .map_err(|e| refused(format!("The arguments are not valid: {e}")))
}

/// 引数のロケール（なければ既定）。ワークスペースにないロケールは、空の結果にせず、使えるものを知らせる。
fn locale_or_default(manifest: &Manifest, given: Option<String>) -> Result<String, ToolError> {
    let locale = given.unwrap_or_else(|| manifest.default_locale.clone());
    refuse_unknown_locale(manifest, &locale)?;
    Ok(locale)
}

/// ワークスペースにないロケールは、空の結果にせず、使えるものを知らせる。
pub(super) fn refuse_unknown_locale(manifest: &Manifest, locale: &str) -> Result<(), ToolError> {
    if manifest.locales.iter().any(|l| l == locale) {
        return Ok(());
    }
    Err(refused(format!(
        "Unknown locale. This workspace has: {}.",
        manifest.locales.join(", ")
    )))
}

fn listed(item: &ai::CatalogItem) -> Value {
    json!({
        "id": item.entry_id,
        "contentType": item.content_type,
        "locale": item.locale,
        "title": item.title,
        "url": item.url,
        "updatedAt": item.updated_at,
    })
}

async fn search(
    reader: &Reader,
    manifest: &Manifest,
    arguments: SearchArguments,
) -> Result<CallToolResult, ToolError> {
    if arguments.query.trim().is_empty() {
        return Err(refused("`query` must not be empty."));
    }
    // PostgreSQL の文字列に入れられない
    if arguments.query.contains('\0') {
        return Err(refused("`query` must not contain NUL characters."));
    }
    let locale = locale_or_default(manifest, arguments.locale)?;
    let (mut tx, found) = site::search(
        &reader.state,
        &reader.db,
        &query::Request {
            workspace_id: reader.workspace_id,
            manifest,
            text: &arguments.query,
            locale: &locale,
            first: arguments
                .limit
                .unwrap_or(query::DEFAULT_FIRST)
                .clamp(1, MAX_FIRST),
            mode: Mode::Hybrid,
            audience: Audience::AiMaterials,
        },
    )
    .await?;
    let found = found.map_err(|e| match e.downcast_ref::<Unavailable>() {
        // 埋め込みを作れなかった（LLMの接続先の障害など）。理由の種類だけを返す
        Some(unavailable) => refused(unavailable.to_string()),
        None => ToolError::Internal(e),
    })?;
    let ids: Vec<Uuid> = found.hits.iter().map(|h| h.entry_id).collect();
    let entries = data::by_ids(&mut tx, &ids, &Needs::titles(manifest)).await?;
    tx.rollback().await?;
    let entries: Vec<Value> = entries
        .iter()
        .filter_map(|e| ai::catalog_item(manifest, e))
        .map(|item| listed(&item))
        .collect();
    Ok(CallToolResult::structured(json!({
        "entries": entries,
        "vectorSearch": found.vector.name(),
        "keywordSearch": found.keyword.name(),
    })))
}

async fn list(
    reader: &Reader,
    manifest: &Manifest,
    arguments: ListArguments,
) -> Result<CallToolResult, ToolError> {
    let locale = locale_or_default(manifest, arguments.locale)?;
    let limit = arguments.limit.unwrap_or(LIST_DEFAULT).clamp(1, LIST_MAX);
    let offset = arguments.offset.unwrap_or(0).clamp(0, MAX_OFFSET);
    let mut tx = workspace_db::begin(&reader.state.pool, &reader.db).await?;
    // 続きがあるかを知るため、1件多く読む
    let items = ai::catalog(&mut tx, manifest, &locale, limit + 1, offset).await?;
    tx.rollback().await?;
    let shown = usize::try_from(limit)?;
    let mut content = json!({
        "entries": items.iter().take(shown).map(listed).collect::<Vec<_>>(),
    });
    if items.len() > shown && offset + limit <= MAX_OFFSET {
        content["nextOffset"] = Value::from(offset + limit);
    }
    Ok(CallToolResult::structured(content))
}

async fn get(
    reader: &Reader,
    manifest: &Manifest,
    arguments: &GetArguments,
) -> Result<CallToolResult, ToolError> {
    // 非公開・削除済み・素材にならない記事は、ないものと同じに扱う（あることも知らせない）
    let missing = || refused("No published entry has this ID.");
    let mut tx = workspace_db::begin(&reader.state.pool, &reader.db).await?;
    let entry = data::by_ids(&mut tx, &[arguments.id], &Needs::ALL)
        .await?
        .pop()
        .ok_or_else(missing)?;
    let item = ai::catalog_item(manifest, &entry).ok_or_else(missing)?;
    let media_base = admin_media::media_base(&reader.state);
    let markdown = ai::markdown(&mut tx, manifest, &media_base, reader.workspace_id, &entry)
        .await?
        .ok_or_else(missing)?;
    tx.rollback().await?;
    let mut content = listed(&item);
    content["markdown"] = Value::from(markdown.clone());
    // 構造化された中身を読まない相手のために、本文にはMarkdownをそのまま入れる
    let mut result = CallToolResult::structured(content);
    result.content = vec![ContentBlock::text(markdown)];
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_are_read_only_and_found_by_name() {
        for definition in tools() {
            let tool = Tool::from_name(&definition.name).expect("listed tools can be called");
            assert_eq!(tool.name(), definition.name);
            let annotations = definition.annotations.expect("annotated");
            assert_eq!(annotations.read_only_hint, Some(true));
            assert_eq!(definition.input_schema["additionalProperties"], false);
        }
        assert_eq!(Tool::from_name("create_draft"), None);
    }

    #[test]
    fn arguments_are_strict() {
        let object = |v: Value| v.as_object().cloned().unwrap_or_default();
        assert!(parse::<ListArguments>(object(json!({}))).is_ok());
        assert!(parse::<ListArguments>(object(json!({ "draft": true }))).is_err());
        assert!(parse::<GetArguments>(object(json!({ "id": "x" }))).is_err());
        assert!(parse::<SearchArguments>(object(json!({}))).is_err());
    }
}
