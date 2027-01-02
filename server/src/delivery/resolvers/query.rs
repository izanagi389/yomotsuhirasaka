//! ルートのフィールドのリゾルバー（CMSが置くものと、コンテンツタイプごとの1件・スラッグで1件・一覧）。

use std::sync::Arc;

use async_graphql::Value as GqlValue;
use async_graphql::dynamic::{FieldFuture, FieldValue};
use serde_json::Value;
use uuid::Uuid;
use yomi_schema::delivery::list_filter::{ListSpec, ORDER_BY_ARG, WHERE_ARG};
use yomi_schema::delivery::resolve::{FieldResolver, QueryField as Q};

use super::super::MAX_OFFSET;
use super::super::ai;
use super::super::data;
use super::super::list_filter;
use super::super::needs::Needs;
use super::super::sitemap;
use super::{empty_list, internal, list_of, needs_of, request, resolver};
use crate::content::{corrections, redirects};
use crate::schema::manifest::{ContentType, FieldType, Manifest};
use crate::search::access::Audience;
use crate::search::query::{self as search, Availability, Outcome as SearchOutcome};
use yomi_schema::delivery::enums::SearchMode;
use yomi_schema::delivery::limits::SITEMAP_LIMIT;
use yomi_schema::names::{
    AFTER_ARG, FIRST_ARG, ID_ARG, LIMIT_ARG, LOCALE_ARG, MODE_ARG, OFFSET_ARG, SLUG_ARG, TEXT_ARG,
    URL_ARG,
};

/// 訂正フィードの件数の上限。
const FEED_LIMIT: i64 = 100;

pub(super) fn for_field(f: Q<'_>, manifest: &Arc<Manifest>) -> FieldResolver {
    match f {
        Q::Redirects => redirects_list(),
        Q::CorrectionsFeed => corrections_feed(manifest.clone()),
        Q::AiCatalog => catalog(manifest.clone()),
        Q::AiMarkdownByUrl => markdown_by_url(manifest.clone()),
        Q::AiTrainingOptOuts => training_opt_outs(),
        Q::Sitemap => sitemap_entries(manifest.clone()),
        Q::SigningKeys => signing_keys(),
        Q::Search => search_entries(manifest.clone()),
        Q::Answer => super::answer::answer(manifest.clone()),
        Q::Single(ct) => single(ct),
        Q::BySlug(ct) => by_slug(ct),
        Q::List { content_type, spec } => list(content_type, spec),
    }
}

/// 引数 `name` の数（なければ `default`）を `0..=max` に収める。
fn clamped(
    args: &async_graphql::dynamic::ObjectAccessor<'_>,
    name: &str,
    default: i64,
    max: i64,
) -> i64 {
    args.get(name)
        .and_then(|v| v.i64().ok())
        .unwrap_or(default)
        .clamp(0, max)
}

/// リダイレクト一覧（Q40、INV-RED-01, 02）。返すたびに、その時点の記事の状態から作り直す。
fn redirects_list() -> FieldResolver {
    resolver(|ctx| {
        FieldFuture::new(async move {
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(Some(empty_list()));
            };
            let rules = redirects::list(tx).await.map_err(internal)?;
            Ok(Some(list_of(rules)))
        })
    })
}

/// 訂正フィード（INV-COR-03）。訂正として公開した版だけを、新しい順に返す。
fn corrections_feed(manifest: Arc<Manifest>) -> FieldResolver {
    resolver(move |ctx| {
        let manifest = manifest.clone();
        FieldFuture::new(async move {
            let locale = ctx.args.try_get(LOCALE_ARG)?.string()?.to_owned();
            let limit = clamped(&ctx.args, LIMIT_ARG, FEED_LIMIT, FEED_LIMIT);
            let offset = clamped(&ctx.args, OFFSET_ARG, 0, MAX_OFFSET);
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(Some(empty_list()));
            };
            let out = corrections::feed(tx, &manifest, &locale, limit, offset)
                .await
                .map_err(internal)?;
            Ok(Some(list_of(out)))
        })
    })
}

/// 目録（INV-AIX-01）。
fn catalog(manifest: Arc<Manifest>) -> FieldResolver {
    resolver(move |ctx| {
        let manifest = manifest.clone();
        FieldFuture::new(async move {
            let locale = ctx.args.try_get(LOCALE_ARG)?.string()?.to_owned();
            let limit = clamped(&ctx.args, LIMIT_ARG, ai::CATALOG_LIMIT, ai::CATALOG_LIMIT);
            let offset = clamped(&ctx.args, OFFSET_ARG, 0, MAX_OFFSET);
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(Some(empty_list()));
            };
            let out = ai::catalog(tx, &manifest, &locale, limit, offset)
                .await
                .map_err(internal)?;
            Ok(Some(list_of(out)))
        })
    })
}

