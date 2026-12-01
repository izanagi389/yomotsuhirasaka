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
mod values;

use std::collections::HashSet;

use async_graphql::dynamic::{
    Field, InputValue, Object, Scalar, Schema, SchemaError, Subscription, TypeRef,
};

pub use resolve::{NoResolvers, Resolvers};

use crate::manifest::{ContentType, Manifest};
use crate::names::{
    self, AI_CATALOG_FIELD, AI_CATALOG_ITEM_TYPE, AI_MARKDOWN_BY_URL_FIELD,
    AI_TRAINING_OPT_OUTS_FIELD, CORRECTION_FEED_ITEM_TYPE, CORRECTIONS_FIELD, FIRST_ARG, ID_ARG,
    JSON_SCALAR, LIMIT_ARG, LOCALE_ARG, MODE_ARG, OFFSET_ARG, QUERY_TYPE, REDIRECT_TYPE,
    REDIRECTS_FIELD, SEARCH_FIELD, SEARCH_MODE_TYPE, SEARCH_RESULT_TYPE, SLUG_ARG, TEXT_ARG,
    URL_ARG,
};
use limits::SEARCH_MAX_FIRST;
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

/// 回答API（M4）を置けるか。今は名前がぶつかるテンプレートをデプロイの時点で止めるが、それより前に適用された
/// テンプレートが `answer` という名前を使っていれば、そのワークスペースでは置かない（配信を止めない）。
fn answer_free(manifest: &Manifest) -> bool {
    !manifest.content_types.iter().any(|ct| {
        [
            names::single(&ct.name),
            names::by_slug(&ct.name),
            names::list(&ct.name),
        ]
        .iter()
        .any(|n| n == names::ANSWER_FIELD)
    })
}

/// マニフェストからスキーマを組み立てる。
pub fn build(
    manifest: &Manifest,
    r: &dyn Resolvers,
    introspection: bool,
    limits: QueryLimits,
) -> Result<Schema, SchemaError> {
    let mut query = cms_root_fields(r, Object::new(QUERY_TYPE));
    let specs = list_specs(manifest);
    for (ct, spec) in manifest.content_types.iter().zip(&specs) {
        query = content_type_root_fields(r, query, ct, spec.as_ref());
    }
    if answer_free(manifest) {
        query = query.field(answer::answer_field(r));
    }
    let subscription =
        Subscription::new(names::SUBSCRIPTION_TYPE).field(answer::answer_stream_field(r));
    let mut builder = Schema::build(QUERY_TYPE, None, Some(names::SUBSCRIPTION_TYPE))
        .register(
            Scalar::new(JSON_SCALAR).description("A JSON value (rich text bodies as Tiptap JSON)."),
        )
        .register(values::alternate_type(r))
        .register(values::image_type(r))
        .register(values::redirect_type(r))
        .register(values::correction_type(r))
        .register(values::deleted_anchor_type(r))
        .register(values::correction_feed_item_type(r))
        .register(values::catalog_item_type(r))
        .register(values::search_result_type(r))
        .register(values::search_hit_type(r))
        .register(values::search_availability_type())
        .register(values::search_mode_type())
        .register(values::search_match_type(r))
        .register(values::related_entry_type(r))
        .register(subscription)
        .limit_depth(limits.depth)
        .limit_complexity(limits.complexity)
        .disable_suggestions();
    for (ct, spec) in manifest.content_types.iter().zip(&specs) {
        let mut extra = Vec::new();
        builder = builder.register(entry::entry_type(r, ct, &mut extra));
        for item_type in extra {
            builder = builder.register(item_type);
        }
        if let Some(spec) = spec {
            if spec.filterable() {
                builder = builder.register(spec.where_type(&names::where_type(&ct.name)));
            }
            builder = builder.register(spec.order_by_type(&names::order_by_type(&ct.name)));
        }
    }
    let (filter_inputs, sort_direction) = list_filter::shared_types();
    for input in filter_inputs {
        builder = builder.register(input);
    }
    builder = builder.register(sort_direction);
    let (answer_objects, answer_status, answer_event) = answer::types(r);
    for o in answer_objects {
        builder = builder.register(o);
    }
    builder = builder.register(answer_status).register(answer_event);
    if !introspection {
        builder = builder.disable_introspection();
    }
    builder = builder.register(query);
    builder.finish()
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
    }
}
