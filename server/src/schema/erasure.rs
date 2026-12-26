//! デプロイで消した値を、公開した版と予約版からも消す（2026-12-26、02-schema-and-delivery-api.md「移行」）。
//!
//! - 消したフィールド（グループの中を含む）の値は、過去の版を含むすべての版と、予約公開を待っている版から取り除く。
//! - 型を変えたフィールドの値は、新しい型で読めれば残し、読めなければ取り除く。必須のフィールドで読めない値を持つ
//!   公開中の版か予約版があれば、移行を止める（[`unreadable_published`]・[`unreadable_scheduled`]）。
//! - 値の変わった版の署名と、消した値から作ったデータ（検索・回答キャッシュなど）も使えなくする（[`super::forget`]）。
//! - 消したコンテンツタイプの記事は、テンプレートの切り替えと同じく、中身ごと消す（[`super::forget::purge_type`]）。
//!
//! 下書きの値は、列を消すこと（[`super::migrate`]）と [`super::narrowing::strip_group_drafts`] で消える。

use anyhow::Result;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::diff::shape_changed;
use super::forget;
use super::manifest::{ContentType, Field, FieldType, GROUP_ITEM_ID_KEY, Manifest};
use crate::content::fields;
use crate::db::Ident;
use crate::workspace_db::WorkspaceDb;

/// 1回に読んで書き換える版の数。
const BATCH: i64 = 200;

/// `old` から `new` への移行で、版の値が消えうるか（消えるなら、公開と記事の操作を待たせてから移行する）。
pub fn erases(old: &Manifest, new: &Manifest) -> bool {
    old.content_types.iter().any(|oct| {
        new.content_type(&oct.name)
            .is_none_or(|nct| !lossy_fields(oct, nct).is_empty())
    })
}

/// 値が消えうるフィールド（古い定義, 新しい定義。フィールドごと消えるなら None）。
pub fn lossy_fields<'a>(
    old: &'a ContentType,
    new: &'a ContentType,
) -> Vec<(&'a Field, Option<&'a Field>)> {
    old.fields
        .iter()
        .map(|of| (of, new.field(&of.name)))
        .filter(|(of, nf)| nf.is_none_or(|nf| shape_changed(of, nf) || group_loses(of, nf)))
        .collect()
}

/// グループの中で、フィールドが外れるか、型が変わるか。
fn group_loses(old: &Field, new: &Field) -> bool {
    old.fields
        .iter()
        .any(|of| new.inner(&of.name).is_none_or(|nf| shape_changed(of, nf)))
}

/// 型を変えたフィールドの値を、新しい型で読んだもの（日時は、保存する形にそろえる）。読めなければ None。
fn readable(old: &Field, new: &Field, value: &Value) -> Option<Value> {
    // 参照先のコンテンツタイプが変わると、前の参照はどの記事にも解決しない
    if old.reference_to != new.reference_to {
        return value.is_null().then(|| value.clone());
    }
    match (new.kind, value) {
        (FieldType::Slug, Value::String(s)) => fields::valid_slug(s).then(|| value.clone()),
        _ => fields::value_of(new, value).ok(),
    }
}

/// 版のフィールドの値のうち、新しい定義で残すもの。残さないなら None。
pub fn remaining(old: &Field, new: &Field, value: &Value) -> Option<Value> {
    if shape_changed(old, new) {
        return readable(old, new, value);
    }
    let (FieldType::Group, Value::Array(items)) = (new.kind, value) else {
        return Some(value.clone());
    };
    let keep = |key: &str, value: &Value| {
        if key == GROUP_ITEM_ID_KEY {
            return Some(value.clone());
        }
        match (old.inner(key)?, new.inner(key)?) {
            (o, n) if shape_changed(o, n) => readable(o, n, value),
            _ => Some(value.clone()),
        }
    };
    let items = items.iter().map(|item| match item {
        Value::Object(item) => Value::Object(
            item.iter()
                .filter_map(|(key, value)| Some((key.clone(), keep(key, value)?)))
                .collect(),
        ),
        other => other.clone(),
    });
    Some(Value::Array(items.collect()))
}

