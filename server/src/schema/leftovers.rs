//! 1.0.0-rc.9 までのデプロイで消したフィールドとコンテンツタイプの、版に残った値を、更新した後の起動のときに一度だけ消す
//! （02-schema-and-delivery-api.md「消した値を残さない」、2026-12-26）。
//!
//! - 今のテンプレートにない名前の値を、消す前のテンプレートにあったものとみなして、デプロイと同じ処理（[`erasure::apply`]）で消す。
//! - 前に型を変えたフィールドの、今の型で読めない値は消さない（どのデプロイで残ったものかがわからないため）。
//! - 済んだワークスペースには印（`yomi.workspaces.leftover_values`）を付け、二度と行わない。

use std::collections::BTreeSet;

use anyhow::Result;
use sqlx::{Connection as _, PgConnection};
use uuid::Uuid;

use super::manifest::{ContentType, Field, FieldType, GROUP_ITEM_ID_KEY, Manifest};
use super::migrate::table_name;
use super::{deploy, erasure, forget};
use crate::audit;
use crate::http::AppState;
use crate::workspace_db::WorkspaceDb;

/// ほかの処理の持つロックを待ちきれなかったときに、1つのワークスペースで試す回数の合計。
const ATTEMPTS: u32 = 5;

/// まだ確かめていないすべてのワークスペースから、残った値を消す。
/// 1つのワークスペースの失敗で、ほかのワークスペースと起動を止めない（次の起動でやり直す）。
pub async fn erase_all(state: &AppState) {
    let waiting: Result<Vec<Uuid>, _> = sqlx::query_scalar(
        "SELECT id FROM yomi.workspaces WHERE leftover_values AND schema_state = 'ok' ORDER BY created_at, id",
    )
    .fetch_all(&state.pool)
    .await;
    let waiting = match waiting {
        Ok(waiting) => waiting,
        Err(e) => {
            tracing::error!("cannot look for values left by earlier deployments: {e:#}");
            return;
        }
    };
    for workspace_id in waiting {
        match erase_with_retries(state, workspace_id).await {
            Ok(true) => tracing::info!(
                workspace = %workspace_id,
                "erased values of removed fields that earlier deployments had left in published versions"
            ),
            Ok(false) => {}
            Err(e) => {
                tracing::error!(workspace = %workspace_id, "erasing values left by earlier deployments: {e:#}");
            }
        }
    }
}

/// デプロイのロックを取って [`erase_workspace`] を行う。ほかの処理の持つロックを待ちきれなければ、はじめからやり直す
/// （1つのトランザクションなので、取り消されたものは何も残さない）。
async fn erase_with_retries(state: &AppState, workspace_id: Uuid) -> Result<bool> {
    let mut attempt = 1;
    loop {
        let for_work = state.clone();
        let erased = deploy::with_deploy_lock(&state.migration, move |conn| {
            Box::pin(async move { erase_workspace(conn, &for_work, workspace_id).await })
        })
        .await;
        match erased {
            Err(e) if attempt < ATTEMPTS && crate::db::is_lock_timeout(&e) => attempt += 1,
            done => return done,
        }
    }
}

