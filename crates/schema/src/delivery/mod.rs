//! 配信APIの GraphQL のスキーマの形（動的スキーマ。02-schema-and-delivery-api.md、Q55, Q130）。
//!
//! - マニフェストから、型・フィールド・引数・説明を組み立てる。値を返す処理（リゾルバー）は [`Resolvers`] から受け取る
//!   （サーバーは DB を読むもの、SDL の書き出しは何も返さない [`NoResolvers`]。2026-11-30）。
//! - 本番では、イントロスペクションを無効にする（INV-GQL-04）。深さと複雑さに上限を設ける（INV-GQL-06）。
//! - 一覧の絞り込みと並べ替えは、条件は5つ・キーは1つまで（INV-FLD-04、[`list_filter`]）。
//! - `devNote` はどこにも出さない（Q51）。

mod answer;
mod entry;
pub mod enums;
pub mod limits;
pub mod list_filter;
#[cfg(test)]
mod manual;
pub mod resolve;
mod sdl;
mod values;

use std::collections::HashSet;

use async_graphql::dynamic::{
    Field, InputValue, Object, Scalar, Schema, SchemaError, Subscription, Type, TypeRef,
};

pub use resolve::{NoResolvers, Resolvers};

use crate::manifest::{ContentType, Manifest};
use crate::names::{
    self, AFTER_ARG, AI_CATALOG_FIELD, AI_CATALOG_ITEM_TYPE, AI_MARKDOWN_BY_URL_FIELD,
    AI_TRAINING_OPT_OUTS_FIELD, CORRECTION_FEED_ITEM_TYPE, CORRECTIONS_FIELD, FIRST_ARG, ID_ARG,
    JSON_SCALAR, LIMIT_ARG, LOCALE_ARG, MODE_ARG, OFFSET_ARG, QUERY_TYPE, REDIRECT_TYPE,
    REDIRECTS_FIELD, SEARCH_FIELD, SEARCH_MODE_TYPE, SEARCH_RESULT_TYPE, SIGNING_KEY_TYPE,
    SIGNING_KEYS_FIELD, SITEMAP_ENTRY_TYPE, SITEMAP_FIELD, SLUG_ARG, TEXT_ARG, URL_ARG,
};
use limits::{SEARCH_MAX_FIRST, SITEMAP_LIMIT};
use list_filter::{ListSpec, ORDER_BY_ARG, WHERE_ARG};
use resolve::{QueryField as Q, Resolve};
use values::{field, id_nn, string, string_nn, strings_nn};

/// 深さと複雑さの上限。
#[derive(Debug, Clone, Copy)]
pub struct QueryLimits {
    pub depth: usize,
    pub complexity: usize,
}

/// ロケールと、件数・開始位置の引数（訂正フィード・目録）。
fn paged(field: Field) -> Field {
    field
        .argument(InputValue::new(LOCALE_ARG, string_nn()))
        .argument(InputValue::new(LIMIT_ARG, TypeRef::named(TypeRef::INT)))
        .argument(InputValue::new(OFFSET_ARG, TypeRef::named(TypeRef::INT)))
}

