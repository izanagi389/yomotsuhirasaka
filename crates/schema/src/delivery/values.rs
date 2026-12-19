//! CMSが決める値の型（画像・訂正・検索・関連記事・リダイレクト・目録・サイトマップ）の形。

use async_graphql::dynamic::{Enum, EnumItem, Field, InputValue, Object, TypeRef};

use super::enums::{Availability, ImageFormat, SearchMode};
use super::resolve::{
    AiCatalogItemField as Ai, AlternateField as Alt, CorrectionFeedItemField as Feed,
    CorrectionField as Cor, DeletedAnchorField as Del, ImageField as Img, RedirectField as Red,
    RelatedEntryField as Rel, Resolve, Resolvers, SearchHitField as Hit, SearchMatchField as Match,
    SearchResultField as Res, SigningKeyField as Key, SitemapEntryField as Map,
    VersionSignatureField as Sig,
};
use crate::names::{
    AI_CATALOG_ITEM_TYPE, ALTERNATE_TYPE, CORRECTION_FEED_ITEM_TYPE, CORRECTION_TYPE,
    DELETED_ANCHOR_TYPE, FORMAT_ARG, IMAGE_FORMAT_TYPE, IMAGE_TYPE, REDIRECT_TYPE,
    RELATED_ENTRY_TYPE, SEARCH_AVAILABILITY_TYPE, SEARCH_HIT_TYPE, SEARCH_MATCH_TYPE,
    SEARCH_MODE_TYPE, SEARCH_RESULT_TYPE, SIGNING_KEY_TYPE, SITEMAP_ENTRY_TYPE,
    VERSION_SIGNATURE_TYPE, WIDTH_ARG,
};

/// 一覧から当てたリゾルバーを持つフィールド。
pub(super) fn field(r: &dyn Resolvers, name: &str, ty: TypeRef, which: Resolve<'_>) -> Field {
    Field::new(name, ty, r.field(which))
}

pub(super) fn string() -> TypeRef {
    TypeRef::named(TypeRef::STRING)
}
pub(super) fn string_nn() -> TypeRef {
    TypeRef::named_nn(TypeRef::STRING)
}
pub(super) fn strings_nn() -> TypeRef {
    TypeRef::named_nn_list_nn(TypeRef::STRING)
}
pub(super) fn id_nn() -> TypeRef {
    TypeRef::named_nn(TypeRef::ID)
}

/// 値の名前の一覧から、GraphQL の列挙型を作る（Rust の列挙型の `ALL` と `name()` から）。
pub(super) fn enum_type(name: &str, items: impl IntoIterator<Item = &'static str>) -> Enum {
    items
        .into_iter()
        .fold(Enum::new(name), |e, item| e.item(EnumItem::new(item)))
}

pub(super) fn alternate_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::Alternate(which));
    Object::new(ALTERNATE_TYPE)
        .description("A published entry of the same translation group in another locale.")
        .field(f("id", id_nn(), Alt::Id))
        .field(f("locale", string_nn(), Alt::Locale))
        .field(f("url", string_nn(), Alt::Url))
}

/// 画像のフィールドの型（M5）。メディアが削除されていれば、フィールドは null になる（INV-IMG-02）。
pub(super) fn image_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::Image(which));
    Object::new(IMAGE_TYPE)
        .description("An image of an image field. The field is null when the media was deleted.")
        .field(
            f("url", string_nn(), Img::Url)
                .description(
                    "The image URL. With `width` (one of the server's transform widths), a resized \
                     image; it is never larger than the original. `format` needs `width`.",
                )
                .argument(InputValue::new(WIDTH_ARG, TypeRef::named(TypeRef::INT)))
                .argument(InputValue::new(
                    FORMAT_ARG,
                    TypeRef::named(IMAGE_FORMAT_TYPE),
                )),
        )
        .field(
            f(
                "widths",
                TypeRef::named_nn_list_nn(TypeRef::INT),
                Img::Widths,
            )
            .description(
                "The transform widths not larger than this image, for `url(width:)` and `srcset`.",
            ),
        )
        .field(f("width", TypeRef::named_nn(TypeRef::INT), Img::Width))
        .field(f("height", TypeRef::named_nn(TypeRef::INT), Img::Height))
        .field(f("alt", string(), Img::Alt))
        .field(f(
            "decorative",
            TypeRef::named_nn(TypeRef::BOOLEAN),
            Img::Decorative,
        ))
}

