//! CMSが決める値の型（画像・訂正・検索・関連記事・リダイレクト・目録・サイトマップ）のリゾルバー。親の値から取り出すだけで、DB を読まない。

use async_graphql::Value as GqlValue;
use async_graphql::dynamic::FieldFuture;
use uuid::Uuid;
use yomi_schema::delivery::enums::ImageFormat;
use yomi_schema::delivery::resolve::{
    AiCatalogItemField as Ai, AlternateField as Alt, CorrectionFeedItemField as Feed,
    CorrectionField as Cor, DeletedAnchorField as Del, FieldResolver, ImageField as Img,
    RedirectField as Red, RelatedEntryField as Rel, SearchHitField as HitField,
    SearchMatchField as MatchField, SearchResultField as Res, SigningKeyField as Key,
    SitemapEntryField as Map, VersionSignatureField as Sig,
};

use yomi_schema::names::{FORMAT_ARG, WIDTH_ARG};

use super::super::ai::CatalogItem;
use super::super::data::{Alternate, DeliveredImage, VersionSignature};
use super::super::sitemap::SitemapEntry;
use super::{count, enum_value, id, items, optional_text, request, resolver, strings, text, value};
use crate::content::corrections::{Correction, DeletedAnchor, FeedItem};
use crate::content::redirects::Rule;
use crate::media::store;
use crate::search::query::{Availability, Hit, Match, Outcome as SearchOutcome};
use crate::signing::PublicKey;

pub(super) fn alternate(f: Alt) -> FieldResolver {
    match f {
        Alt::Id => value::<Alternate, _>(|a| Some(id(a.id))),
        Alt::Locale => value::<Alternate, _>(|a| Some(text(&a.locale))),
        Alt::Url => value::<Alternate, _>(|a| Some(text(&a.url))),
    }
}

pub(super) fn image(f: Img) -> FieldResolver {
    type I = DeliveredImage;
    match f {
        Img::Url => image_url(),
        Img::Widths => resolver(|ctx| {
            let widths = request(&ctx)
                .ok()
                .zip(ctx.parent_value.try_downcast_ref::<I>().ok());
            let v = widths.map(|(req, i)| {
                GqlValue::List(
                    store::widths_within(&req.transform_widths, i.width)
                        .into_iter()
                        .map(GqlValue::from)
                        .collect(),
                )
            });
            FieldFuture::new(async move { Ok(v) })
        }),
        Img::Width => value::<I, _>(|i| Some(GqlValue::from(i.width))),
        Img::Height => value::<I, _>(|i| Some(GqlValue::from(i.height))),
        Img::Alt => value::<I, _>(|i| Some(i.alt.clone().map_or(GqlValue::Null, GqlValue::from))),
        Img::Decorative => value::<I, _>(|i| Some(GqlValue::from(i.decorative))),
    }
}

/// 画像の URL。幅を指定すれば変換した画像の URL（幅は設定の一覧にあるものだけ。13-security.md「画像の変換」）。
fn image_url() -> FieldResolver {
    resolver(|ctx| {
        let url = (|| -> async_graphql::Result<Option<GqlValue>> {
            let image = ctx.parent_value.try_downcast_ref::<DeliveredImage>()?;
            let width = match ctx.args.get(WIDTH_ARG).filter(|v| !v.is_null()) {
                Some(v) => Some(v.i64()?),
                None => None,
            };
            let format = match ctx.args.get(FORMAT_ARG).filter(|v| !v.is_null()) {
                Some(v) => Some(
                    ImageFormat::from_name(v.enum_name()?)
                        .ok_or_else(|| async_graphql::Error::new("unknown image format"))?,
                ),
                None => None,
            };
            let Some(width) = width else {
                if format.is_some() {
                    return Err(async_graphql::Error::new("`format` needs `width`"));
                }
                return Ok(Some(text(&image.url)));
            };
            let width = u32::try_from(width)
                .ok()
                .filter(|w| request(&ctx).is_ok_and(|r| r.transform_widths.contains(w)))
                .ok_or_else(|| {
                    async_graphql::Error::new("`width` is not one of the transform widths")
                })?;
            let webp = format == Some(ImageFormat::Webp);
            Ok(Some(text(&store::variant_url(&image.url, width, webp))))
        })();
        FieldFuture::new(async move { url })
    })
}

pub(super) fn correction(f: Cor) -> FieldResolver {
    match f {
        Cor::CorrectedAt => value::<Correction, _>(|c| Some(text(&c.corrected_at))),
        Cor::Description => value::<Correction, _>(|c| optional_text(c.description.as_ref())),
        Cor::Sections => value::<Correction, _>(|c| Some(strings(&c.sections))),
    }
}

pub(super) fn deleted_anchor(f: Del) -> FieldResolver {
    match f {
        Del::Anchor => value::<DeletedAnchor, _>(|d| Some(text(&d.anchor))),
        Del::DeletedAt => value::<DeletedAnchor, _>(|d| Some(text(&d.deleted_at))),
        Del::Description => value::<DeletedAnchor, _>(|d| optional_text(d.description.as_ref())),
    }
}

pub(super) fn correction_feed_item(f: Feed) -> FieldResolver {
    match f {
        Feed::EntryId => value::<FeedItem, _>(|i| Some(id(i.entry_id))),
        Feed::ContentType => value::<FeedItem, _>(|i| Some(text(&i.content_type))),
        Feed::Url => value::<FeedItem, _>(|i| Some(text(&i.url))),
        Feed::Title => value::<FeedItem, _>(|i| optional_text(i.title.as_ref())),
        Feed::CorrectedAt => value::<FeedItem, _>(|i| Some(text(&i.corrected_at))),
        Feed::Description => value::<FeedItem, _>(|i| optional_text(i.description.as_ref())),
        Feed::Sections => value::<FeedItem, _>(|i| Some(strings(&i.sections))),
    }
}

