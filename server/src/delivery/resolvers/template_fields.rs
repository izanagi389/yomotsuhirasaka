//! 配信APIの、テンプレートのフィールドのリゾルバー（02-schema-and-delivery-api.md「フィールドの型」）。
//!
//! 記事の型と、グループの各件の型の両方で使う（どちらも「フィールド名 → 値」の JSON を持つ）。型と名前は
//! `yomi_schema::delivery` が決める。
//! - 選択肢・日付・日時は String（複数を選べる選択肢は [String!]!）で返す（2026-11-25、Q14）。日時は UTC。
//! - 公開中の版の値は、公開したときの定義に従う。いまの定義の型に合わない値（グループの中のフィールドの型を変えた後の
//!   古い版など）は `null` として返し、配信を止めない。

use std::sync::Arc;

use async_graphql::Value as GqlValue;
use async_graphql::dynamic::{FieldFuture, FieldValue};
use serde_json::{Map, Value};
use uuid::Uuid;
use yomi_schema::delivery::resolve::{FieldResolver, Holder};

use super::super::data::{self, Entry};
use super::super::needs::Needs;
use super::{internal, list_of, needs_of, request, resolver};
use crate::schema::manifest::{Field as TemplateField, FieldType, GROUP_ITEM_ID_KEY, Manifest};

/// テンプレートのフィールドの値を持つもの（記事と、グループの各件）。
trait Values: Send + Sync + 'static {
    fn values(&self) -> &Map<String, Value>;
    /// 参照を解決するロケール（グループの中の参照は、その記事のロケールで解決する）。
    fn locale(&self) -> &str;
}

impl Values for Entry {
    fn values(&self) -> &Map<String, Value> {
        &self.fields
    }
    fn locale(&self) -> &str {
        &self.locale
    }
}

/// グループの1件。
struct GroupItem {
    values: Map<String, Value>,
    locale: String,
}

impl Values for GroupItem {
    fn values(&self) -> &Map<String, Value> {
        &self.values
    }
    fn locale(&self) -> &str {
        &self.locale
    }
}

/// テンプレートのフィールドのリゾルバー。
pub(super) fn for_field(
    holder: Holder,
    f: &TemplateField,
    manifest: &Arc<Manifest>,
) -> FieldResolver {
    match holder {
        Holder::Entry => field::<Entry>(f, manifest),
        Holder::GroupItem => field::<GroupItem>(f, manifest),
    }
}

/// グループの各件の固定のID。
pub(super) fn group_item_id() -> FieldResolver {
    plain::<GroupItem, _>(GROUP_ITEM_ID_KEY, string)
}

fn field<T: Values>(f: &TemplateField, manifest: &Arc<Manifest>) -> FieldResolver {
    match f.kind {
        FieldType::Select if f.multiple => plain::<T, _>(&f.name, |v| Some(strings(v))),
        FieldType::Text
        | FieldType::Slug
        | FieldType::Date
        | FieldType::Datetime
        | FieldType::Select => plain::<T, _>(&f.name, string),
        FieldType::Number if f.integer => plain::<T, _>(&f.name, |v| {
            v.as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .map(GqlValue::from)
        }),
        FieldType::Number => plain::<T, _>(&f.name, |v| v.as_f64().map(GqlValue::from)),
        FieldType::Boolean => plain::<T, _>(&f.name, |v| v.as_bool().map(GqlValue::from)),
        FieldType::Image => image::<T>(&f.name),
        FieldType::Reference => reference::<T>(f, manifest.clone()),
        FieldType::Group => group::<T>(&f.name),
        FieldType::Richtext => richtext::<T>(&f.name),
    }
}

/// 親の値から、そのフィールドの値を読んで GraphQL の値にする（同期で済むもの）。
fn plain<T, F>(name: &str, convert: F) -> FieldResolver
where
    T: Values,
    F: Fn(&Value) -> Option<GqlValue> + Send + Sync + 'static,
{
    let key = name.to_owned();
    resolver(move |ctx| {
        let v = ctx
            .parent_value
            .try_downcast_ref::<T>()
            .map(|p| convert(p.values().get(&key).unwrap_or(&Value::Null)));
        FieldFuture::new(async move { v })
    })
}

