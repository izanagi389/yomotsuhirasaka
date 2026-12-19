//! 記事の型と、テンプレートのフィールド（02-schema-and-delivery-api.md「フィールドの型」）の形。
//!
//! - 選択肢・日付・日時は String（複数を選べる選択肢は [String!]!）で返す（2026-11-25、Q14）。
//! - グループの各件は、固定のID（`id`）と中のフィールドを持つ型 `<コンテンツタイプの型><フィールド>Item` で返す（Q10、Q16）。
//! - 本文のフィールドには、変換したもの（`<名前>Html`・`<名前>Markdown`）を並べる。フィールドの名前は英小文字・数字・`_`
//!   だけなので、大文字を含むこの名前が他のフィールドとぶつかることはない。

use async_graphql::dynamic::{Field, InputValue, Object, TypeRef};

use super::limits::{RELATED_DEFAULT_FIRST, RELATED_MAX_FIRST};
use super::resolve::{EntryField as E, Holder, Rendering, Resolve, Resolvers};
use super::values::{field, id_nn, string, string_nn, strings_nn};
use crate::manifest::{ContentType, Field as TemplateField, FieldType, GROUP_ITEM_ID_KEY};
use crate::names::{
    self, AI_MARKDOWN_FIELD, ALTERNATE_TYPE, CORRECTION_TYPE, CORRECTIONS_FIELD,
    DELETED_ANCHOR_TYPE, FIRST_ARG, IMAGE_TYPE, JSON_SCALAR, RELATED_ENTRIES_FIELD,
    RELATED_ENTRY_TYPE, VERSION_SIGNATURE_FIELD, VERSION_SIGNATURE_TYPE,
};

/// 記事の型と、その中のグループの各件の型（`extra` に足す）。
pub(super) fn entry_type(r: &dyn Resolvers, ct: &ContentType, extra: &mut Vec<Object>) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::Entry(which));
    let mut obj = Object::new(names::type_name(&ct.name))
        // 記事の型に共通の、CMSが決めるフィールド
        .field(f("id", id_nn(), E::Id))
        .field(f("locale", string_nn(), E::Locale))
        .field(f("url", string_nn(), E::Url))
        .field(f("publishedAt", string_nn(), E::PublishedAt))
        .field(f("firstPublishedAt", string_nn(), E::FirstPublishedAt))
        .field(f(
            "translationGroupId",
            id_nn(),
            E::TranslationGroupId,
        ))
        // 関連記事（M3、08-search-and-related.md「関連記事」）
        .field(
            f(
                RELATED_ENTRIES_FIELD,
                TypeRef::named_nn_list_nn(RELATED_ENTRY_TYPE),
                E::RelatedEntries,
            )
            .argument(InputValue::new(FIRST_ARG, TypeRef::named(TypeRef::INT)))
            .description(format!("Related entries of the same content type and locale (default {RELATED_DEFAULT_FIRST}, at most {RELATED_MAX_FIRST}). Unpublished and deleted entries are never included.")),
        );
    obj = correction_fields(r, obj, ct);
    // 公開版の署名（M5、06-corrections-and-freshness.md「改ざんの検知」）
    obj = obj.field(
        f(
            VERSION_SIGNATURE_FIELD,
            TypeRef::named(VERSION_SIGNATURE_TYPE),
            E::VersionSignature,
        )
        .description("The signature of the published version. Null for previews, erased versions and versions not signed yet."),
    );
    obj = ai_fields(r, obj, ct);
    if let Some(d) = &ct.description {
        obj = obj.description(d.clone());
    }
    obj = obj.field(f(
        "alternates",
        TypeRef::named_nn_list_nn(ALTERNATE_TYPE),
        E::Alternates,
    ));
    for tf in &ct.fields {
        obj = obj.field(template_field(r, Holder::Entry, &ct.name, tf, extra));
        if tf.kind == FieldType::Richtext {
            obj = obj
                .field(rendered_field(r, &tf.name, Rendering::Html))
                .field(rendered_field(r, &tf.name, Rendering::Markdown));
        }
    }
    obj
}