pub(super) fn catalog_item(f: Ai) -> FieldResolver {
    match f {
        Ai::EntryId => value::<CatalogItem, _>(|i| Some(id(i.entry_id))),
        Ai::ContentType => value::<CatalogItem, _>(|i| Some(text(&i.content_type))),
        Ai::Url => value::<CatalogItem, _>(|i| Some(text(&i.url))),
        Ai::Title => value::<CatalogItem, _>(|i| optional_text(i.title.as_ref())),
        Ai::Locale => value::<CatalogItem, _>(|i| Some(text(&i.locale))),
        Ai::UpdatedAt => value::<CatalogItem, _>(|i| Some(text(&i.updated_at))),
    }
}

pub(super) fn sitemap_entry(f: Map) -> FieldResolver {
    match f {
        Map::EntryId => value::<SitemapEntry, _>(|e| Some(id(e.entry_id))),
        Map::ContentType => value::<SitemapEntry, _>(|e| Some(text(&e.content_type))),
        Map::Locale => value::<SitemapEntry, _>(|e| Some(text(&e.locale))),
        Map::Url => value::<SitemapEntry, _>(|e| Some(text(&e.url))),
        Map::LastModified => value::<SitemapEntry, _>(|e| Some(text(&e.last_modified))),
        Map::Alternates => items::<SitemapEntry, _, _>(|e| &e.alternates),
    }
}

pub(super) fn signing_key(f: Key) -> FieldResolver {
    match f {
        Key::KeyId => value::<PublicKey, _>(|k| Some(id(k.key_id))),
        Key::Algorithm => value::<PublicKey, _>(|k| Some(text(k.algorithm))),
        Key::PublicKey => value::<PublicKey, _>(|k| Some(text(&k.public_key))),
        Key::CreatedAt => value::<PublicKey, _>(|k| Some(text(&k.created_at))),
        Key::RetiredAt => value::<PublicKey, _>(|k| optional_text(k.retired_at.as_ref())),
    }
}

pub(super) fn version_signature(f: Sig) -> FieldResolver {
    match f {
        Sig::KeyId => value::<VersionSignature, _>(|s| Some(id(s.key_id))),
        Sig::Value => value::<VersionSignature, _>(|s| Some(text(&s.value))),
        Sig::Content => value::<VersionSignature, _>(|s| Some(text(&s.content))),
    }
}

pub(super) fn search_result(f: Res) -> FieldResolver {
    let availability = |a: Availability| Some(enum_value(a.name()));
    match f {
        Res::Hits => items::<SearchOutcome, _, _>(|o| &o.hits),
        Res::VectorSearch => value::<SearchOutcome, _>(move |o| availability(o.vector)),
        Res::KeywordSearch => value::<SearchOutcome, _>(move |o| availability(o.keyword)),
    }
}

pub(super) fn search_hit(f: HitField) -> FieldResolver {
    match f {
        HitField::EntryId => value::<Hit, _>(|h| Some(id(h.entry_id))),
        HitField::Locale => value::<Hit, _>(|h| Some(text(&h.locale))),
        HitField::Url => value::<Hit, _>(|h| optional_text(h.url.as_ref())),
        HitField::Anchor => value::<Hit, _>(|h| optional_text(h.anchor.as_ref())),
        HitField::Breadcrumb => value::<Hit, _>(|h| Some(strings(&h.breadcrumb))),
        HitField::Excerpt => value::<Hit, _>(|h| Some(text(&h.excerpt))),
        HitField::Matches => items::<Hit, _, _>(|h| &h.matches),
        HitField::Score => value::<Hit, _>(|h| Some(GqlValue::from(h.score))),
    }
}

pub(super) fn search_match(f: MatchField) -> FieldResolver {
    match f {
        MatchField::Start => value::<Match, _>(|m| Some(count(m.start))),
        MatchField::Length => value::<Match, _>(|m| Some(count(m.length))),
    }
}

/// 関連記事の1件。
#[derive(Clone)]
pub(super) struct RelatedView {
    pub id: Uuid,
    pub content_type: String,
    pub locale: String,
    pub url: String,
    pub title: Option<String>,
    pub pinned: bool,
    pub score: f64,
}

pub(super) fn related_entry(f: Rel) -> FieldResolver {
    match f {
        Rel::Id => value::<RelatedView, _>(|r| Some(id(r.id))),
        Rel::ContentType => value::<RelatedView, _>(|r| Some(text(&r.content_type))),
        Rel::Locale => value::<RelatedView, _>(|r| Some(text(&r.locale))),
        Rel::Url => value::<RelatedView, _>(|r| Some(text(&r.url))),
        Rel::Title => value::<RelatedView, _>(|r| optional_text(r.title.as_ref())),
        Rel::Pinned => value::<RelatedView, _>(|r| Some(GqlValue::from(r.pinned))),
        Rel::Score => value::<RelatedView, _>(|r| Some(GqlValue::from(r.score))),
    }
}

pub(super) fn redirect(f: Red) -> FieldResolver {
    match f {
        Red::From => value::<Rule, _>(|r| Some(text(&r.from))),
        Red::To => value::<Rule, _>(|r| optional_text(r.to.as_ref())),
        Red::Status => value::<Rule, _>(|r| Some(GqlValue::from(i32::from(r.status)))),
    }
}