/// 公開URLで、記事のMarkdown版（素材にならない記事・公開中でないURLでは null。INV-AIX-01）。
fn markdown_by_url(manifest: Arc<Manifest>) -> FieldResolver {
    resolver(move |ctx| {
        let manifest = manifest.clone();
        FieldFuture::new(async move {
            let url = ctx.args.try_get(URL_ARG)?.string()?.to_owned();
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(None);
            };
            let Some(e) = data::by_url(tx, &url, &Needs::ALL)
                .await
                .map_err(internal)?
            else {
                return Ok(None);
            };
            let md = ai::markdown(tx, &manifest, &req.media_base, req.workspace_id, &e)
                .await
                .map_err(internal)?;
            Ok(md.map(GqlValue::from))
        })
    })
}

/// 学習への利用を拒否した記事のURL（すべてのロケール）。
fn training_opt_outs() -> FieldResolver {
    resolver(|ctx| {
        FieldFuture::new(async move {
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(Some(GqlValue::List(Vec::new())));
            };
            let urls = ai::training_opt_outs(tx).await.map_err(internal)?;
            Ok(Some(GqlValue::List(
                urls.into_iter().map(GqlValue::from).collect(),
            )))
        })
    })
}

/// 公開版の署名の公開鍵の一覧（INV-SIG-01, 03）。鍵は共通のスキーマにあり、ワークスペースのロールでは読めないので、
/// 普段用の接続で読む。検証だけのとき（登録）は空。
fn signing_keys() -> FieldResolver {
    resolver(|ctx| {
        FieldFuture::new(async move {
            let req = request(&ctx)?;
            let Some(app) = &req.app else {
                return Ok(Some(empty_list()));
            };
            let keys = crate::signing::public_keys(&app.pool, req.workspace_id)
                .await
                .map_err(internal)?;
            Ok(Some(list_of(keys)))
        })
    })
}

/// サイトマップを作るための一覧（INV-PUB-08）。返すたびに、その時点の記事の状態と照合する。
fn sitemap_entries(manifest: Arc<Manifest>) -> FieldResolver {
    resolver(move |ctx| {
        let manifest = manifest.clone();
        FieldFuture::new(async move {
            let limit = clamped(&ctx.args, LIMIT_ARG, SITEMAP_LIMIT, SITEMAP_LIMIT);
            // 読めない `after` を無視して先頭から返すと、続きを取る側が終わらなくなるので、エラーにする
            let after = match ctx.args.get(AFTER_ARG).filter(|v| !v.is_null()) {
                Some(v) => Some(
                    Uuid::parse_str(v.string()?)
                        .map_err(|_| async_graphql::Error::new("`after` must be an entry ID"))?,
                ),
                None => None,
            };
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(Some(empty_list()));
            };
            let out = sitemap::list(tx, &manifest, limit, after)
                .await
                .map_err(internal)?;
            drop(guard);
            // 他のロケールへのリンクは数えない（ロケールの多いサイトの1回の取得が、上限に届かないように）
            req.charge(out.len())?;
            Ok(Some(list_of(out)))
        })
    })
}

/// サイト内検索（M3、08-search-and-related.md）。見せてよいかは、検索のたびに今の状態と照合する（`search::access`）。
fn search_entries(manifest: Arc<Manifest>) -> FieldResolver {
    resolver(move |ctx| {
        let manifest = manifest.clone();
        FieldFuture::new(async move {
            let text = ctx.args.try_get(TEXT_ARG)?.string()?.to_owned();
            let locale = ctx.args.try_get(LOCALE_ARG)?.string()?.to_owned();
            let first = ctx
                .args
                .get(FIRST_ARG)
                .and_then(|v| v.i64().ok())
                .unwrap_or(search::DEFAULT_FIRST);
            let mode = match ctx.args.get(MODE_ARG).filter(|v| !v.is_null()) {
                Some(v) => SearchMode::from_name(v.enum_name()?)
                    .ok_or_else(|| async_graphql::Error::new("unknown search mode"))?,
                None => SearchMode::Hybrid,
            };
            // 検証だけのとき（登録）は、データを読まない
            let nothing = || {
                Ok(Some(FieldValue::owned_any(SearchOutcome {
                    hits: Vec::new(),
                    vector: Availability::Disabled,
                    keyword: Availability::Disabled,
                })))
            };
            let req = request(&ctx)?;
            let (Some(app), Some(db)) = (req.app.as_ref(), req.db.as_ref()) else {
                return nothing();
            };
            let mut guard = req.tx.lock().await;
            // 接続の設定と埋め込みは別の接続と外部の応答を待つので、その間はこの接続を持たない（`search::query_embedding`）
            let Some(held) = guard.take() else {
                return nothing();
            };
            held.rollback().await.map_err(|e| internal(e.into()))?;
            let (tx, result) = crate::search::site::search(
                app,
                db,
                &search::Request {
                    workspace_id: req.workspace_id,
                    manifest: &manifest,
                    text: &text,
                    locale: &locale,
                    first,
                    mode,
                    audience: Audience::Site,
                },
            )
            .await
            .map_err(internal)?;
            *guard = Some(tx);
            match result {
                Ok(out) => Ok(Some(FieldValue::owned_any(out))),
                Err(e) => match e.downcast_ref::<search::Unavailable>() {
                    // 埋め込みを作れなかった（LLMの接続先の障害など）。理由の種類だけを返す
                    Some(u) => Err(async_graphql::Error::new(u.to_string())),
                    None => Err(internal(e)),
                },
            }
        })
    })
}