/// CMSが置くルートのフィールド（コンテンツタイプによらないもの）。
fn cms_root_fields(r: &dyn Resolvers, query: Object) -> Object {
    let q = |name, ty, which| field(r, name, ty, Resolve::Query(which));
    query
        // リダイレクト一覧（Q40、INV-RED-01, 02）
        .field(
            q(REDIRECTS_FIELD, TypeRef::named_nn_list_nn(REDIRECT_TYPE), Q::Redirects)
                .description("Redirects from old public URLs, resolved to the current URL (no chains)."),
        )
        // 訂正フィード（INV-COR-03）
        .field(
            paged(q(
                CORRECTIONS_FIELD,
                TypeRef::named_nn_list_nn(CORRECTION_FEED_ITEM_TYPE),
                Q::CorrectionsFeed,
            ))
            .description("Corrections of published entries in the locale, newest first."),
        )
        // AI向けの目録（INV-AIX-01）
        .field(
            paged(q(
                AI_CATALOG_FIELD,
                TypeRef::named_nn_list_nn(AI_CATALOG_ITEM_TYPE),
                Q::AiCatalog,
            ))
            .description(
                "Published entries offered to AI readers in the locale, most recently updated first.",
            ),
        )
        .field(
            q(AI_MARKDOWN_BY_URL_FIELD, string(), Q::AiMarkdownByUrl)
                .argument(InputValue::new(URL_ARG, string_nn()))
                .description("The Markdown version of the published entry at the public URL (null when there is none or it is not an AI material)."),
        )
        .field(
            q(
                AI_TRAINING_OPT_OUTS_FIELD,
                strings_nn(),
                Q::AiTrainingOptOuts,
            )
            .description("Public URLs of published entries that opt out of use for AI training."),
        )
        // サイト内検索（M3、08-search-and-related.md）
        .field(
            q(SEARCH_FIELD, TypeRef::named_nn(SEARCH_RESULT_TYPE), Q::Search)
                .argument(InputValue::new(TEXT_ARG, string_nn()))
                .argument(InputValue::new(LOCALE_ARG, string_nn()))
                .argument(InputValue::new(FIRST_ARG, TypeRef::named(TypeRef::INT)))
                .argument(InputValue::new(MODE_ARG, TypeRef::named(SEARCH_MODE_TYPE)))
                .description(
                    format!("Search published entries in the locale by meaning and keywords. At most {SEARCH_MAX_FIRST} results, one per entry, best match first."),
                ),
        )
}

/// サイトマップを作るための一覧（INV-PUB-08）。続きは、前の回の最後の記事の ID を `after` に渡して取る。
fn sitemap_field(r: &dyn Resolvers) -> Field {
    field(
        r,
        SITEMAP_FIELD,
        TypeRef::named_nn_list_nn(SITEMAP_ENTRY_TYPE),
        Resolve::Query(Q::Sitemap),
    )
    .argument(InputValue::new(LIMIT_ARG, TypeRef::named(TypeRef::INT)))
    .argument(InputValue::new(AFTER_ARG, TypeRef::named(TypeRef::ID)))
    .description(format!("Published entries of all locales for building a sitemap, ordered by entry ID. At most {SITEMAP_LIMIT} at a time; pass the last `entryId` as `after` to get the next ones."))
}

/// 公開版の署名の公開鍵の一覧（INV-SIG-01, 03）。使い終えた鍵も、使い終えた日時とともに返す。
fn signing_keys_field(r: &dyn Resolvers) -> Field {
    field(
        r,
        SIGNING_KEYS_FIELD,
        TypeRef::named_nn_list_nn(SIGNING_KEY_TYPE),
        Resolve::Query(Q::SigningKeys),
    )
    .description("Public keys of the workspace for verifying version signatures, oldest first, including retired ones.")
}

/// コンテンツタイプのルートのフィールド（1件・スラッグで1件・一覧）。
/// `spec` があれば、一覧に絞り込みと並べ替えの引数を置く（入力の型は [`build`] が登録する）。
fn content_type_root_fields(
    r: &dyn Resolvers,
    query: Object,
    ct: &ContentType,
    spec: Option<&ListSpec>,
) -> Object {
    let ty = names::type_name(&ct.name);
    let q = |name: &str, ty, which| field(r, name, ty, Resolve::Query(which));
    let single = q(&names::single(&ct.name), TypeRef::named(&ty), Q::Single(ct))
        .argument(InputValue::new(ID_ARG, id_nn()))
        .argument(InputValue::new(LOCALE_ARG, string()));
    let by_slug = q(
        &names::by_slug(&ct.name),
        TypeRef::named(&ty),
        Q::BySlug(ct),
    )
    .argument(InputValue::new(SLUG_ARG, string_nn()))
    .argument(InputValue::new(LOCALE_ARG, string_nn()));
    let mut list = paged(q(
        &names::list(&ct.name),
        TypeRef::named_nn_list_nn(&ty),
        Q::List {
            content_type: ct,
            spec,
        },
    ));
    if let Some(spec) = spec {
        if spec.filterable() {
            list = list.argument(InputValue::new(
                WHERE_ARG,
                TypeRef::named(names::where_type(&ct.name)),
            ));
        }
        list = list.argument(InputValue::new(
            ORDER_BY_ARG,
            TypeRef::named(names::order_by_type(&ct.name)),
        ));
    }
    query.field(single).field(by_slug).field(list)
}

