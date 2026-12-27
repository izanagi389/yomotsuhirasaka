//! 組み込みJS（04-hooks.md、Q10, Q11, Q12, Q89）。
//!
//! テンプレートに書かれ、サーバー管理者がデプロイした関数（URL生成関数とフック）を、QuickJS-NG（rquickjs）で動かす。
//!
//! - **実行ごとに新しいランタイム**を作り、終わったら捨てる。ランタイムはヒープもグローバル変数も別なので、
//!   他のワークスペースや前の実行の状態は見えない（INV-HOOK-03）。作るのにかかる時間は1ms未満。
//! - **メモリと実行時間の上限**をランタイムに設定する（Q89、INV-HOOK-04）。時間は割り込みで止める（JSからは捕まえられない）。
//!   割り込みの効かない処理は、下のとおりプロセスごと止める。
//!   メモリの上限は、rquickjs の `allocator` / `rust-alloc` 機能を使うと効かなくなるので、それらは使わない。
//! - 実行は**別のプロセス**で行い、時間の上限を過ぎても止まらなければ、プロセスごと止める（`process.rs`）。同時に動かす数にも上限を設ける
//!   （同期の実行と非同期のフックで別に数え、時間のかかる非同期のフックが保存や公開を待たせないようにする）。
//! - 同期の実行（URL生成関数、保存前・公開前のフック）と非同期のフックで、実行時間の上限を分ける（Q12）。
//!   外部への送信（`http.fetch`）は非同期のフックにだけ置く（INV-HOOK-01）。
//! - **ホスト関数は、権限として宣言したものだけ**をグローバルに置く（INV-HOOK-02）。宣言していないものは存在しない。
//! - ホスト関数は、関数を動かしているワークスペースのロールに切り替えたトランザクションでだけDBを読む（INV-HOOK-03）。
//! - 関数のソースはJSのまま受け取り、バイトコードは受け取らない（QuickJS-NGは信頼できないバイトコードを守る対象にしていない）。
//!   import は解決しない（モジュールの読み込みの仕組みを設定しない）。
//! - 関数の受け取る値と返す値、例外の文は、記事の内容を含みうるので、ログにも応答にも出さない（原則7）。失敗は種類だけを返す。

mod bridge;
mod host;
mod markdown;
mod process;
mod runner;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::organization_slots::{OrganizationSlots, Tenant};

pub use host::Host;
pub use markdown::FromMarkdown;
pub use process::{SUBCOMMAND, child_main, own_program};
use runner::Task;
// 関数の宣言の型と上限は、テンプレートの定義と同じクレートに置く（CLI の WebAssembly でも使うため）
pub use yomi_schema::script::{MAX_SOURCE_BYTES, Permission, Script};

/// 本文の変換器（`packages/converter` をビルドしたもの。`npm run sync:server -w @yomotsuhirasaka/converter` で更新する）。
pub const CONVERTER_SOURCE: &str = include_str!("converter.js");
/// 変換器の版（`packages/converter` の `VERSION`。テストで一致を確かめる）。版に保存し、変わったら作り直す（Q58）。
pub const CONVERTER_VERSION: &str = "2";

/// カスタムノードの変換関数（変換器に渡す）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomNodeScripts {
    pub name: String,
    pub inline: bool,
    pub to_markdown: String,
    pub to_html: Option<String>,
}

/// 本文のフィールドを変換した結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rendered {
    pub markdown: String,
    pub html: String,
}

/// 関数が返すURLの長さの上限。
const MAX_URL_LEN: usize = 2000;
/// 公開前のフックが返せる理由の数と、1つの理由の長さの上限。
const MAX_HOOK_ERRORS: usize = 20;
const MAX_HOOK_MESSAGE_CHARS: usize = 500;
/// 起動のときの確認（[`Engine::self_test`]）の時間の上限。
const SELF_TEST_TIME: Duration = Duration::from_secs(10);

/// 1回の実行の上限（Q89）。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub memory_bytes: usize,
    /// 同期の実行（URL生成関数、保存前・公開前のフック）。
    pub time: Duration,
    /// 非同期のフック。
    pub async_time: Duration,
}

/// 実行に失敗した理由（中身は持たない）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure {
    /// 関数が例外を投げた（読み込みの失敗、既定のエクスポートがないことを含む）。
    Exception,
    /// 実行時間の上限を超えた。
    TimeLimit,
    /// メモリの上限を超えた。
    MemoryLimit,
    /// 返した値の形が正しくない。
    InvalidResult,
    /// 実行の仕組みの側の失敗（ランタイムを作れないなど）。
    Internal,
}

