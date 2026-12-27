//! MCP で送られた Markdown から、本文（Tiptap の JSON）を作る（07-ai-delivery.md「MCP」、INV-MCP-08）。
//!
//! - 変換は `packages/converter` の `body-from-markdown.ts`（CLI の取り込みと共通）。markdown-it と1つのファイルにまとめて同梱し、
//!   ほかの組み込みJSと同じく、実行ごとの新しいランタイムで、メモリと時間の上限を付けて動かす。
//! - できた本文は、保存の前に必ず `content::body::validate` を通す（ここでの検査は、直し方を伝えるためのもの）。

use rquickjs::{Function, Module, Value as JsValue};
use serde::Deserialize;
use serde_json::{Value, json};

use super::runner::{Task, execute, to_json};
use super::{Engine, Failure, Limits, Mode};
use crate::organization_slots::Tenant;
use crate::schema::manifest::Body;

/// Markdown を読む処理（`npm run sync:server -w @yomotsuhirasaka/converter` で更新する）。
const SOURCE: &str = include_str!("from-markdown.js");

/// Markdown から作った本文か、作れなかった理由。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FromMarkdown {
    /// 作った本文（検証の前のもの）。
    Doc(Value),
    /// 本文で使えない書き方の一覧（英語）。Markdown の一部を含むことがあるので、送った相手にだけ返す。
    Problems(Vec<String>),
    /// いまの本文に、Markdown で表せない内容がある。
    Lossy(bool),
}

impl Engine {
    /// Markdown から本文を作る。`current` は、書き換える前の本文（新しい記事や、空の本文なら `None`）。
    /// `tenant` は、実行の枠を分けるための組織。
    pub async fn body_from_markdown(
        &self,
        tenant: Option<Tenant>,
        markdown: &str,
        body: &Body,
        current: Option<&Value>,
    ) -> Result<FromMarkdown, Failure> {
        let input = input(markdown, body, current);
        let out = self
            .run(Mode::Sync, tenant, Task::Markdown { input }, None)
            .await?;
        serde_json::from_value(out).map_err(|_| Failure::InvalidResult)
    }
}

/// 変換に渡す値（JSON）。
fn input(markdown: &str, body: &Body, current: Option<&Value>) -> String {
    let nodes = body.all_nodes();
    json!({
        "markdown": markdown,
        "nodes": nodes.iter().map(|n| &n.name).collect::<Vec<_>>(),
        "marks": body.marks.iter().map(|m| &m.name).collect::<Vec<_>>(),
        "current": current,
    })
    .to_string()
}