/// 一覧の絞り込みと並べ替え（M5）。今は入力の型の名前がぶつかるテンプレートをデプロイの時点で止めるが、それより前に
/// 適用されたテンプレートでぶつかれば、そのコンテンツタイプの一覧には置かない（配信を止めない）。
fn list_specs(manifest: &Manifest) -> Vec<Option<ListSpec>> {
    let entry_types: HashSet<String> = manifest
        .content_types
        .iter()
        .map(|ct| names::type_name(&ct.name))
        .collect();
    manifest
        .content_types
        .iter()
        .map(|ct| {
            let free = !entry_types.contains(&names::where_type(&ct.name))
                && !entry_types.contains(&names::order_by_type(&ct.name));
            free.then(|| ListSpec::of(ct))
        })
        .collect()
}

/// 後から加えたルートのフィールド（回答API、サイトマップ）を置けるか。今は名前がぶつかるテンプレートをデプロイの時点で
/// 止めるが、それより前に適用されたテンプレートが `name` を使っていれば、そのワークスペースでは置かない（配信を止めない）。
fn root_field_free(manifest: &Manifest, name: &str) -> bool {
    !manifest.content_types.iter().any(|ct| {
        [
            names::single(&ct.name),
            names::by_slug(&ct.name),
            names::list(&ct.name),
        ]
        .iter()
        .any(|n| n == name)
    })
}

/// マニフェストからスキーマを組み立てる。
pub fn build(
    manifest: &Manifest,
    r: &dyn Resolvers,
    introspection: bool,
    limits: QueryLimits,
) -> Result<Schema, SchemaError> {
    finish(schema_types(manifest, r), introspection, limits)
}

/// スキーマに登録する型（ルートの型を含む）。どこからも使われない型も含む（[`sdl`] が取り除く）。
fn schema_types(manifest: &Manifest, r: &dyn Resolvers) -> Vec<Type> {
    let mut query = cms_root_fields(r, Object::new(QUERY_TYPE));
    let specs = list_specs(manifest);
    for (ct, spec) in manifest.content_types.iter().zip(&specs) {
        query = content_type_root_fields(r, query, ct, spec.as_ref());
    }
    if root_field_free(manifest, names::ANSWER_FIELD) {
        query = query.field(answer::answer_field(r));
    }
    if root_field_free(manifest, SITEMAP_FIELD) {
        query = query.field(sitemap_field(r));
    }
    if root_field_free(manifest, SIGNING_KEYS_FIELD) {
        query = query.field(signing_keys_field(r));
    }
    let subscription =
        Subscription::new(names::SUBSCRIPTION_TYPE).field(answer::answer_stream_field(r));
    let mut types: Vec<Type> = vec![
        query.into(),
        subscription.into(),
        Scalar::new(JSON_SCALAR)
            .description("A JSON value (rich text bodies as Tiptap JSON).")
            .into(),
        values::alternate_type(r).into(),
        values::image_type(r).into(),
        values::image_format_type().into(),
        values::redirect_type(r).into(),
        values::correction_type(r).into(),
        values::deleted_anchor_type(r).into(),
        values::correction_feed_item_type(r).into(),
        values::catalog_item_type(r).into(),
        values::sitemap_entry_type(r).into(),
        values::signing_key_type(r).into(),
        values::version_signature_type(r).into(),
        values::search_result_type(r).into(),
        values::search_hit_type(r).into(),
        values::search_availability_type().into(),
        values::search_mode_type().into(),
        values::search_match_type(r).into(),
        values::related_entry_type(r).into(),
    ];
    for (ct, spec) in manifest.content_types.iter().zip(&specs) {
        let mut extra = Vec::new();
        types.push(entry::entry_type(r, ct, &mut extra).into());
        types.extend(extra.into_iter().map(Type::from));
        if let Some(spec) = spec {
            if spec.filterable() {
                types.push(spec.where_type(&names::where_type(&ct.name)).into());
            }
            types.push(spec.order_by_type(&names::order_by_type(&ct.name)).into());
        }
    }
    let (filter_inputs, sort_direction) = list_filter::shared_types();
    types.extend(filter_inputs.into_iter().map(Type::from));
    types.push(sort_direction.into());
    let (answer_objects, answer_status, answer_event) = answer::types(r);
    types.extend(answer_objects.into_iter().map(Type::from));
    types.push(answer_status.into());
    types.push(answer_event.into());
    types
}

