//! 配信APIの各フィールドに当てるリゾルバー（2026-11-30）。
//!
//! スキーマの形は `yomi_schema::delivery` が組み立て、フィールドごとに [`Resolvers::field`] を呼ぶ。ここは
//! そのフィールドの値を、リクエストのトランザクションなどから返す処理を渡す。列挙のすべての場合に当てるので、
//! 形にフィールドを足して当て忘れると、コンパイルで止まる。

mod answer;
mod entry;
mod metered;
mod query;
mod template_fields;
mod values;

use std::sync::Arc;

use async_graphql::Value as GqlValue;
use async_graphql::dynamic::{FieldFuture, FieldValue, ResolverContext};
use uuid::Uuid;
use yomi_schema::delivery::Resolvers;
use yomi_schema::delivery::resolve::{
    FieldResolver, Resolve, SubscriptionResolve, SubscriptionResolver,
};

pub use self::metered::ResponseMeter;
use self::metered::metered;
use super::data::Entry;
use super::needs::Needs;
use super::schema::RequestData;
use crate::schema::manifest::{ContentType, Manifest};

/// サーバーのリゾルバー（DB を読む）。
pub struct ServerResolvers {
    manifest: Arc<Manifest>,
}

impl ServerResolvers {
    pub fn new(manifest: Arc<Manifest>) -> Self {
        Self { manifest }
    }
}

impl Resolvers for ServerResolvers {
    fn field(&self, which: Resolve<'_>) -> FieldResolver {
        let manifest = &self.manifest;
        metered(match which {
            Resolve::Query(f) => query::for_field(f, manifest),
            Resolve::Entry(f) => entry::for_field(f, manifest),
            Resolve::Template { holder, field } => {
                template_fields::for_field(holder, field, manifest)
            }
            Resolve::GroupItemId => template_fields::group_item_id(),
            Resolve::Alternate(f) => values::alternate(f),
            Resolve::Image(f) => values::image(f),
            Resolve::Correction(f) => values::correction(f),
            Resolve::DeletedAnchor(f) => values::deleted_anchor(f),
            Resolve::CorrectionFeedItem(f) => values::correction_feed_item(f),
            Resolve::AiCatalogItem(f) => values::catalog_item(f),
            Resolve::SitemapEntry(f) => values::sitemap_entry(f),
            Resolve::SigningKey(f) => values::signing_key(f),
            Resolve::VersionSignature(f) => values::version_signature(f),
            Resolve::SearchResult(f) => values::search_result(f),
            Resolve::SearchHit(f) => values::search_hit(f),
            Resolve::SearchMatch(f) => values::search_match(f),
            Resolve::RelatedEntry(f) => values::related_entry(f),
            Resolve::Redirect(f) => values::redirect(f),
            Resolve::Answer(f) => answer::answer_value(f),
            Resolve::AnswerSource(f) => answer::source_value(f),
            Resolve::AnswerVerdict(f) => answer::verdict_value(f),
            Resolve::AnswerDeltaText => answer::delta_text(),
        })
    }

    fn subscription(&self, which: SubscriptionResolve) -> SubscriptionResolver {
        match which {
            SubscriptionResolve::AnswerStream => answer::answer_stream(self.manifest.clone()),
        }
    }
}

// `.map_err(internal)` で使うので、値で受け取る
#[allow(clippy::needless_pass_by_value)]
fn internal(e: anyhow::Error) -> async_graphql::Error {
    tracing::error!("delivery resolver failed: {e:#}");
    async_graphql::Error::new("internal error")
}

fn parent<'a>(ctx: &'a ResolverContext<'a>) -> async_graphql::Result<&'a Entry> {
    ctx.parent_value.try_downcast_ref::<Entry>()
}

/// 記事の型 `ct` を返すフィールドで、選ばれたものから、DBから読む値を決める。
fn needs_of(ctx: &ResolverContext<'_>, ct: &ContentType) -> Needs {
    let field = ctx.ctx.field();
    Needs::of(ct, field.selection_set().map(|selected| selected.name()))
}

fn request<'a>(ctx: &'a ResolverContext<'a>) -> async_graphql::Result<&'a RequestData> {
    Ok(ctx.data::<Arc<RequestData>>()?.as_ref())
}

fn list_of<T: Send + Sync + 'static>(items: Vec<T>) -> FieldValue<'static> {
    FieldValue::list(items.into_iter().map(FieldValue::owned_any))
}

/// 空の一覧（検証だけのとき＝登録のときに、データを読まずに返す）。
fn empty_list() -> FieldValue<'static> {
    FieldValue::list(Vec::<FieldValue>::new())
}

/// リゾルバーを一覧の形（`FieldResolver`）にする。
fn resolver<F>(f: F) -> FieldResolver
where
    F: for<'a> Fn(ResolverContext<'a>) -> FieldFuture<'a> + Send + Sync + 'static,
{
    Box::new(f)
}

/// 返す値の型 `T` から値を取り出すリゾルバー。
fn value<T, F>(get: F) -> FieldResolver
where
    T: Send + Sync + 'static,
    F: Fn(&T) -> Option<GqlValue> + Send + Sync + 'static,
{
    resolver(move |ctx| {
        let v = ctx.parent_value.try_downcast_ref::<T>().map(&get);
        FieldFuture::new(async move { v })
    })
}

/// 返す値の型 `T` が持つ一覧（`get` が取り出す）を、各件を値の型として返すリゾルバー。
fn items<T, U, F>(get: F) -> FieldResolver
where
    T: Send + Sync + 'static,
    U: Clone + Send + Sync + 'static,
    F: Fn(&T) -> &Vec<U> + Send + Sync + 'static,
{
    resolver(move |ctx| {
        let items = ctx
            .parent_value
            .try_downcast_ref::<T>()
            .map(|v| get(v).clone());
        FieldFuture::new(async move { Ok(Some(list_of(items?))) })
    })
}

/// 文字列の値。
fn text(v: &str) -> GqlValue {
    GqlValue::from(v.to_owned())
}

/// ないことがある文字列の値（ない場合は null）。
fn optional_text(v: Option<&String>) -> Option<GqlValue> {
    v.cloned().map(GqlValue::from)
}

/// ID の値。
fn id(v: Uuid) -> GqlValue {
    GqlValue::from(v.to_string())
}

/// 文字列の一覧の値。
fn strings(v: &[String]) -> GqlValue {
    GqlValue::List(v.iter().cloned().map(GqlValue::from).collect())
}

/// 数（件数・位置）の値。GraphQL の Int に収まらない値は、上限に丸める。
fn count(v: usize) -> GqlValue {
    GqlValue::from(i64::try_from(v).unwrap_or(i64::MAX))
}

/// 列挙型の値（`yomi_schema::delivery::enums` の `name()`）。
fn enum_value(name: &'static str) -> GqlValue {
    GqlValue::Enum(async_graphql::Name::new(name))
}