/// IDで1件。プレビュー用トークンが有効なら、プレビューする記事を返す（INV-PRV-01）。
fn single(ct: &ContentType) -> FieldResolver {
    let ct = Arc::new(ct.clone());
    resolver(move |ctx| {
        let ct = ct.clone();
        FieldFuture::new(async move {
            let id = ctx.args.try_get(ID_ARG)?.string()?.to_owned();
            let locale = ctx
                .args
                .get(LOCALE_ARG)
                .and_then(|v| v.string().ok().map(str::to_owned));
            let Ok(id) = Uuid::parse_str(&id) else {
                return Ok(None);
            };
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(None);
            };
            if let Some(p) = req
                .preview
                .as_ref()
                .filter(|p| p.id == id && p.content_type == ct.name)
            {
                return Ok(locale
                    .as_deref()
                    .is_none_or(|l| l == p.locale)
                    .then(|| FieldValue::owned_any(p.clone())));
            }
            let found = data::by_id(tx, &ct.name, id, &needs_of(&ctx, &ct))
                .await
                .map_err(internal)?;
            Ok(found
                .filter(|e| locale.as_deref().is_none_or(|l| l == e.locale))
                .map(FieldValue::owned_any))
        })
    })
}

/// スラッグで1件。プレビュー用トークンが有効なら、プレビューする記事を返す（INV-PRV-01）。
fn by_slug(ct: &ContentType) -> FieldResolver {
    let ct = Arc::new(ct.clone());
    let slug_field = ct
        .fields
        .iter()
        .find(|f| f.kind == FieldType::Slug)
        .map(|f| f.name.clone());
    resolver(move |ctx| {
        let (ct, slug_field) = (ct.clone(), slug_field.clone());
        FieldFuture::new(async move {
            let slug = ctx.args.try_get(SLUG_ARG)?.string()?.to_owned();
            let locale = ctx.args.try_get(LOCALE_ARG)?.string()?.to_owned();
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let (Some(tx), Some(slug_field)) = (guard.as_mut(), slug_field) else {
                return Ok(None);
            };
            if let Some(p) = req.preview.as_ref().filter(|p| {
                p.content_type == ct.name
                    && p.locale == locale
                    && p.fields.get(&slug_field).and_then(Value::as_str) == Some(slug.as_str())
            }) {
                return Ok(Some(FieldValue::owned_any(p.clone())));
            }
            let found = data::by_slug(
                tx,
                &ct.name,
                &slug_field,
                &slug,
                &locale,
                &needs_of(&ctx, &ct),
            )
            .await
            .map_err(internal)?;
            Ok(found.map(FieldValue::owned_any))
        })
    })
}

/// 一覧。件数は、指定にかかわらずコンテンツタイプの上限まで（INV-GQL-05）。絞り込みと並べ替えは INV-FLD-03・04。
fn list(ct: &ContentType, spec: Option<&ListSpec>) -> FieldResolver {
    let ct = Arc::new(ct.clone());
    let max = i64::from(ct.list_limit);
    let spec = Arc::new(spec.cloned().unwrap_or_default());
    resolver(move |ctx| {
        let (ct, spec) = (ct.clone(), spec.clone());
        FieldFuture::new(async move {
            let locale = ctx.args.try_get(LOCALE_ARG)?.string()?.to_owned();
            // データを読まない登録の検査でも確かめるため、トランザクションより先に読む
            let object = |arg: &str| {
                ctx.args
                    .get(arg)
                    .filter(|v| !v.is_null())
                    .map(|v| v.object())
                    .transpose()
            };
            let req = request(&ctx)?;
            let conditions = list_filter::read(
                &spec,
                object(WHERE_ARG)?,
                object(ORDER_BY_ARG)?,
                req.placeholder_text(),
            )
            .map_err(async_graphql::Error::new)?;
            let limit = clamped(&ctx.args, LIMIT_ARG, max, max);
            let offset = clamped(&ctx.args, OFFSET_ARG, 0, MAX_OFFSET);
            let page = data::Page { limit, offset };
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(Some(empty_list()));
            };
            let out = data::list(
                tx,
                &ct.name,
                &locale,
                &conditions,
                page,
                &needs_of(&ctx, &ct),
            )
            .await
            .map_err(internal)?;
            drop(guard);
            req.charge(out.len())?;
            Ok(Some(list_of(out)))
        })
    })
}