/// 型を登録してスキーマにする。
fn finish(
    types: Vec<Type>,
    introspection: bool,
    limits: QueryLimits,
) -> Result<Schema, SchemaError> {
    let mut builder = Schema::build(QUERY_TYPE, None, Some(names::SUBSCRIPTION_TYPE))
        .limit_depth(limits.depth)
        .limit_complexity(limits.complexity)
        .disable_suggestions();
    for ty in types {
        builder = builder.register(ty);
    }
    if !introspection {
        builder = builder.disable_introspection();
    }
    builder.finish()
}

/// CLI が書き出す SDL（02-schema-and-delivery-api.md「SDL の書き出し」）。
///
/// どこからも使われない型（このテンプレートにない値の型など）は、サーバーの配信APIのイントロスペクションに出ないので、
/// SDL からも除く（INV-SCH-10）。一度組み立てた SDL を読み、ルートからたどれる型だけで組み立て直す。
pub fn sdl(manifest: &Manifest) -> Result<String, SchemaError> {
    let full = build(manifest, &NoResolvers, true, sdl::LIMITS)?.sdl();
    let used = sdl::reachable(&full, &[QUERY_TYPE, names::SUBSCRIPTION_TYPE])?;
    let mut types = schema_types(manifest, &NoResolvers);
    types.retain(|ty| used.contains(sdl::type_name(ty)));
    Ok(finish(types, true, sdl::LIMITS)?.sdl())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::sample;

    const LIMITS: QueryLimits = QueryLimits {
        depth: 10,
        complexity: 1000,
    };

    #[test]
    fn the_shape_builds_without_resolvers() {
        let schema = build(&sample(), &NoResolvers, true, LIMITS).expect("schema builds");
        let sdl = schema.sdl();
        assert!(sdl.contains("type Query"));
        assert!(sdl.contains("answerStream("));
        assert!(sdl.contains("sitemap(limit: Int, after: ID): [YomiSitemapEntry!]!"));
        assert!(sdl.contains("signingKeys: [YomiSigningKey!]!"));
        assert!(sdl.contains("versionSignature: YomiVersionSignature"));
    }

    /// サイトマップを加える前に `sitemap` という名前のコンテンツタイプを適用していても、配信を止めない。
    #[test]
    fn a_content_type_named_like_a_later_root_field_keeps_its_queries() {
        let mut m = sample();
        let mut named = m.content_types[0].clone();
        named.name = "sitemap".into();
        m.content_types.push(named);
        let sdl = build(&m, &NoResolvers, true, LIMITS)
            .expect("schema builds")
            .sdl();
        assert!(sdl.contains("sitemap(id: ID!, locale: String): Sitemap"));
        assert!(!sdl.contains("[YomiSitemapEntry!]!"));
        assert!(!names::problems(&m).is_empty(), "新しいデプロイでは止める");
    }
}
