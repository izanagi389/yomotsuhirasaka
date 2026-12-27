//! 組み込みJSの1回の実行（ブロッキング用のスレッドで呼ぶ）。上限を付けた新しいランタイムを作り、終わったら捨てる。
//!
//! DBにも外部にも触れない。ホスト関数の呼び出しは、渡された窓口（[`Ask`]）に任せる。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rquickjs::{Context, Ctx, Function, Module, Object, Runtime, Value as JsValue};
use serde_json::Value;

use super::bridge::{self, Ask};
use super::{CONVERTER_SOURCE, CustomNodeScripts, Failure, Limits, Permission};

/// JSのスタックの上限（バイト）。ブロッキング用のスレッドのスタック（2MB）より十分に小さくする。
const MAX_STACK_BYTES: usize = 512 * 1024;

/// 新しいランタイムを上限付きで作り、`f` を動かす（ブロッキング用のスレッドで呼ぶ）。
/// `f` には、上限の時刻（ホスト関数が待つ時間の上限に使う）を渡す。
pub(super) fn execute<F>(limits: Limits, f: F) -> Result<Value, Failure>
where
    F: for<'js> FnOnce(&Ctx<'js>, Instant) -> rquickjs::Result<Result<Value, Failure>>,
{
    let runtime = Runtime::new().map_err(|_| Failure::Internal)?;
    runtime.set_memory_limit(limits.memory_bytes);
    runtime.set_max_stack_size(MAX_STACK_BYTES);
    let deadline = Instant::now() + limits.time;
    let timed_out = Arc::new(AtomicBool::new(false));
    let flag = timed_out.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        let over = Instant::now() >= deadline;
        if over {
            flag.store(true, Ordering::Relaxed);
        }
        over
    })));
    let context = Context::full(&runtime).map_err(|_| Failure::Internal)?;
    let result = context.with(|ctx| {
        f(&ctx, deadline)
            .map_err(|e| classify(&ctx, &e))
            .and_then(|r| r)
    });
    match result {
        // ホスト関数が待っている間に上限を過ぎたときは、割り込みを待たずに受けられない例外で止まる（bridge.rs）
        Err(_) if timed_out.load(Ordering::Relaxed) || Instant::now() >= deadline => {
            Err(Failure::TimeLimit)
        }
        other => other,
    }
}

/// モジュールを読み込み、既定のエクスポートの関数を返す。
fn load_default<'js>(ctx: &Ctx<'js>, name: &str, source: &str) -> rquickjs::Result<Function<'js>> {
    let (module, promise) = Module::declare(ctx.clone(), name, source)?.eval()?;
    promise.finish::<()>()?;
    module.get("default")
}

/// 新しいランタイムで、モジュールを読み込み、`input` があれば既定のエクスポートを呼ぶ（ブロッキング用のスレッドで呼ぶ）。
/// 返り値は関数の返した値（`input` がなければ null）。
pub(super) fn run(
    limits: Limits,
    source: &str,
    host: Option<(Vec<Permission>, Ask)>,
    input: Option<&str>,
) -> Result<Value, Failure> {
    execute(limits, |ctx, deadline| {
        if let Some((grants, ask)) = host {
            bridge::install(ctx, &grants, ask, deadline)?;
        }
        let f = load_default(ctx, "template-function", source)?;
        let Some(input) = input else {
            return Ok(Ok(Value::Null));
        };
        let arg = ctx.json_parse(input)?;
        let out: JsValue = f.call((arg,))?;
        Ok(to_json(ctx, out))
    })
}

/// 変換器で本文のフィールドを変換する（ブロッキング用のスレッドで呼ぶ）。
pub(super) fn run_render(
    limits: Limits,
    nodes: &[CustomNodeScripts],
    docs: &str,
) -> Result<Value, Failure> {
    execute(limits, |ctx, _| {
        let (converter, promise) =
            Module::declare(ctx.clone(), "converter", CONVERTER_SOURCE)?.eval()?;
        promise.finish::<()>()?;
        let render: Function = converter.get("renderFields")?;
        let registry = Object::new(ctx.clone())?;
        for (i, n) in nodes.iter().enumerate() {
            let entry = Object::new(ctx.clone())?;
            entry.set(
                "toMarkdown",
                load_default(ctx, &format!("node-{i}-markdown"), &n.to_markdown)?,
            )?;
            if let Some(html) = &n.to_html {
                entry.set(
                    "toHtml",
                    load_default(ctx, &format!("node-{i}-html"), html)?,
                )?;
            }
            entry.set("inline", n.inline)?;
            registry.set(n.name.as_str(), entry)?;
        }
        let docs = ctx.json_parse(docs)?;
        let out: JsValue = render.call((docs, registry))?;
        Ok(to_json(ctx, out))
    })
}

/// 関数の返した値をJSONにする。何も返さなければ null。`async` の関数の Promise と、JSONにできない値（循環する
/// オブジェクト、BigInt、関数など）は [`Failure::InvalidResult`] にする（公開前のフックを、公開を止めないまま素通りさせない）。
pub(super) fn to_json<'js>(ctx: &Ctx<'js>, v: JsValue<'js>) -> Result<Value, Failure> {
    if v.is_undefined() || v.is_null() {
        return Ok(Value::Null);
    }
    if let Some(s) = v.as_string().and_then(|s| s.to_string().ok()) {
        return Ok(Value::String(s));
    }
    if v.is_promise() {
        return Err(Failure::InvalidResult);
    }
    match ctx.json_stringify(v) {
        Ok(Some(s)) => s
            .to_string()
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .ok_or(Failure::InvalidResult),
        Ok(None) => Err(Failure::InvalidResult),
        Err(e) => match classify(ctx, &e) {
            Failure::MemoryLimit => Err(Failure::MemoryLimit),
            _ => Err(Failure::InvalidResult),
        },
    }
}

/// 失敗の種類を決める。例外の文は外に出さず、メモリ不足かどうかの判定にだけ使う。
fn classify(ctx: &Ctx<'_>, e: &rquickjs::Error) -> Failure {
    match e {
        rquickjs::Error::Allocation => Failure::MemoryLimit,
        rquickjs::Error::Exception => {
            let thrown = ctx.catch();
            let out_of_memory = thrown
                .as_exception()
                .and_then(rquickjs::Exception::message)
                .is_some_and(|m| m == "out of memory");
            if out_of_memory {
                Failure::MemoryLimit
            } else {
                Failure::Exception
            }
        }
        _ => Failure::Exception,
    }
}
