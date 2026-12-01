//! 配信APIの回答API（M4、09-qa-chatbot.md）の、`answer`（まとめて返す Query）・`answerStream`（判定先行の
//! ストリーミングの Subscription。SSE で配信する。`http::delivery`）と、その型のリゾルバー。型は `yomi_schema::delivery` が決める。
//!
//! - 回答の中身（質問の検査・根拠・予算・LLMの回答の検査）は `crate::answer`。ここは型に詰めるだけ。
//! - 回答はお金がかかって共有できないので、POST だけで受け付け、`answer` のスコープのキーを求める。どちらも
//!   `http::delivery` が実行の前に確かめる。
//! - 回答できなかった理由は、エラーの `extensions.code`（`crate::answer::Refusal::code`）で返す。
//! - 回答の読み取りは、配信APIのリクエストのトランザクションを使わず、自分の短いトランザクションで行う
//!   （LLMの応答を待つ間、DBの接続を持ち続けないため）。

use std::sync::Arc;

use async_graphql::dynamic::{FieldFuture, FieldValue, ResolverContext, SubscriptionFieldFuture};
use async_graphql::futures_util::{StreamExt as _, stream};
use async_graphql::{ErrorExtensions as _, Value as GqlValue};

use yomi_schema::delivery::resolve::{
    AnswerField as A, AnswerSourceField as S, AnswerVerdictField as V, FieldResolver,
    SubscriptionResolver,
};

use super::{
    count, enum_value, id, internal, items, optional_text, request, resolver, strings, text, value,
};
use crate::answer::{self, Answer, Event, Refusal, Source, Status};
use crate::schema::manifest::Manifest;
use crate::workspace_db;
use yomi_schema::names::{
    ANSWER_DELTA_TYPE, ANSWER_FINAL_TYPE, ANSWER_VERDICT_TYPE, LOCALE_ARG, QUESTION_ARG,
};

/// 判定のイベントの値。
struct VerdictValue {
    answerable: bool,
    sources: Vec<Source>,
}

/// 本文の断片のイベントの値。
struct DeltaValue(String);

fn refusal_error(r: Refusal) -> async_graphql::Error {
    async_graphql::Error::new(r.message()).extend_with(|_, e| e.set("code", r.code()))
}

/// 回答の依頼を作る（質問・ロケールの引数と、ワークスペースのDB）。検証だけのとき（登録）は None。
async fn answer_request(
    ctx: &ResolverContext<'_>,
    manifest: Arc<Manifest>,
    streaming: bool,
) -> async_graphql::Result<Option<(crate::http::AppState, answer::Request)>> {
    let question = ctx.args.try_get(QUESTION_ARG)?.string()?.to_owned();
    let locale = ctx.args.try_get(LOCALE_ARG)?.string()?.to_owned();
    let req = request(ctx)?;
    let Some(app) = req.app.clone() else {
        return Ok(None);
    };
    let db = workspace_db::lookup(&app.pool, req.workspace_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| internal(anyhow::anyhow!("workspace not found")))?;
    Ok(Some((
        app,
        answer::Request {
            workspace_id: req.workspace_id,
            db,
            manifest,
            question,
            locale,
            streaming,
            test: None,
        },
    )))
}

/// `answer(question, locale)`: 回答をまとめて返す。
pub(super) fn answer(manifest: Arc<Manifest>) -> FieldResolver {
    resolver(move |ctx| {
        let manifest = manifest.clone();
        FieldFuture::new(async move {
            let Some((app, req)) = answer_request(&ctx, manifest, false).await? else {
                // 検証だけのとき（登録）は、LLMを呼ばない
                return Ok(Some(FieldValue::owned_any(Answer {
                    status: Status::NoInformation,
                    text: String::new(),
                    truncated: false,
                    sources: Vec::new(),
                    cached: false,
                })));
            };
            let mut rx = answer::start(app, req);
            while let Some(item) = rx.recv().await {
                match item {
                    Ok(Event::Final(a)) => return Ok(Some(FieldValue::owned_any(a))),
                    Ok(_) => {}
                    Err(r) => return Err(refusal_error(r)),
                }
            }
            Err(internal(anyhow::anyhow!("answer ended without a result")))
        })
    })
}

