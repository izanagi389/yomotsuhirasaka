//! 記事の型の、CMSが決めるフィールドのリゾルバー。

use std::sync::Arc;

use async_graphql::Value as GqlValue;
use async_graphql::dynamic::{FieldFuture, FieldValue};
use serde_json::Value;
use uuid::Uuid;
use yomi_schema::delivery::resolve::{EntryField as E, FieldResolver, Rendering};

use super::super::ai;
use super::super::data::{self, Entry};
use super::super::needs::Needs;
use super::values::RelatedView;
use super::{empty_list, internal, list_of, parent, request, resolver, value};
use crate::content::corrections;
use crate::content::freshness::{self, Freshness};
use crate::schema::manifest::{ContentType, Manifest};
use yomi_schema::names::FIRST_ARG;

pub(super) fn for_field(f: E<'_>, manifest: &Arc<Manifest>) -> FieldResolver {
    let text = |get: fn(&Entry) -> String| value::<Entry, _>(move |e| Some(GqlValue::from(get(e))));
    match f {
        E::Id => text(|e| e.id.to_string()),
        E::Locale => text(|e| e.locale.clone()),
        E::Url => text(|e| e.url.clone()),
        E::PublishedAt => text(|e| e.published_at.clone()),
        E::FirstPublishedAt => text(|e| e.first_published_at.clone()),
        E::TranslationGroupId => text(|e| e.group_id.to_string()),
        E::Alternates => alternates(),
        E::RelatedEntries => related_entries(manifest.clone()),
        E::Corrections => corrections_of_entry(),
        E::DeletedAnchors => deleted_anchors(),
        E::LastVerifiedAt(ct) => fresh(ct, |f| f.last_verified_at.map(GqlValue::from)),
        E::ReviewDueAt(ct) => fresh(ct, |f| f.review_due_at.map(GqlValue::from)),
        E::ReviewExpired(ct) => fresh(ct, |f| Some(GqlValue::from(f.review_expired))),
        E::AiMarkdown => ai_markdown(manifest.clone()),
        E::ReadingTime(ct) => reading_time(ct.clone()),
        E::AiTrainingOptOut => {
            value::<Entry, _>(|e| Some(GqlValue::from(e.opt_out_of_ai_training)))
        }
        E::VersionSignature => version_signature(),
        E::Rendered { field, rendering } => rendered(field, rendering),
    }
}

/// 公開版の署名（06-corrections-and-freshness.md「改ざんの検知」）。返した版のIDで読むので、返した値と同じ版の署名になる。
/// プレビュー（下書き）と、本文を抹消した版・まだ署名していない版は null。
fn version_signature() -> FieldResolver {
    resolver(|ctx| {
        FieldFuture::new(async move {
            let Some(version_id) = parent(&ctx)?.version_id else {
                return Ok(None);
            };
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(None);
            };
            let signature = data::signature(tx, version_id).await.map_err(internal)?;
            Ok(signature.map(FieldValue::owned_any))
        })
    })
}

fn alternates() -> FieldResolver {
    resolver(|ctx| {
        FieldFuture::new(async move {
            let e = parent(&ctx)?;
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(Some(empty_list()));
            };
            let out = data::alternates(tx, e.group_id, e.id)
                .await
                .map_err(internal)?;
            Ok(Some(list_of(out)))
        })
    })
}

/// 訂正履歴。返すたびに現在の状態から求める（06-corrections-and-freshness.md）。
fn corrections_of_entry() -> FieldResolver {
    resolver(|ctx| {
        FieldFuture::new(async move {
            let e = parent(&ctx)?;
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(Some(empty_list()));
            };
            let out = corrections::entry_corrections(tx, e.id, &e.locale)
                .await
                .map_err(internal)?;
            Ok(Some(list_of(out)))
        })
    })
}

fn deleted_anchors() -> FieldResolver {
    resolver(|ctx| {
        FieldFuture::new(async move {
            let e = parent(&ctx)?;
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(Some(empty_list()));
            };
            let out = corrections::deleted_anchors(tx, e.id, &e.locale)
                .await
                .map_err(internal)?;
            Ok(Some(list_of(out)))
        })
    })
}