impl Failure {
    /// ジョブの失敗の記録や応答に使う種類。
    pub fn code(self) -> &'static str {
        match self {
            Failure::Exception => "hook_exception",
            Failure::TimeLimit => "hook_time_limit",
            Failure::MemoryLimit => "hook_memory_limit",
            Failure::InvalidResult => "hook_invalid_result",
            Failure::Internal => "hook_internal",
        }
    }

    /// APIのエラーメッセージに使う説明（英語）。
    pub fn describe(self) -> &'static str {
        match self {
            Failure::Exception => "the function threw an exception",
            Failure::TimeLimit => "the function exceeded the time limit",
            Failure::MemoryLimit => "the function exceeded the memory limit",
            Failure::InvalidResult => "the function returned an invalid value",
            Failure::Internal => "the function could not be run",
        }
    }
}

/// 組み込みJSの実行の入口（サーバーに1つ）。
#[derive(Clone)]
pub struct Engine {
    limits: Limits,
    program: PathBuf,
    /// 1つの組織が使い切れないようにする（13-security.md「組織ごとの上限」）。
    running: Arc<OrganizationSlots>,
    running_async: Arc<OrganizationSlots>,
}

/// 同期か非同期か（上限の時間と、同時に動かす数の数え方が違う）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Sync,
    Async,
}

impl Engine {
    /// `program` は、子のプロセスとして動かす `yomi-server` のファイル（[`own_program`]）。
    pub fn new(limits: Limits, program: PathBuf) -> Self {
        let parallel = std::thread::available_parallelism().map_or(2, |n| n.get().max(2));
        Self {
            limits,
            program,
            running: Arc::new(OrganizationSlots::new(parallel)),
            running_async: Arc::new(OrganizationSlots::new((parallel / 2).max(1))),
        }
    }

    /// URL生成関数を動かし、公開URLを返す（05-urls-and-redirects.md、Q38）。
    /// `input` は公開する記事（`{id, contentType, locale, slug, fields}`）。
    pub async fn url(&self, script: &Script, host: Host, input: &Value) -> Result<String, Failure> {
        let out = self.call(Mode::Sync, script, Some(host), input).await?;
        match out {
            Value::String(url) if valid_url(&url) => Ok(url),
            _ => Err(Failure::InvalidResult),
        }
    }

    /// 保存前のフック。直すフィールド（`{fields: {...}}` の中身）を返す。直さなければ空。
    pub async fn before_save(
        &self,
        script: &Script,
        host: Host,
        input: &Value,
    ) -> Result<Map<String, Value>, Failure> {
        parse_patch(self.call(Mode::Sync, script, Some(host), input).await?)
    }

    /// 公開前のフック。公開を止める理由（`{errors: [{field?, message}]}`）を、`field: message` の形で返す。
    pub async fn before_publish(
        &self,
        script: &Script,
        host: Host,
        input: &Value,
    ) -> Result<Vec<String>, Failure> {
        parse_errors(self.call(Mode::Sync, script, Some(host), input).await?)
    }

    /// 本文のフィールド（名前 → TiptapのJSON）を、Markdown と HTML に変換する。HTMLは無害化する前のもの。
    /// `tenant` は、実行の枠を分けるための組織。
    pub async fn render(
        &self,
        tenant: Option<Tenant>,
        nodes: Vec<CustomNodeScripts>,
        docs: &Map<String, Value>,
    ) -> Result<std::collections::BTreeMap<String, Rendered>, Failure> {
        if docs.is_empty() {
            return Ok(std::collections::BTreeMap::default());
        }
        let docs = Value::Object(docs.clone()).to_string();
        let out = self
            .run(Mode::Sync, tenant, Task::Render { nodes, docs }, None)
            .await?;
        serde_json::from_value(out).map_err(|_| Failure::InvalidResult)
    }