/// 訂正履歴の1件の型（Q63）。説明の編集履歴と編集日時は出さない（INV-COR-04）。
pub(super) fn correction_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::Correction(which));
    Object::new(CORRECTION_TYPE)
        .description(
            "A version published as a correction. `sections` are the anchor IDs it affected.",
        )
        .field(f("correctedAt", string_nn(), Cor::CorrectedAt))
        .field(f("description", string(), Cor::Description))
        .field(f("sections", strings_nn(), Cor::Sections))
}

/// 削除済みアンカーの1件の型。消えたセクションの本文は持たない（INV-COR-02）。
pub(super) fn deleted_anchor_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::DeletedAnchor(which));
    Object::new(DELETED_ANCHOR_TYPE)
        .description("An anchor ID that no longer exists in the current version. `description` is set when it was removed by a correction.")
        .field(f("anchor", string_nn(), Del::Anchor))
        .field(f("deletedAt", string_nn(), Del::DeletedAt))
        .field(f("description", string(), Del::Description))
}

/// 訂正フィードの1件の型（INV-COR-03）。
pub(super) fn correction_feed_item_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::CorrectionFeedItem(which));
    Object::new(CORRECTION_FEED_ITEM_TYPE)
        .description("A correction of a published entry, newest first.")
        .field(f("entryId", id_nn(), Feed::EntryId))
        .field(f("contentType", string_nn(), Feed::ContentType))
        .field(f("url", string_nn(), Feed::Url))
        .field(f("title", string(), Feed::Title))
        .field(f("correctedAt", string_nn(), Feed::CorrectedAt))
        .field(f("description", string(), Feed::Description))
        .field(f("sections", strings_nn(), Feed::Sections))
}

/// 目録の1件の型。
pub(super) fn catalog_item_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::AiCatalogItem(which));
    Object::new(AI_CATALOG_ITEM_TYPE)
        .description("A published entry offered to AI readers.")
        .field(f("entryId", id_nn(), Ai::EntryId))
        .field(f("contentType", string_nn(), Ai::ContentType))
        .field(f("url", string_nn(), Ai::Url))
        .field(f("title", string(), Ai::Title))
        .field(f("locale", string_nn(), Ai::Locale))
        .field(f("updatedAt", string_nn(), Ai::UpdatedAt))
}

/// サイトマップの一覧の1件の型。
pub(super) fn sitemap_entry_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::SitemapEntry(which));
    Object::new(SITEMAP_ENTRY_TYPE)
        .description("A published entry for building a sitemap.")
        .field(f("entryId", id_nn(), Map::EntryId))
        .field(f("contentType", string_nn(), Map::ContentType))
        .field(f("locale", string_nn(), Map::Locale))
        .field(f("url", string_nn(), Map::Url))
        .field(
            f("lastModified", string_nn(), Map::LastModified)
                .description("When the current version was published, including as a correction."),
        )
        .field(
            f(
                "alternates",
                TypeRef::named_nn_list_nn(ALTERNATE_TYPE),
                Map::Alternates,
            )
            .description(
                "The published entries of the same translation group in the other locales.",
            ),
        )
}

/// 公開版の署名の公開鍵の型（06-corrections-and-freshness.md「改ざんの検知」）。
pub(super) fn signing_key_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::SigningKey(which));
    Object::new(SIGNING_KEY_TYPE)
        .description("A public key of the workspace for verifying version signatures.")
        .field(f("keyId", id_nn(), Key::KeyId))
        .field(f("algorithm", string_nn(), Key::Algorithm).description("Always `Ed25519`."))
        .field(
            f("publicKey", string_nn(), Key::PublicKey)
                .description("The raw 32-byte public key, Base64 encoded."),
        )
        .field(f("createdAt", string_nn(), Key::CreatedAt))
        .field(f("retiredAt", string(), Key::RetiredAt).description(
            "When the key stopped being used for new signatures. Null for the key in use.",
        ))
}

/// 公開版の署名の型。
pub(super) fn version_signature_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::VersionSignature(which));
    Object::new(VERSION_SIGNATURE_TYPE)
        .description("The signature made when the version was published. It shows the content is what the CMS published, not that the content is correct.")
        .field(f("keyId", id_nn(), Sig::KeyId))
        .field(
            f("value", string_nn(), Sig::Value)
                .description("The 64-byte Ed25519 signature of `content` (UTF-8), Base64 encoded."),
        )
        .field(f("content", string_nn(), Sig::Content).description(
            "The signed JSON text. Compare its values with the delivered values.",
        ))
}