fn string(v: &Value) -> Option<GqlValue> {
    v.as_str().map(GqlValue::from)
}

/// 文字列の配列（値がなければ空の配列）。
fn strings(v: &Value) -> GqlValue {
    GqlValue::List(v.as_array().map_or_else(Vec::new, |a| {
        a.iter()
            .filter_map(Value::as_str)
            .map(GqlValue::from)
            .collect()
    }))
}

/// 本文のフィールド（Tiptap の JSON。画像の参照先は、その時点のメディアのURLにする）。
fn richtext<T: Values>(name: &str) -> FieldResolver {
    let key = name.to_owned();
    resolver(move |ctx| {
        let key = key.clone();
        FieldFuture::new(async move {
            let p = ctx.parent_value.try_downcast_ref::<T>()?;
            let Some(doc) = p.values().get(&key).filter(|v| v.is_object()).cloned() else {
                return Ok(None);
            };
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(None);
            };
            let doc = data::with_media(tx, &req.media_base, req.workspace_id, doc)
                .await
                .map_err(internal)?;
            Ok(Some(FieldValue::value(
                GqlValue::from_json(doc).map_err(|e| internal(e.into()))?,
            )))
        })
    })
}

/// 画像のフィールド: メディアが削除されていれば null（INV-IMG-02）。
fn image<T: Values>(name: &str) -> FieldResolver {
    let key = name.to_owned();
    resolver(move |ctx| {
        let key = key.clone();
        FieldFuture::new(async move {
            let p = ctx.parent_value.try_downcast_ref::<T>()?;
            let Some(value) = p.values().get(&key).filter(|v| v.is_object()) else {
                return Ok(None);
            };
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(None);
            };
            let image = data::image(tx, &req.media_base, req.workspace_id, value)
                .await
                .map_err(internal)?;
            Ok(image.map(FieldValue::owned_any))
        })
    })
}

/// 参照のフィールド: 参照先の翻訳グループの、同じロケールの公開中の記事。
fn reference<T: Values>(f: &TemplateField, manifest: Arc<Manifest>) -> FieldResolver {
    let key = f.name.clone();
    let target_ct = f.reference_to.clone().unwrap_or_default();
    let multiple = f.multiple;
    resolver(move |ctx| {
        let (key, target_ct) = (key.clone(), target_ct.clone());
        let needs = manifest
            .content_type(&target_ct)
            .map_or(Needs::ALL, |ct| needs_of(&ctx, ct));
        FieldFuture::new(async move {
            let p = ctx.parent_value.try_downcast_ref::<T>()?;
            let groups: Vec<Uuid> = match p.values().get(&key) {
                Some(Value::Array(a)) => a
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|s| Uuid::parse_str(s).ok())
                    .collect(),
                Some(Value::String(s)) => Uuid::parse_str(s).ok().into_iter().collect(),
                _ => Vec::new(),
            };
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let resolved = match guard.as_mut() {
                Some(tx) => data::resolve_groups(tx, &target_ct, p.locale(), &groups, &needs)
                    .await
                    .map_err(internal)?,
                None => Vec::new(),
            };
            drop(guard);
            req.charge(resolved.len())?;
            if multiple {
                Ok(Some(list_of(resolved)))
            } else {
                Ok(resolved.into_iter().next().map(FieldValue::owned_any))
            }
        })
    })
}

/// グループのフィールド: 各件を、固定のID（`id`）と中のフィールドを持つ型で返す（Q10、Q16）。
fn group<T: Values>(name: &str) -> FieldResolver {
    let key = name.to_owned();
    resolver(move |ctx| {
        let items = ctx.parent_value.try_downcast_ref::<T>().map(|p| {
            crate::content::groups::items(p.values().get(&key))
                // ID のない件は返さない（保存のときに必ず振るので、ふつうは起きない）
                .filter(|item| item.get(GROUP_ITEM_ID_KEY).is_some_and(Value::is_string))
                .map(|item| GroupItem {
                    values: item.clone(),
                    locale: p.locale().to_owned(),
                })
                .collect::<Vec<_>>()
        });
        FieldFuture::new(async move { Ok(Some(list_of(items?))) })
    })
}