    /// 非同期のフック（保存後・公開後・非公開の後）。返した値は使わない。
    pub async fn after(&self, script: &Script, host: Host, input: &Value) -> Result<(), Failure> {
        // 返した値は使わない（`async` の関数も、JSONにできない値を返す関数も、そこまでの処理は終わっている）
        match self.call(Mode::Async, script, Some(host), input).await {
            Ok(_) | Err(Failure::InvalidResult) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// デプロイの検査: ソースを読み込み、既定のエクスポートが関数であることを確かめる（関数は呼ばない）。
    pub async fn check(&self, tenant: Tenant, script: &Script) -> Result<(), Failure> {
        let source = script.source.clone();
        self.run(Mode::Sync, Some(tenant), Task::Check { source }, None)
            .await
            .map(|_| ())
    }

    /// 組み込みJSを動かせることを確かめる（サーバーの起動のとき）。
    pub async fn self_test(&self) -> Result<(), Failure> {
        let source = "export default function () {}".to_owned();
        // 混んでいるときの起動でも時間切れにならないよう、設定の上限は使わない
        let limits = Limits {
            time: SELF_TEST_TIME,
            ..self.limits
        };
        process::run(&self.program, limits, Task::Check { source }, None)
            .await
            .map(|_| ())
    }

    /// 実行の枠を取り、子のプロセスで動かす。待つ側が途中でやめたら、子に終了の合図（SIGKILL）を送ってから枠を返す。
    async fn run(
        &self,
        mode: Mode,
        tenant: Option<Tenant>,
        task: Task,
        host: Option<(&Host, &[Permission])>,
    ) -> Result<Value, Failure> {
        let slots = match mode {
            Mode::Sync => &self.running,
            Mode::Async => &self.running_async,
        };
        let _slot = slots.acquire(tenant).await.map_err(|_| Failure::Internal)?;
        let limits = self.limits_for(mode);
        Box::pin(process::run(&self.program, limits, task, host)).await
    }

    /// 実行の上限（`run` には time だけを使わせる）。
    fn limits_for(&self, mode: Mode) -> Limits {
        let time = match mode {
            Mode::Sync => self.limits.time,
            Mode::Async => self.limits.async_time,
        };
        Limits {
            time,
            ..self.limits
        }
    }

    async fn call(
        &self,
        mode: Mode,
        script: &Script,
        host: Option<Host>,
        input: &Value,
    ) -> Result<Value, Failure> {
        // 同期の実行には、外部へ送る手段を渡さない（デプロイの検査に加えた二重の守り。INV-HOOK-01）
        let host = match mode {
            Mode::Sync => host.map(Host::without_fetch),
            Mode::Async => host,
        };
        let tenant = host.as_ref().and_then(Host::tenant);
        // 権限を1つも宣言していない関数には、`yomi` も置かない（INV-HOOK-02）
        let host = host.filter(|_| !script.permissions.is_empty());
        let grants = host.as_ref().map(|host| host.grants(&script.permissions));
        let task = Task::Call {
            source: script.source.clone(),
            grants: grants.clone(),
            input: input.to_string(),
        };
        self.run(mode, tenant, task, host.as_ref().zip(grants.as_deref()))
            .await
    }
}

/// 保存前のフックの返した値から、直すフィールドを取り出す（`{fields: {...}}`、null、`{}`）。
fn parse_patch(out: Value) -> Result<Map<String, Value>, Failure> {
    match out {
        Value::Null => Ok(Map::new()),
        Value::Object(mut out) => match out.remove("fields") {
            None | Some(Value::Null) if out.is_empty() => Ok(Map::new()),
            Some(Value::Object(fields)) if out.is_empty() => Ok(fields),
            _ => Err(Failure::InvalidResult),
        },
        _ => Err(Failure::InvalidResult),
    }
}

/// 公開前のフックの返した値から、公開を止める理由を `field: message` の形で取り出す。
fn parse_errors(out: Value) -> Result<Vec<String>, Failure> {
    let errors = match out {
        Value::Null => return Ok(Vec::new()),
        Value::Object(mut out) => match out.remove("errors") {
            None | Some(Value::Null) if out.is_empty() => return Ok(Vec::new()),
            Some(Value::Array(errors)) if out.is_empty() => errors,
            _ => return Err(Failure::InvalidResult),
        },
        _ => return Err(Failure::InvalidResult),
    };
    if errors.len() > MAX_HOOK_ERRORS {
        return Err(Failure::InvalidResult);
    }
    errors
        .iter()
        .map(|e| {
            let field = match e.get("field") {
                None | Some(Value::Null) => None,
                Some(Value::String(f)) => Some(f.chars().take(64).collect::<String>()),
                Some(_) => return Err(Failure::InvalidResult),
            };
            let message = e
                .get("message")
                .and_then(Value::as_str)
                .filter(|m| !m.trim().is_empty())
                .ok_or(Failure::InvalidResult)?;
            let message: String = message.chars().take(MAX_HOOK_MESSAGE_CHARS).collect();
            Ok(match field {
                Some(f) => format!("{f}: {message}"),
                None => message,
            })
        })
        .collect()
}

/// 関数が返したURLとして受け付けるか: http(s) の絶対URLで、空白や制御文字を含まず、長すぎない。
fn valid_url(s: &str) -> bool {
    s.len() <= MAX_URL_LEN
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
        && url::Url::parse(s)
            .is_ok_and(|u| matches!(u.scheme(), "https" | "http") && u.host().is_some())
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::time::Instant;

    use super::*;

    fn limits(memory_mb: usize, time_ms: u64) -> Limits {
        Limits {
            memory_bytes: memory_mb * 1024 * 1024,
            time: Duration::from_millis(time_ms),
            async_time: Duration::from_millis(time_ms),
        }
    }

    /// 子のプロセスの中の処理を、このプロセスで動かす（プロセスを分けた動きは `tests/script_process.rs` で確かめる）。
    fn perform(limits: Limits, task: &Task) -> Result<Value, Failure> {
        runner::perform(
            limits,
            task,
            Rc::new(|_| unreachable!("no host functions are granted")),
        )
    }

    fn call(limits: Limits, source: &str, input: &Value) -> Result<Value, Failure> {
        let task = Task::Call {
            source: source.to_owned(),
            grants: None,
            input: input.to_string(),
        };
        perform(limits, &task)
    }

    #[test]
    fn values_that_cannot_be_read_are_invalid() {
        let e = limits(16, 1000);
        for source in [
            "export default async function () { return { errors: [{ message: 'no' }] }; }",
            "export default function () { return Promise.resolve({}); }",
            "export default function () { const a = {}; a.self = a; return a; }",
            "export default function () { return 10n; }",
            "export default function () { return function () {}; }",
            "export default function () { return { toJSON() { throw new Error('x'); } }; }",
        ] {
            assert_eq!(
                call(e, source, &serde_json::json!({})),
                Err(Failure::InvalidResult),
                "{source}"
            );
        }
        // 何も返さないのは正しい（公開前のフックでは、止める理由なし）
        for source in [
            "export default function () {}",
            "export default function () { return null; }",
        ] {
            assert_eq!(
                call(e, source, &serde_json::json!({})),
                Ok(Value::Null),
                "{source}"
            );
        }
    }

    #[test]
    fn runs_the_default_export() {
        let e = limits(32, 1000);
        let out = call(
            e,
            "export default function (x) { return x.locale + '/' + x.slug; }",
            &serde_json::json!({"locale": "ja", "slug": "a"}),
        );
        assert_eq!(out, Ok(Value::String("ja/a".into())));
    }

    #[test]
    fn time_limit_cannot_be_caught() {
        let e = limits(32, 200);
        let started = Instant::now();
        let out = call(
            e,
            "export default function () { for (;;) { try { for (;;) {} } catch (e) {} } }",
            &Value::Null,
        );
        assert_eq!(out, Err(Failure::TimeLimit));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn memory_limit_stops_the_function() {
        let e = limits(16, 5000);
        let out = call(
            e,
            "export default function () { const a = []; for (let i = 0; i < 256; i++) a.push('x'.repeat(1 << 20) + i); return 'done'; }",
            &Value::Null,
        );
        assert_eq!(out, Err(Failure::MemoryLimit));
    }

    #[test]
    fn exceptions_and_bad_modules_fail() {
        let e = limits(32, 1000);
        for source in [
            "export default function () { throw new Error('secret text'); }",
            "export default 1;",
            "export function notDefault() {}",
            "this is not javascript",
            "import x from 'other'; export default function () { return x; }",
        ] {
            assert_eq!(
                call(e, source, &Value::Null),
                Err(Failure::Exception),
                "{source}"
            );
        }
    }

    #[test]
    fn no_state_is_shared_between_runs() {
        let e = limits(32, 1000);
        let source = "export default function () { const p = globalThis.seen || 'none'; globalThis.seen = 'set'; return p; }";
        for _ in 0..2 {
            assert_eq!(
                call(e, source, &Value::Null),
                Ok(Value::String("none".into()))
            );
        }
    }

    #[test]
    fn host_functions_are_absent_without_a_host() {
        let e = limits(32, 1000);
        let out = call(
            e,
            "export default function () { return typeof yomi; }",
            &Value::Null,
        );
        assert_eq!(out, Ok(Value::String("undefined".into())));
    }

    #[test]
    fn checks_modules_without_calling() {
        let check = |source: &str| {
            let source = source.to_owned();
            perform(limits(32, 1000), &Task::Check { source }).map(|_| ())
        };
        assert_eq!(check("export default function () { for (;;) {} }"), Ok(()));
        assert_eq!(check("export default 1;"), Err(Failure::Exception));
        assert_eq!(check("syntax error here"), Err(Failure::Exception));
    }

    #[test]
    fn converter_version_matches_the_package() {
        assert!(
            CONVERTER_SOURCE.contains(&format!("export const VERSION = \"{CONVERTER_VERSION}\";")),
            "update CONVERTER_VERSION to the converter's VERSION"
        );
    }

    #[test]
    fn renders_with_custom_nodes() {
        let docs = r#"{"body": {"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "<b>x</b>"}]},
                {"type": "callout", "attrs": {"label": "L"}}
            ]}}"#;
        let render = |nodes: Vec<CustomNodeScripts>| {
            let docs = docs.to_owned();
            perform(limits(32, 2000), &Task::Render { nodes, docs })
        };
        let nodes = vec![CustomNodeScripts {
            name: "callout".into(),
            inline: false,
            to_markdown: "export default function (n) { return '> ' + n.attrs.label; }".into(),
            to_html: Some(
                "export default function (n) { return '<aside>' + n.attrs.label + '</aside>'; }"
                    .into(),
            ),
        }];
        let out = render(nodes.clone()).unwrap();
        assert_eq!(out["body"]["markdown"], "\\<b\\>x\\</b\\>\n\n> L");
        assert_eq!(
            out["body"]["html"],
            "<p>&#60;b&#62;x&#60;/b&#62;</p>\n<aside>L</aside>"
        );
        let throwing = vec![CustomNodeScripts {
            to_markdown: "export default function () { throw new Error('x'); }".into(),
            ..nodes[0].clone()
        }];
        assert_eq!(render(throwing), Err(Failure::Exception));
    }

