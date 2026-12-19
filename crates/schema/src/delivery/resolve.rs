//! リゾルバーの一覧（2026-11-30、02-schema-and-delivery-api.md「SDL の書き出し」）。
//!
//! スキーマの形（型・フィールド・引数・説明）はこのクレートが組み立て、各フィールドの値を返す処理（リゾルバー）は
//! [`Resolvers`] から受け取る。サーバーは DB を読むリゾルバーを渡し、SDL を書き出すとき（CLI の WebAssembly）は
//! 何も返さない [`NoResolvers`] を渡す。どのフィールドかは列挙で表すので、サーバーが当て忘れるとコンパイルで止まる。

use async_graphql::dynamic::{FieldFuture, ResolverContext, SubscriptionFieldFuture};
use async_graphql::futures_util::stream;

use super::list_filter::ListSpec;
use crate::manifest::{ContentType, Field as TemplateField};

/// フィールドの値を返す処理。
pub type FieldResolver = Box<dyn for<'a> Fn(ResolverContext<'a>) -> FieldFuture<'a> + Send + Sync>;
/// Subscription のフィールドのイベントを返す処理。
pub type SubscriptionResolver =
    Box<dyn for<'a> Fn(ResolverContext<'a>) -> SubscriptionFieldFuture<'a> + Send + Sync>;

/// スキーマの各フィールドに当てるリゾルバー。
pub trait Resolvers {
    fn field(&self, field: Resolve<'_>) -> FieldResolver;
    fn subscription(&self, field: SubscriptionResolve) -> SubscriptionResolver;
}

/// 値を返さないリゾルバー（スキーマの形だけが要るとき。SDL の書き出し）。
pub struct NoResolvers;

impl Resolvers for NoResolvers {
    fn field(&self, _: Resolve<'_>) -> FieldResolver {
        Box::new(|_| FieldFuture::Value(None))
    }

    fn subscription(&self, _: SubscriptionResolve) -> SubscriptionResolver {
        Box::new(|_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::empty::<async_graphql::Result<async_graphql::Value>>())
            })
        })
    }
}

/// どのフィールドのリゾルバーか。
#[derive(Debug, Clone, Copy)]
pub enum Resolve<'a> {
    Query(QueryField<'a>),
    /// 記事の型の、CMSが決めるフィールド。
    Entry(EntryField<'a>),
    /// テンプレートのフィールド（記事の型と、グループの各件の型）。
    Template {
        holder: Holder,
        field: &'a TemplateField,
    },
    /// グループの各件の固定のID。
    GroupItemId,
    Alternate(AlternateField),
    Image(ImageField),
    Correction(CorrectionField),
    DeletedAnchor(DeletedAnchorField),
    CorrectionFeedItem(CorrectionFeedItemField),
    AiCatalogItem(AiCatalogItemField),
    SitemapEntry(SitemapEntryField),
    SigningKey(SigningKeyField),
    VersionSignature(VersionSignatureField),
    SearchResult(SearchResultField),
    SearchHit(SearchHitField),
    SearchMatch(SearchMatchField),
    RelatedEntry(RelatedEntryField),
    Redirect(RedirectField),
    /// 回答（`YomiAnswer`）と、ストリーミングの最終判定（`YomiAnswerFinal`）。
    Answer(AnswerField),
    AnswerSource(AnswerSourceField),
    AnswerVerdict(AnswerVerdictField),
    AnswerDeltaText,
}

/// Subscription のフィールド。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionResolve {
    AnswerStream,
}

/// ルートのフィールド。
#[derive(Debug, Clone, Copy)]
pub enum QueryField<'a> {
    Redirects,
    CorrectionsFeed,
    AiCatalog,
    AiMarkdownByUrl,
    AiTrainingOptOuts,
    Sitemap,
    SigningKeys,
    Search,
    Answer,
    /// IDで1件。
    Single(&'a ContentType),
    /// スラッグで1件。
    BySlug(&'a ContentType),
    /// 一覧。`spec` が None なら、絞り込みと並べ替えの引数を置いていない（入力の型の名前がぶつかるとき）。
    List {
        content_type: &'a ContentType,
        spec: Option<&'a ListSpec>,
    },
}

/// 記事の型の、CMSが決めるフィールド。
#[derive(Debug, Clone, Copy)]
pub enum EntryField<'a> {
    Id,
    Locale,
    Url,
    PublishedAt,
    FirstPublishedAt,
    TranslationGroupId,
    Alternates,
    RelatedEntries,
    Corrections,
    DeletedAnchors,
    LastVerifiedAt(&'a ContentType),
    ReviewDueAt(&'a ContentType),
    ReviewExpired(&'a ContentType),
    AiMarkdown,
    ReadingTime(&'a ContentType),
    AiTrainingOptOut,
    /// 公開版の署名（M5）。
    VersionSignature,
    /// 本文のフィールドを変換したもの（`<名前>Html`・`<名前>Markdown`）。
    Rendered {
        field: &'a str,
        rendering: Rendering,
    },
}

/// 本文のフィールドの変換の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rendering {
    Html,
    Markdown,
}

/// テンプレートのフィールドの値を持つもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    Entry,
    GroupItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlternateField {
    Id,
    Locale,
    Url,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageField {
    Url,
    Widths,
    Width,
    Height,
    Alt,
    Decorative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrectionField {
    CorrectedAt,
    Description,
    Sections,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletedAnchorField {
    Anchor,
    DeletedAt,
    Description,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrectionFeedItemField {
    EntryId,
    ContentType,
    Url,
    Title,
    CorrectedAt,
    Description,
    Sections,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiCatalogItemField {
    EntryId,
    ContentType,
    Url,
    Title,
    Locale,
    UpdatedAt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SitemapEntryField {
    EntryId,
    ContentType,
    Locale,
    Url,
    LastModified,
    Alternates,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigningKeyField {
    KeyId,
    Algorithm,
    PublicKey,
    CreatedAt,
    RetiredAt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionSignatureField {
    KeyId,
    Value,
    Content,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchResultField {
    Hits,
    VectorSearch,
    KeywordSearch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchHitField {
    EntryId,
    Locale,
    Url,
    Anchor,
    Breadcrumb,
    Excerpt,
    Matches,
    Score,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMatchField {
    Start,
    Length,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelatedEntryField {
    Id,
    ContentType,
    Locale,
    Url,
    Title,
    Pinned,
    Score,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectField {
    From,
    To,
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerField {
    Status,
    Text,
    Truncated,
    Cached,
    Sources,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerSourceField {
    Citation,
    EntryId,
    Locale,
    Url,
    Anchor,
    Breadcrumb,
    VersionId,
    LastReviewedAt,
    ReviewExpired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerVerdictField {
    Answerable,
    Sources,
}