/// 鮮度（最終確認日と期限だけ。確認者とメモは出さない。INV-FRS-01）。
fn fresh(ct: &ContentType, get: fn(Freshness) -> Option<GqlValue>) -> FieldResolver {
    let default_days = ct.review.as_ref().map(|r| r.interval_days);
    resolver(move |ctx| {
        FieldFuture::new(async move {
            let e = parent(&ctx)?;
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(None);
            };
            let f = freshness::get(tx, default_days, e.id)
                .await
                .map_err(internal)?;
            Ok(f.and_then(get))
        })
    })
}

/// AI向けの Markdown 版。スイッチは返すたびにいまの値を見る（INV-AIX-01）。
fn ai_markdown(manifest: Arc<Manifest>) -> FieldResolver {
    resolver(move |ctx| {
        let manifest = manifest.clone();
        FieldFuture::new(async move {
            let e = parent(&ctx)?;
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(None);
            };
            let md = ai::markdown(tx, &manifest, &req.media_base, req.workspace_id, e)
                .await
                .map_err(internal)?;
            Ok(md.map(GqlValue::from))
        })
    })
}

fn reading_time(ct: ContentType) -> FieldResolver {
    resolver(move |ctx| {
        let v = parent(&ctx).map(|e| GqlValue::from(ai::reading_time(&ct, &e.rendered)));
        FieldFuture::new(async move { Ok(Some(v?)) })
    })
}

/// 関連記事（M3、08-search-and-related.md「関連記事」）。保存した候補と固定を、返す時点の状態で照合する（INV-REL-01）。
fn related_entries(manifest: Arc<Manifest>) -> FieldResolver {
    resolver(move |ctx| {
        let manifest = manifest.clone();
        FieldFuture::new(async move {
            let e = parent(&ctx)?;
            let first = ctx
                .args
                .get(FIRST_ARG)
                .and_then(|v| v.i64().ok())
                .unwrap_or(crate::search::related::DEFAULT_FIRST);
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(Some(empty_list()));
            };
            let picked = crate::search::related::pick(tx, e.id, first)
                .await
                .map_err(internal)?;
            let ids: Vec<Uuid> = picked.iter().map(|p| p.entry_id).collect();
            let found = data::by_ids(tx, &ids, &Needs::titles(&manifest))
                .await
                .map_err(internal)?;
            let views: Vec<RelatedView> = picked
                .iter()
                .filter_map(|p| {
                    let entry = found.iter().find(|f| f.id == p.entry_id)?;
                    let title = manifest
                        .content_type(&entry.content_type)
                        .and_then(|ct| ct.title_field.as_deref())
                        .and_then(|f| entry.fields.get(f))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    Some(RelatedView {
                        id: entry.id,
                        content_type: entry.content_type.clone(),
                        locale: entry.locale.clone(),
                        url: entry.url.clone(),
                        title,
                        pinned: p.pinned,
                        score: p.score,
                    })
                })
                .collect();
            Ok(Some(list_of(views)))
        })
    })
}

/// 本文のフィールドを変換したもの（`<名前>Html`・`<名前>Markdown`）。公開のときに版ごとに作ったものを返す。
/// 画像の参照先はその時点のメディアのURLに置き換え、HTMLは返すたびに無害化する（INV-CNV-01）。
fn rendered(field: &str, kind: Rendering) -> FieldResolver {
    let key = match kind {
        Rendering::Html => "html",
        Rendering::Markdown => "markdown",
    };
    let name = field.to_owned();
    resolver(move |ctx| {
        let name = name.clone();
        FieldFuture::new(async move {
            let e = parent(&ctx)?;
            let Some(text) = e
                .rendered
                .get(&name)
                .and_then(|r| r.get(key))
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                return Ok(None);
            };
            let req = request(&ctx)?;
            let mut guard = req.tx.lock().await;
            let Some(tx) = guard.as_mut() else {
                return Ok(None);
            };
            let srcset = match kind {
                Rendering::Html => Some(req.transform_widths.as_slice()),
                Rendering::Markdown => None,
            };
            let text =
                data::resolve_media_refs(tx, &req.media_base, req.workspace_id, &text, srcset)
                    .await
                    .map_err(internal)?;
            let text = match kind {
                Rendering::Html => crate::content::html::sanitize(&text),
                Rendering::Markdown => text,
            };
            Ok(Some(GqlValue::from(text)))
        })
    })
}