    #[test]
    fn hook_results() {
        use serde_json::json;
        assert_eq!(parse_patch(Value::Null), Ok(Map::new()));
        assert_eq!(parse_patch(json!({})), Ok(Map::new()));
        assert_eq!(
            parse_patch(json!({"fields": {"a": 1}})),
            Ok(json!({"a": 1}).as_object().unwrap().clone())
        );
        for bad in [
            json!({"fields": 1}),
            json!({"fields": {}, "x": 1}),
            json!("x"),
            json!([]),
        ] {
            assert_eq!(
                parse_patch(bad.clone()),
                Err(Failure::InvalidResult),
                "{bad}"
            );
        }
        assert_eq!(parse_errors(json!({"errors": []})), Ok(vec![]));
        assert_eq!(
            parse_errors(
                json!({"errors": [{"field": "title", "message": "too long"}, {"message": "no"}]})
            ),
            Ok(vec!["title: too long".to_owned(), "no".to_owned()])
        );
        for bad in [
            json!({"errors": [{"field": "title"}]}),
            json!({"errors": [{"message": " "}]}),
            json!({"errors": [{"field": 1, "message": "x"}]}),
            json!({"errors": "x"}),
            json!({"errors": [], "x": 1}),
            json!({"errors": vec![json!({"message": "x"}); MAX_HOOK_ERRORS + 1]}),
        ] {
            assert_eq!(
                parse_errors(bad.clone()),
                Err(Failure::InvalidResult),
                "{bad}"
            );
        }
    }

    #[test]
    fn urls() {
        assert!(valid_url("https://example.com/ja/blog/a"));
        assert!(valid_url("http://localhost:3000/a"));
        for bad in [
            "/blog/a",
            "javascript:alert(1)",
            "https://exa mple.com/a",
            "https://example.com/a\n",
            "mailto:a@example.com",
            &format!("https://example.com/{}", "a".repeat(MAX_URL_LEN)),
        ] {
            assert!(!valid_url(bad), "{bad}");
        }
    }
}