/// `answerStream(question, locale)`: 判定 → 本文の断片 → 最終判定の順に返す。
pub(super) fn answer_stream(manifest: Arc<Manifest>) -> SubscriptionResolver {
    Box::new(move |ctx| {
        let manifest = manifest.clone();
        SubscriptionFieldFuture::new(async move {
            let Some((app, req)) = answer_request(&ctx, manifest, true).await? else {
                // 検証だけのとき（登録）は、何も流さない
                return Ok(stream::empty().boxed());
            };
            let rx = answer::start(app, req);
            let events = stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|item| (item, rx))
            })
            .map(|item| match item {
                Ok(Event::Verdict {
                    answerable,
                    sources,
                }) => Ok(FieldValue::owned_any(VerdictValue {
                    answerable,
                    sources,
                })
                .with_type(ANSWER_VERDICT_TYPE)),
                Ok(Event::Delta(text)) => {
                    Ok(FieldValue::owned_any(DeltaValue(text)).with_type(ANSWER_DELTA_TYPE))
                }
                Ok(Event::Final(a)) => Ok(FieldValue::owned_any(a).with_type(ANSWER_FINAL_TYPE)),
                // テストのときだけ送られる（配信APIの依頼は test を持たない）
                Ok(Event::Trace(_)) => Err(internal(anyhow::anyhow!("unexpected trace event"))),
                Err(r) => Err(refusal_error(r)),
            });
            Ok(events.boxed())
        })
    })
}

/// 回答（`YomiAnswer`・`YomiAnswerFinal`）のフィールド。
pub(super) fn answer_value(f: A) -> FieldResolver {
    match f {
        A::Status => value::<Answer, _>(|a| Some(enum_value(a.status.name()))),
        A::Text => value::<Answer, _>(|a| Some(text(&a.text))),
        A::Truncated => value::<Answer, _>(|a| Some(GqlValue::from(a.truncated))),
        A::Cached => value::<Answer, _>(|a| Some(GqlValue::from(a.cached))),
        A::Sources => items::<Answer, _, _>(|a| &a.sources),
    }
}

/// 出典のフィールド。
pub(super) fn source_value(f: S) -> FieldResolver {
    match f {
        S::Citation => value::<Source, _>(|s| Some(count(s.citation))),
        S::EntryId => value::<Source, _>(|s| Some(id(s.entry_id))),
        S::Locale => value::<Source, _>(|s| Some(text(&s.locale))),
        S::Url => value::<Source, _>(|s| optional_text(s.url.as_ref())),
        S::Anchor => value::<Source, _>(|s| optional_text(s.anchor.as_ref())),
        S::Breadcrumb => value::<Source, _>(|s| Some(strings(&s.breadcrumb))),
        S::VersionId => value::<Source, _>(|s| Some(id(s.version_id))),
        S::LastReviewedAt => value::<Source, _>(|s| optional_text(s.last_reviewed_at.as_ref())),
        S::ReviewExpired => value::<Source, _>(|s| Some(GqlValue::from(s.review_expired))),
    }
}

/// 判定のイベントのフィールド。
pub(super) fn verdict_value(f: V) -> FieldResolver {
    match f {
        V::Answerable => value::<VerdictValue, _>(|v| Some(GqlValue::from(v.answerable))),
        V::Sources => items::<VerdictValue, _, _>(|v| &v.sources),
    }
}

/// 本文の断片のイベントの本文。
pub(super) fn delta_text() -> FieldResolver {
    value::<DeltaValue, _>(|d| Some(text(&d.0)))
}