/// 1つのワークスペースから残った値を消し、印を外す。消したものがあれば true。デプロイのロックの中で呼ぶ。
async fn erase_workspace(
    conn: &mut PgConnection,
    state: &AppState,
    workspace_id: Uuid,
) -> Result<bool> {
    // ロックを待っている間に、ほかのプロセスが済ませたか、デプロイで状態が変わったかもしれない
    let target: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT organization_id, template FROM yomi.workspaces
         WHERE id = $1 AND leftover_values AND schema_state = 'ok'",
    )
    .bind(workspace_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((organization_id, template)) = target else {
        return Ok(false);
    };
    let Some(deployed) = deploy::load(&mut *conn, organization_id, &template).await? else {
        return Ok(false);
    };
    let manifest = deployed.manifest;
    let db = WorkspaceDb::names_for(workspace_id);
    // テンプレートはデプロイのロックの間は変わらず、新しい版は今のテンプレートの値だけを持つので、先に調べてよい
    let names = names_in_use(conn, &db).await?;
    let former = former_types(&manifest, &names);
    let removed: Vec<&str> = names
        .types
        .iter()
        .map(String::as_str)
        .filter(|name| manifest.content_type(name).is_none())
        .collect();
    let found = !former.is_empty() || !removed.is_empty();
    if found {
        crate::signing::ensure(&state.pool, &state.keys, workspace_id).await?;
    }
    let mut tx = conn.begin().await?;
    if found {
        forget::lock_entries(&mut tx, workspace_id).await?;
        let kept: Vec<&ContentType> = former.iter().collect();
        erasure::apply(&mut tx, &db, &kept, &removed, &manifest).await?;
        delete_drafts(&mut tx, &db, &manifest, &removed).await?;
        // デプロイで消したときと同じ記録（行った人はいない）
        audit::record(
            &mut *tx,
            Some(workspace_id),
            None,
            audit::action::SCHEMA_MIGRATED,
            &[],
        )
        .await?;
    }
    sqlx::query("UPDATE yomi.workspaces SET leftover_values = false WHERE id = $1")
        .bind(workspace_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(found)
}

/// なくなったコンテンツタイプ `removed` の記事の下書きを、今のすべてのコンテンツタイプの表から消す。
/// 前のテンプレートの切り替えは、削除した記事の種類の名前を付け替えずに、下書きを新しい名前の表に残していた。
async fn delete_drafts(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    manifest: &Manifest,
    removed: &[&str],
) -> Result<()> {
    let schema = &db.schema;
    for ct in &manifest.content_types {
        let table = table_name(&ct.name)?;
        sqlx::query(crate::sql!(
            "DELETE FROM {schema}.{table}
             WHERE entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = ANY($1))"
        ))
        .bind(removed)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// 版と予約版が値を持つ名前。
#[derive(Default)]
struct Names {
    /// 中身の残っている記事のコンテンツタイプ。
    types: BTreeSet<String>,
    /// コンテンツタイプとフィールド。
    fields: BTreeSet<(String, String)>,
    /// コンテンツタイプと、グループのフィールドと、その中のフィールド。
    inner: BTreeSet<(String, String, String)>,
}

async fn names_in_use(conn: &mut PgConnection, db: &WorkspaceDb) -> Result<Names> {
    let schema = &db.schema;
    // 版と予約版のフィールドの値（空の値を除く）
    let values = crate::sql!(
        "WITH held AS (
             SELECT entry_id, fields FROM {schema}.versions
             UNION ALL SELECT entry_id, prepared -> 'fields' FROM {schema}.schedules WHERE state = 'pending'
         ), vals AS (
             SELECT e.content_type, f.key, f.value FROM held h JOIN {schema}.entries e ON e.id = h.entry_id
             CROSS JOIN LATERAL jsonb_each(CASE jsonb_typeof(h.fields) WHEN 'object' THEN h.fields ELSE '{{}}'::jsonb END) f
             WHERE f.value <> 'null'::jsonb
         )
         SELECT DISTINCT content_type, key, NULL::text FROM vals
         UNION SELECT DISTINCT v.content_type, v.key, i.key FROM vals v
             CROSS JOIN LATERAL jsonb_array_elements(CASE jsonb_typeof(v.value) WHEN 'array' THEN v.value ELSE '[]'::jsonb END) a(item)
             CROSS JOIN LATERAL jsonb_object_keys(CASE jsonb_typeof(a.item) WHEN 'object' THEN a.item ELSE '{{}}'::jsonb END) i(key)"
    );
    let rows: Vec<(String, String, Option<String>)> =
        sqlx::query_as(values).fetch_all(&mut *conn).await?;
    let types: Vec<String> = sqlx::query_scalar(crate::sql!(
        "SELECT DISTINCT content_type FROM {schema}.entries WHERE purged_at IS NULL"
    ))
    .fetch_all(conn)
    .await?;
    let mut names = Names {
        types: types.into_iter().collect(),
        ..Names::default()
    };
    for (content_type, field, inner) in rows {
        match inner {
            None => names.fields.insert((content_type, field)),
            Some(inner) => names.inner.insert((content_type, field, inner)),
        };
    }
    Ok(names)
}

/// 今のテンプレートに、残っている値の名前を足した、消す前のコンテンツタイプ。残った値のあるものだけ。
fn former_types(manifest: &Manifest, names: &Names) -> Vec<ContentType> {
    // 消すかどうかは名前だけで決まるので、型は問わない
    let removed = |name: &str| Field {
        name: name.to_owned(),
        kind: FieldType::Text,
        ..Field::default()
    };
    let mut former = Vec::new();
    for ct in &manifest.content_types {
        let mut old = ct.clone();
        for (content_type, group, inner) in &names.inner {
            if *content_type == ct.name
                && inner != GROUP_ITEM_ID_KEY
                && let Some(field) = old.fields.iter_mut().find(|f| f.name == *group)
                && field.kind == FieldType::Group
                && field.inner(inner).is_none()
            {
                field.fields.push(removed(inner));
            }
        }
        for (content_type, field) in &names.fields {
            if *content_type == ct.name && ct.field(field).is_none() {
                old.fields.push(removed(field));
            }
        }
        if old != *ct {
            former.push(old);
        }
    }
    former
}