/// 公開中の版に、新しい型で読めない値があるか。
pub async fn unreadable_published(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    content_type: &str,
    old: &Field,
    new: &Field,
) -> Result<bool> {
    let schema = &db.schema;
    let values: Vec<String> = sqlx::query_scalar(crate::sql!(
        "SELECT (v.fields -> $2)::text FROM {schema}.entries e
         JOIN {schema}.versions v ON v.id = e.published_version_id
         WHERE e.deleted_at IS NULL AND e.content_type = $1 AND v.fields -> $2 IS NOT NULL"
    ))
    .bind(content_type)
    .bind(&old.name)
    .fetch_all(conn)
    .await?;
    any_unreadable(old, new, &values)
}

/// 予約版に、新しい型で読めない値があるか。
pub async fn unreadable_scheduled(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    content_type: &str,
    old: &Field,
    new: &Field,
) -> Result<bool> {
    let schema = &db.schema;
    let values: Vec<String> = sqlx::query_scalar(crate::sql!(
        "SELECT (s.prepared -> 'fields' -> $2)::text FROM {schema}.schedules s
         JOIN {schema}.entries e ON e.id = s.entry_id
         WHERE s.state = 'pending' AND e.deleted_at IS NULL AND e.content_type = $1
           AND s.prepared -> 'fields' -> $2 IS NOT NULL"
    ))
    .bind(content_type)
    .bind(&old.name)
    .fetch_all(conn)
    .await?;
    any_unreadable(old, new, &values)
}