/// 記事の訂正履歴・削除済みアンカー・鮮度（06-corrections-and-freshness.md）。
/// 鮮度は最終確認日と期限だけで、確認者とメモは出さない（INV-FRS-01）。
fn correction_fields(r: &dyn Resolvers, obj: Object, ct: &ContentType) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::Entry(which));
    obj.field(
        f(
            CORRECTIONS_FIELD,
            TypeRef::named_nn_list_nn(CORRECTION_TYPE),
            E::Corrections,
        )
        .description("Versions published as corrections, oldest first."),
    )
    .field(
        f(
            "deletedAnchors",
            TypeRef::named_nn_list_nn(DELETED_ANCHOR_TYPE),
            E::DeletedAnchors,
        )
        .description("Anchor IDs removed from the entry, so that old links can show a notice."),
    )
    .field(
        f("lastVerifiedAt", string(), E::LastVerifiedAt(ct))
            .description("When the content was last verified (or first published)."),
    )
    .field(f("reviewDueAt", string(), E::ReviewDueAt(ct)).description(
        "When the content should be verified again. Null when it has no review deadline.",
    ))
    .field(f(
        "reviewExpired",
        TypeRef::named_nn(TypeRef::BOOLEAN),
        E::ReviewExpired(ct),
    ))
}

/// AI向けの素材（07-ai-delivery.md）: Markdown版、読了時間、学習への利用の拒否。
fn ai_fields(r: &dyn Resolvers, obj: Object, ct: &ContentType) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::Entry(which));
    obj.field(
        f(AI_MARKDOWN_FIELD, string(), E::AiMarkdown).description(
            "The entry as Markdown for AI readers (null when the entry is not an AI material).",
        ),
    )
    .field(
        f("readingTime", TypeRef::named_nn(TypeRef::INT), E::ReadingTime(ct))
            .description("Estimated reading time in minutes (at least 1)."),
    )
    .field(
        f("aiTrainingOptOut", TypeRef::named_nn(TypeRef::BOOLEAN), E::AiTrainingOptOut)
            .description("Whether the entry opts out of use for AI training (a signal to crawlers, not an enforcement)."),
    )
}

/// 本文のフィールドを変換したもの（`<名前>Html`・`<名前>Markdown`）。
fn rendered_field(r: &dyn Resolvers, name: &str, rendering: Rendering) -> Field {
    let (suffix, description) = match rendering {
        Rendering::Html => ("Html", "The rich text field converted to HTML (sanitized)."),
        Rendering::Markdown => ("Markdown", "The rich text field converted to Markdown."),
    };
    field(
        r,
        &format!("{name}{suffix}"),
        string(),
        Resolve::Entry(E::Rendered {
            field: name,
            rendering,
        }),
    )
    .description(description)
}

/// テンプレートのフィールドの GraphQL のフィールド。
/// グループなら、その各件の型も `extra` に足す（型の名前は `<コンテンツタイプの型><フィールド>Item`）。
fn template_field(
    r: &dyn Resolvers,
    holder: Holder,
    content_type: &str,
    f: &TemplateField,
    extra: &mut Vec<Object>,
) -> Field {
    let ty = match f.kind {
        FieldType::Select if f.multiple => strings_nn(),
        FieldType::Text
        | FieldType::Slug
        | FieldType::Date
        | FieldType::Datetime
        | FieldType::Select => string(),
        FieldType::Number if f.integer => TypeRef::named(TypeRef::INT),
        FieldType::Number => TypeRef::named(TypeRef::FLOAT),
        FieldType::Boolean => TypeRef::named(TypeRef::BOOLEAN),
        FieldType::Image => TypeRef::named(IMAGE_TYPE),
        FieldType::Reference => {
            let target = names::type_name(f.reference_to.as_deref().unwrap_or_default());
            if f.multiple {
                TypeRef::named_nn_list_nn(target)
            } else {
                TypeRef::named(target)
            }
        }
        FieldType::Group => {
            let item_type = group_item_type(r, content_type, f, extra);
            TypeRef::named_nn_list_nn(item_type)
        }
        FieldType::Richtext => TypeRef::named(JSON_SCALAR),
    };
    let out = field(r, &f.name, ty, Resolve::Template { holder, field: f });
    match &f.description {
        Some(d) => out.description(d.clone()),
        None => out,
    }
}

/// グループの各件の型を `extra` に足し、その名前を返す。
fn group_item_type(
    r: &dyn Resolvers,
    content_type: &str,
    f: &TemplateField,
    extra: &mut Vec<Object>,
) -> String {
    let item_type = names::group_item_type(content_type, &f.name);
    let mut obj = Object::new(&item_type)
        .description(format!(
            "An item of the group field `{}`. `id` stays the same when items are edited or reordered.",
            f.name
        ))
        .field(field(
            r,
            GROUP_ITEM_ID_KEY,
            id_nn(),
            Resolve::GroupItemId,
        ));
    for inner in &f.fields {
        obj = obj.field(template_field(
            r,
            Holder::GroupItem,
            content_type,
            inner,
            extra,
        ));
    }
    extra.push(obj);
    item_type
}