/// サイト内検索の結果の型。
pub(super) fn search_result_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::SearchResult(which));
    Object::new(SEARCH_RESULT_TYPE)
        .description("Site search results. Entries come from the searchable fields of published entries only.")
        .field(f("hits", TypeRef::named_nn_list_nn(SEARCH_HIT_TYPE), Res::Hits))
        .field(
            f("vectorSearch", TypeRef::named_nn(SEARCH_AVAILABILITY_TYPE), Res::VectorSearch)
                .description("Whether vector (semantic) search could run (BUDGET_EXHAUSTED when the embedding budget is used up)."),
        )
        .field(
            f("keywordSearch", TypeRef::named_nn(SEARCH_AVAILABILITY_TYPE), Res::KeywordSearch)
                .description("Whether keyword search is available (DISABLED without the Japanese full-text extension)."),
        )
}

/// 抜粋の中で、検索語と一致した箇所。
pub(super) fn search_match_type(r: &dyn Resolvers) -> Object {
    let f = |name, which| {
        field(
            r,
            name,
            TypeRef::named_nn(TypeRef::INT),
            Resolve::SearchMatch(which),
        )
    };
    Object::new(SEARCH_MATCH_TYPE)
        .description("A part of the excerpt that matches a keyword. Offsets and lengths are in UTF-16 code units, like JavaScript strings.")
        .field(f("start", Match::Start))
        .field(f("length", Match::Length))
}

/// サイト内検索の1件（1つの記事から、いちばん似たチャンク）。
pub(super) fn search_hit_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::SearchHit(which));
    Object::new(SEARCH_HIT_TYPE)
        .description("The best matching section of one entry.")
        .field(f("entryId", id_nn(), Hit::EntryId))
        .field(f("locale", string_nn(), Hit::Locale))
        .field(
            f("url", string(), Hit::Url)
                .description("The entry's public URL, without the anchor. Link to `url#anchor` for the section."),
        )
        .field(f("anchor", string(), Hit::Anchor))
        .field(f("breadcrumb", strings_nn(), Hit::Breadcrumb))
        .field(f("excerpt", string_nn(), Hit::Excerpt))
        .field(
            f("matches", TypeRef::named_nn_list_nn(SEARCH_MATCH_TYPE), Hit::Matches)
                .description("Where the excerpt matches the keywords (empty when the entry was found by vector search only)."),
        )
        .field(
            f("score", TypeRef::named_nn(TypeRef::FLOAT), Hit::Score).description(
                "For ordering within one response only: the RRF score (HYBRID), cosine similarity (VECTOR) or keyword similarity (KEYWORD).",
            ),
        )
}

pub(super) fn search_availability_type() -> Enum {
    enum_type(
        SEARCH_AVAILABILITY_TYPE,
        Availability::ALL.into_iter().map(Availability::name),
    )
}

pub(super) fn image_format_type() -> Enum {
    enum_type(
        IMAGE_FORMAT_TYPE,
        ImageFormat::ALL.into_iter().map(ImageFormat::name),
    )
    .description("The format of a resized image: ORIGINAL keeps the uploaded format (default).")
}

pub(super) fn search_mode_type() -> Enum {
    enum_type(
        SEARCH_MODE_TYPE,
        SearchMode::ALL.into_iter().map(SearchMode::name),
    )
    .description("How to search: HYBRID mixes vector and keyword search (default).")
}

pub(super) fn related_entry_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::RelatedEntry(which));
    Object::new(RELATED_ENTRY_TYPE)
        .description("A related entry of the same content type and locale. Pinned entries come first.")
        .field(f("id", id_nn(), Rel::Id))
        .field(f("contentType", string_nn(), Rel::ContentType))
        .field(f("locale", string_nn(), Rel::Locale))
        .field(f("url", string_nn(), Rel::Url))
        .field(f("title", string(), Rel::Title))
        .field(f("pinned", TypeRef::named_nn(TypeRef::BOOLEAN), Rel::Pinned))
        .field(
            f("score", TypeRef::named_nn(TypeRef::FLOAT), Rel::Score)
                .description("Similarity after adjustments, for ordering only (0 for a pinned entry that is not a candidate)."),
        )
}

/// リダイレクト一覧の1件の型。
pub(super) fn redirect_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::Redirect(which));
    Object::new(REDIRECT_TYPE)
        .description("A redirect from an old public URL. `to` is null and `status` is 410 when the entry was deleted.")
        .field(f("from", string_nn(), Red::From))
        .field(f("to", string(), Red::To))
        .field(f("status", TypeRef::named_nn(TypeRef::INT), Red::Status))
}