fn any_unreadable(old: &Field, new: &Field, values: &[String]) -> Result<bool> {
    for raw in values {
        if remaining(old, new, &serde_json::from_str(raw)?).is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 古いコンテンツタイプ `kept`（`new` にもあるもの）の残さない値と、なくなるコンテンツタイプ `removed` の記事の中身を、
/// 版と予約版と、そこから作ったデータから消す。記事をロックしておくこと（[`super::forget::lock_entries`]）。
pub(super) async fn apply(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    kept: &[&ContentType],
    removed: &[&str],
    new: &Manifest,
) -> Result<()> {
    let lossy: Vec<(&ContentType, &ContentType)> = kept
        .iter()
        .filter_map(|oct| Some((*oct, new.content_type(&oct.name)?)))
        .filter(|(oct, nct)| !lossy_fields(oct, nct).is_empty())
        .collect();
    let names: Vec<&str> = lossy
        .iter()
        .map(|(oct, _)| oct.name.as_str())
        .chain(removed.iter().copied())
        .collect();
    forget::invalidate_derived(conn, db, &names).await?;
    for (oct, nct) in lossy {
        erase(conn, db, oct, nct).await?;
    }
    for name in removed {
        forget::purge_type(conn, db, name).await?;
    }
    forget::forget_lost_links(conn, db, new, &names).await
}

/// 版（過去の版を含む）と予約版から、残さない値を取り除き、値の変わった版の署名を消す。
async fn erase(
    conn: &mut PgConnection,
    db: &WorkspaceDb,
    old: &ContentType,
    new: &ContentType,
) -> Result<()> {
    let lossy = lossy_fields(old, new);
    if lossy.is_empty() {
        return Ok(());
    }
    let removed: Vec<&str> = lossy
        .iter()
        .filter(|(_, nf)| nf.is_none())
        .map(|(of, _)| of.name.as_str())
        .collect();
    if !removed.is_empty() {
        drop_fields(conn, &db.schema, &old.name, &removed).await?;
    }
    for (of, nf) in lossy {
        if let Some(nf) = nf {
            for holder in [Holder::Versions, Holder::Schedules] {
                rewrite(conn, &db.schema, &old.name, holder, of, nf).await?;
            }
        }
    }
    forget::clear_outdated_signatures(conn, db, &old.name).await
}

/// 版と予約版から、フィールドの値と、その本文の変換結果を取り除く。消す値が空の版には触れない（署名を残すため）。
async fn drop_fields(
    conn: &mut PgConnection,
    schema: &Ident,
    content_type: &str,
    names: &[&str],
) -> Result<()> {
    for statement in [
        crate::sql!(
            "UPDATE {schema}.versions v
             SET fields = v.fields - $1::text[],
                 rendered = CASE jsonb_typeof(v.rendered) WHEN 'object' THEN v.rendered - $1::text[] ELSE v.rendered END
             WHERE EXISTS (SELECT 1 FROM unnest($1::text[]) AS n(name) WHERE v.fields -> n.name <> 'null'::jsonb)
               AND v.entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = $2)"
        ),
        // 変換結果がなければ、キーを足さない
        crate::sql!(
            "UPDATE {schema}.schedules s
             SET prepared = s.prepared || jsonb_build_object('fields', (s.prepared -> 'fields') - $1::text[])
                 || CASE jsonb_typeof(s.prepared -> 'rendered')
                        WHEN 'object' THEN jsonb_build_object('rendered', (s.prepared -> 'rendered') - $1::text[])
                        ELSE '{{}}'::jsonb END
             WHERE s.state = 'pending' AND EXISTS (SELECT 1 FROM unnest($1::text[]) AS n(name)
                           WHERE s.prepared -> 'fields' -> n.name <> 'null'::jsonb)
               AND s.entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = $2)"
        ),
    ] {
        sqlx::query(statement)
            .bind(names)
            .bind(content_type)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// 値を持つところ。
#[derive(Clone, Copy)]
enum Holder {
    Versions,
    Schedules,
}

/// 1つのフィールドの値を、残すものだけにする（[`remaining`]）。変わらない版には触れない。
async fn rewrite(
    conn: &mut PgConnection,
    schema: &Ident,
    content_type: &str,
    holder: Holder,
    old: &Field,
    new: &Field,
) -> Result<()> {
    let mut after = Uuid::nil();
    loop {
        let select = match holder {
            Holder::Versions => crate::sql!(
                "SELECT v.id, (v.fields -> $1)::text FROM {schema}.versions v
                 WHERE v.id > $3 AND v.fields -> $1 IS NOT NULL
                   AND v.entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = $2)
                 ORDER BY v.id LIMIT $4"
            ),
            Holder::Schedules => crate::sql!(
                "SELECT s.id, (s.prepared -> 'fields' -> $1)::text FROM {schema}.schedules s
                 WHERE s.id > $3 AND s.state = 'pending' AND s.prepared -> 'fields' -> $1 IS NOT NULL
                   AND s.entry_id IN (SELECT id FROM {schema}.entries WHERE content_type = $2)
                 ORDER BY s.id LIMIT $4"
            ),
        };
        let rows: Vec<(Uuid, String)> = sqlx::query_as(select)
            .bind(&old.name)
            .bind(content_type)
            .bind(after)
            .bind(BATCH)
            .fetch_all(&mut *conn)
            .await?;
        let Some(last) = rows.last().map(|(id, _)| *id) else {
            return Ok(());
        };
        after = last;
        let mut gone: Vec<Uuid> = Vec::new();
        let (mut ids, mut values): (Vec<Uuid>, Vec<String>) = (Vec::new(), Vec::new());
        for (id, raw) in rows {
            let value: Value = serde_json::from_str(&raw)?;
            match remaining(old, new, &value) {
                None => gone.push(id),
                Some(kept) if kept != value => {
                    ids.push(id);
                    values.push(kept.to_string());
                }
                Some(_) => {}
            }
        }
        let (remove, replace) = match holder {
            Holder::Versions => (
                crate::sql!(
                    "UPDATE {schema}.versions v
                     SET fields = v.fields - $1,
                         rendered = CASE jsonb_typeof(v.rendered) WHEN 'object' THEN v.rendered - $1 ELSE v.rendered END
                     WHERE v.id = ANY($2)"
                ),
                crate::sql!(
                    "UPDATE {schema}.versions v SET fields = jsonb_set(v.fields, ARRAY[$1], u.value::jsonb)
                     FROM unnest($2::uuid[], $3::text[]) AS u(id, value) WHERE v.id = u.id"
                ),
            ),
            Holder::Schedules => (
                crate::sql!(
                    "UPDATE {schema}.schedules s
                     SET prepared = s.prepared #- ARRAY['fields', $1] #- ARRAY['rendered', $1]
                     WHERE s.id = ANY($2)"
                ),
                crate::sql!(
                    "UPDATE {schema}.schedules s
                     SET prepared = jsonb_set(s.prepared, ARRAY['fields', $1], u.value::jsonb)
                     FROM unnest($2::uuid[], $3::text[]) AS u(id, value) WHERE s.id = u.id"
                ),
            ),
        };
        if !gone.is_empty() {
            sqlx::query(remove)
                .bind(&old.name)
                .bind(&gone)
                .execute(&mut *conn)
                .await?;
        }
        if !ids.is_empty() {
            sqlx::query(replace)
                .bind(&old.name)
                .bind(&ids)
                .bind(&values)
                .execute(&mut *conn)
                .await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn field(v: Value) -> Field {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn values_are_kept_only_when_the_new_type_can_read_them() {
        let kept = |old: Value, new: Value, value: Value| {
            remaining(&field(old), &field(new), &value).is_some()
        };
        let text = || json!({"name": "f", "type": "text"});
        assert!(kept(
            text(),
            json!({"name": "f", "type": "date"}),
            json!("2026-12-26")
        ));
        assert!(!kept(
            text(),
            json!({"name": "f", "type": "date"}),
            json!("someday")
        ));
        assert!(kept(
            text(),
            json!({"name": "f", "type": "slug"}),
            json!("a-b")
        ));
        assert!(!kept(
            text(),
            json!({"name": "f", "type": "slug"}),
            json!("A b")
        ));
        assert!(!kept(
            text(),
            json!({"name": "f", "type": "number"}),
            json!("3")
        ));
        assert!(!kept(
            text(),
            json!({"name": "f", "type": "richtext"}),
            json!("x")
        ));
        let whole = || json!({"name": "f", "type": "number", "integer": true});
        assert!(kept(
            whole(),
            json!({"name": "f", "type": "number"}),
            json!(3)
        ));
        assert!(!kept(
            json!({"name": "f", "type": "number"}),
            whole(),
            json!(3.5)
        ));
        let reference = |to: &str| json!({"name": "f", "type": "reference", "referenceTo": to});
        let id = json!("00000000-0000-0000-0000-000000000001");
        assert!(!kept(reference("post"), reference("page"), id));
        // 日時は、時差をそろえた形で残す（配信の絞り込みと並べ替えは、保存した文字列を比べる）
        assert_eq!(
            remaining(
                &field(text()),
                &field(json!({"name": "f", "type": "datetime"})),
                &json!("2026-12-26T08:00:00+09:00")
            ),
            Some(json!("2026-12-25T23:00:00Z"))
        );
        // 空の値は、どの型でも読める
        assert!(kept(reference("post"), reference("page"), Value::Null));
    }

    #[test]
    fn group_items_lose_only_the_removed_and_unreadable_values() {
        let old = field(json!({"name": "faq", "type": "group", "fields": [
            {"name": "q", "type": "text"}, {"name": "gone", "type": "text"}, {"name": "day", "type": "text"}
        ]}));
        let new = field(json!({"name": "faq", "type": "group", "fields": [
            {"name": "q", "type": "text"}, {"name": "day", "type": "date"}, {"name": "added", "type": "text"}
        ]}));
        let value = json!([
            {"id": "i-1", "q": "a", "gone": "x", "day": "2026-12-26"},
            {"id": "i-2", "q": "b", "day": "someday"}
        ]);
        assert_eq!(
            remaining(&old, &new, &value),
            Some(json!([{"id": "i-1", "q": "a", "day": "2026-12-26"}, {"id": "i-2", "q": "b"}]))
        );
    }
}
