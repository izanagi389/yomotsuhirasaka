//! 回答API（M4、09-qa-chatbot.md）の形: `answer`（まとめて返す Query）・`answerStream`（判定先行のストリーミングの
//! Subscription）と、その型。

use async_graphql::dynamic::{Enum, Field, InputValue, Object, SubscriptionField, TypeRef, Union};

use super::enums::AnswerStatus;
use super::resolve::{
    AnswerField as A, AnswerSourceField as S, AnswerVerdictField as V, QueryField, Resolve,
    Resolvers, SubscriptionResolve,
};
use super::values::{enum_type, field, id_nn, string, string_nn, strings_nn};
use crate::names::{
    ANSWER_DELTA_TYPE, ANSWER_EVENT_TYPE, ANSWER_FIELD, ANSWER_FINAL_TYPE, ANSWER_SOURCE_TYPE,
    ANSWER_STATUS_TYPE, ANSWER_STREAM_FIELD, ANSWER_TYPE, ANSWER_VERDICT_TYPE, LOCALE_ARG,
    QUESTION_ARG, VISITOR_ID_ARG,
};

/// `answer` と `answerStream` の引数（同じものを置く）。
fn arguments() -> [InputValue; 3] {
    [
        InputValue::new(QUESTION_ARG, string_nn()),
        InputValue::new(LOCALE_ARG, string_nn()),
        visitor_arg(),
    ]
}

/// 訪問者の識別子の引数。回数制限は、実行の前に配信APIの入口（サーバーの `http::delivery`）で数える。
fn visitor_arg() -> InputValue {
    InputValue::new(VISITOR_ID_ARG, string()).description(
        "An opaque identifier of the visitor (hash it on your relay server), up to 128 characters. \
         Used only for per-visitor rate limits; never stored.",
    )
}

/// `answer(question, locale)`: 回答をまとめて返す。
pub(super) fn answer_field(r: &dyn Resolvers) -> Field {
    let field = field(
        r,
        ANSWER_FIELD,
        TypeRef::named_nn(ANSWER_TYPE),
        Resolve::Query(QueryField::Answer),
    )
    .description(
        "Answer a visitor's question from published entries, with sources. POST only; the API key needs the answer scope. \
         The text is Markdown: escape it before showing it.",
    );
    arguments().into_iter().fold(field, Field::argument)
}

/// `answerStream(question, locale)`: 判定 → 本文の断片 → 最終判定の順に返す。
pub(super) fn answer_stream_field(r: &dyn Resolvers) -> SubscriptionField {
    let field = SubscriptionField::new(
        ANSWER_STREAM_FIELD,
        TypeRef::named_nn(ANSWER_EVENT_TYPE),
        r.subscription(SubscriptionResolve::AnswerStream),
    )
    .description(
        "Answer a visitor's question as a stream: a verdict first, then text deltas (only when answerable), then a final verdict. \
         Show the final text and status; NO_INFORMATION replaces anything streamed before. POST over SSE only.",
    );
    arguments()
        .into_iter()
        .fold(field, SubscriptionField::argument)
}

fn sources(r: &dyn Resolvers, which: Resolve<'_>) -> Field {
    field(
        r,
        "sources",
        TypeRef::named_nn_list_nn(ANSWER_SOURCE_TYPE),
        which,
    )
}

/// 回答の型（`YomiAnswer` と、ストリーミングの最終判定 `YomiAnswerFinal`）。
fn answer_object(r: &dyn Resolvers, name: &str) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::Answer(which));
    Object::new(name)
        .field(f("status", TypeRef::named_nn(ANSWER_STATUS_TYPE), A::Status))
        .field(
            f("text", string_nn(), A::Text)
                .description("The answer in Markdown (the workspace's no-information phrase when NO_INFORMATION). Escape it before showing it."),
        )
        .field(
            f("truncated", TypeRef::named_nn(TypeRef::BOOLEAN), A::Truncated)
                .description("Whether the text was cut at the length limit."),
        )
        .field(
            f("cached", TypeRef::named_nn(TypeRef::BOOLEAN), A::Cached)
                .description("Whether the answer came from the answer cache (sources are checked against the current entries first)."),
        )
        .field(sources(r, Resolve::Answer(A::Sources)))
}

fn source_type(r: &dyn Resolvers) -> Object {
    let f = |name, ty, which| field(r, name, ty, Resolve::AnswerSource(which));
    Object::new(ANSWER_SOURCE_TYPE)
        .description("A section of a published entry that the answer is based on.")
        .field(
            f("citation", TypeRef::named_nn(TypeRef::INT), S::Citation).description(
                "The number of the citation markers such as [1] in the text that refer to this source.",
            ),
        )
        .field(f("entryId", id_nn(), S::EntryId))
        .field(f("locale", string_nn(), S::Locale))
        .field(
            f("url", string(), S::Url).description(
                "The entry's public URL, without the anchor. Link to `url#anchor` for the section.",
            ),
        )
        .field(f("anchor", string(), S::Anchor))
        .field(f(
            "breadcrumb",
            strings_nn(),
            S::Breadcrumb,
        ))
        .field(
            f("versionId", id_nn(), S::VersionId)
                .description("The published version the answer was based on."),
        )
        .field(f(
            "lastReviewedAt",
            string(),
            S::LastReviewedAt,
        ))
        .field(f(
            "reviewExpired",
            TypeRef::named_nn(TypeRef::BOOLEAN),
            S::ReviewExpired,
        ))
}

fn status_type() -> Enum {
    enum_type(
        ANSWER_STATUS_TYPE,
        AnswerStatus::ALL.into_iter().map(AnswerStatus::name),
    )
    .description("ANSWERED, NO_INFORMATION (nothing in the entries answers it), or VIOLATION_DETECTED (the streamed text broke the citation rule; show the final text).")
}

/// 回答APIの型（スキーマに登録する）。
pub(super) fn types(r: &dyn Resolvers) -> (Vec<Object>, Enum, Union) {
    let verdict = Object::new(ANSWER_VERDICT_TYPE)
        .description("Sent first. When `answerable` is false, no text follows.")
        .field(field(
            r,
            "answerable",
            TypeRef::named_nn(TypeRef::BOOLEAN),
            Resolve::AnswerVerdict(V::Answerable),
        ))
        .field(sources(r, Resolve::AnswerVerdict(V::Sources)));
    let delta = Object::new(ANSWER_DELTA_TYPE)
        .description("A part of the answer text.")
        .field(field(r, "text", string_nn(), Resolve::AnswerDeltaText));
    let event = Union::new(ANSWER_EVENT_TYPE)
        .possible_type(ANSWER_VERDICT_TYPE)
        .possible_type(ANSWER_DELTA_TYPE)
        .possible_type(ANSWER_FINAL_TYPE);
    (
        vec![
            answer_object(r, ANSWER_TYPE),
            answer_object(r, ANSWER_FINAL_TYPE),
            source_type(r),
            verdict,
            delta,
        ],
        status_type(),
        event,
    )
}