/// 子のプロセスで呼ぶ（`runner::perform`）。
pub(super) fn run(limits: Limits, input: &str) -> Result<Value, Failure> {
    execute(limits, |ctx| {
        let (module, promise) = Module::declare(ctx.clone(), "from-markdown", SOURCE)?.eval()?;
        promise.finish::<()>()?;
        let convert: Function = module.get("bodyFromMarkdown")?;
        let out: JsValue = convert.call((ctx.json_parse(input)?,))?;
        Ok(to_json(ctx, out))
    })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::content::body::validate;

    const LIMITS: Limits = Limits {
        memory_bytes: 128 * 1024 * 1024,
        time: Duration::from_secs(5),
        async_time: Duration::from_secs(5),
    };

    /// 子のプロセスの中の処理を、このプロセスで動かす。
    fn convert(
        limits: Limits,
        markdown: &str,
        body: &Body,
        current: Option<&Value>,
    ) -> Result<FromMarkdown, Failure> {
        let out = run(limits, &input(markdown, body, current))?;
        serde_json::from_value(out).map_err(|_| Failure::InvalidResult)
    }

    fn body() -> Body {
        serde_json::from_value(json!({
            "nodes": [
                {"name": "doc", "children": ["paragraph", "heading", "embed"]},
                {"name": "paragraph", "children": ["text"], "marks": true},
                {"name": "heading", "children": ["text"], "attrs": ["level"], "marks": true},
                {"name": "embed", "attrs": ["src"]},
                {"name": "text"},
            ],
            "marks": [{"name": "bold"}, {"name": "link", "attrs": ["href"]}],
            "embedProviders": ["www.youtube.com"],
        }))
        .unwrap()
    }

    #[test]
    fn markdown_becomes_a_valid_body() {
        let markdown =
            "## 見出し {#h-keep}\n\n**重要。**次は[リンク](https://example.com/日本語)。\n";
        let out = convert(LIMITS, markdown, &body(), None).unwrap();
        let FromMarkdown::Doc(doc) = out else {
            panic!("{out:?}")
        };
        assert_eq!(validate(&doc, &body()), Ok(doc.clone()));
        assert_eq!(doc["content"][0]["attrs"]["id"], "h-keep");
        assert_eq!(
            doc["content"][1]["content"][2]["marks"][0]["attrs"]["href"],
            "https://example.com/日本語"
        );
    }

    #[test]
    fn bodies_that_markdown_cannot_express_are_not_replaced() {
        let current = json!({"type": "doc", "content": [
            {"type": "embed", "attrs": {"src": "https://www.youtube.com/embed/x"}},
        ]});
        let out = convert(LIMITS, "本文", &body(), Some(&current));
        assert_eq!(out, Ok(FromMarkdown::Lossy(true)));
    }

    #[test]
    fn unsupported_markup_is_reported() {
        let out = convert(LIMITS, "- 一覧\n\n<b>x</b>", &body(), None);
        let Ok(FromMarkdown::Problems(problems)) = out else {
            panic!("{out:?}")
        };
        assert!(
            problems.iter().any(|p| p.contains("\"bulletList\""))
                && problems.iter().any(|p| p.contains("HTML")),
            "{problems:?}"
        );
    }

    /// 変換でリンクになっても、保存の前の検証が、使えないスキームを断る。
    #[test]
    fn links_are_checked_before_saving() {
        for url in [
            "data:text/html,x",
            "vbscript:x",
            "java&Tab;script:x",
            "&#1;javascript:x",
            "foo:x",
        ] {
            let out = convert(LIMITS, &format!("[a]({url})"), &body(), None);
            if let Ok(FromMarkdown::Doc(doc)) = out {
                let is_link = doc.to_string().contains("\"link\"");
                assert_eq!(validate(&doc, &body()).is_err(), is_link, "{url}: {doc}");
            }
        }
    }

    /// ふつうより深い入れ子でも、スタックの上限に当たらない。
    #[test]
    fn deep_nesting_is_converted_or_explained() {
        for (depth, problem) in [(40, false), (70, true)] {
            let markdown = format!("{}本文", "> ".repeat(depth));
            let mut body = body();
            body.nodes
                .push(serde_json::from_value(json!({"name": "blockquote"})).unwrap());
            let out = convert(LIMITS, &markdown, &body, None);
            match out {
                Ok(FromMarkdown::Doc(_)) => assert!(!problem),
                Ok(FromMarkdown::Problems(p)) => {
                    assert!(problem && p == ["the body is nested too deeply"], "{p:?}");
                }
                other => panic!("{depth}: {other:?}"),
            }
        }
    }

    /// 入れ子や記号を大量に重ねた入力でも、答えるか、上限（時間・メモリ・スタック。スタックは例外になる）で止まる。
    #[test]
    fn hostile_input_stays_within_the_limits() {
        let limits = Limits {
            memory_bytes: 128 * 1024 * 1024,
            time: Duration::from_millis(500),
            async_time: Duration::from_millis(500),
        };
        for unit in ["> ", "- ", "[", "**a", "*_", "<", "`a", "![a](", "&#"] {
            let markdown = unit.repeat(200_000 / unit.len());
            let started = Instant::now();
            let out = convert(limits, &markdown, &body(), None);
            assert!(
                matches!(
                    out,
                    Ok(_) | Err(Failure::TimeLimit | Failure::MemoryLimit | Failure::Exception)
                ),
                "{unit}: {out:?}"
            );
            assert!(started.elapsed() < Duration::from_secs(2), "{unit}");
        }
    }
}
