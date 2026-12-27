//! 関数から見えるホスト関数（04-hooks.md「外部へのアクセス」、Q11）。
//!
//! 関数が権限として宣言したものだけを、グローバルの `yomi` に置く（INV-HOOK-02）。ここは、呼び出しを [`HostCall`] にして渡し、
//! [`HostReply`] を値か例外に直すだけで、DBにも外部にも触れない（中身は `host.rs`）。
//!
//! | 権限 | 関数 | 内容 |
//! |---|---|---|
//! | `content.read` | `yomi.content.get(id)` | 同じワークスペースの公開中の記事（`{id, contentType, locale, fields}`）。なければ null |
//! | `content.read` | `yomi.content.getReference(value)` | 参照フィールドの値（1つ）が指す、同じロケールの公開中の記事。なければ null |
//! | `secrets.read` | `yomi.secrets.get(name)` | 宣言した名前の秘密の値（文字列）。登録がなければ `null`。非同期のフックだけ |
//! | `http.fetch` | `yomi.http.fetch(url, {method, headers, body})` | `{status, body}`（本文は1MBまで。3xxもそのまま返す）。失敗は例外 |
//!
//! - 待つ時間も、関数の実行時間の上限に含める。
//! - 失敗（送れなかった、記事を読めなかった）は、関数が `try/catch` で受けられる例外（`Error`）にする。
//!   時間の上限を過ぎたときだけは、受けられない例外（`InternalError`）にして、
//!   関数がそのまま続けられないようにする。

use std::rc::Rc;

use rquickjs::function::Opt;
use rquickjs::{Ctx, Exception, Function, Object, Value as JsValue};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Permission;

pub(super) const INVALID_FETCH_OPTIONS: &str = "invalid fetch options";

/// 関数からの、ホスト関数の1回の呼び出し。
#[derive(Debug, Serialize, Deserialize)]
pub(super) enum HostCall {
    /// 記事のID。
    Entry(Uuid),
    /// 参照の値（翻訳グループのID）。
    Reference(Uuid),
    Fetch {
        url: String,
        options: FetchOptions,
    },
    /// 秘密の名前。
    Secret(String),
}

impl HostCall {
    /// 呼び出しに要る権限。
    pub(super) fn permission(&self) -> Permission {
        match self {
            Self::Entry(_) | Self::Reference(_) => Permission::ContentRead,
            Self::Fetch { .. } => Permission::HttpFetch,
            Self::Secret(_) => Permission::SecretsRead,
        }
    }
}

/// 呼び出しの答え。
#[derive(Debug, Serialize, Deserialize)]
pub(super) enum HostReply {
    /// 関数に返す値（JSON）。
    Json(String),
    Null,
    /// 渡した値の誤り。関数には `TypeError` になる。
    TypeError(String),
    Error(String),
    /// 待つ間に、実行時間の上限を過ぎた。
    TimeLimit,
}

/// 呼び出しを渡し、答えを待つ。
pub(super) type Ask = Rc<dyn Fn(HostCall) -> HostReply>;

/// `yomi.http.fetch` の第2引数。
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct FetchOptions {
    pub(super) method: Option<String>,
    pub(super) headers: std::collections::BTreeMap<String, String>,
    pub(super) body: Option<String>,
}

/// 許したホスト関数を、グローバルの `yomi` に置く（権限を1つも宣言していない関数には、呼ぶ側がこれを呼ばない）。
pub(super) fn install(ctx: &Ctx<'_>, grants: &[Permission], ask: Ask) -> rquickjs::Result<()> {
    let caller = Caller(ask);
    let yomi = Object::new(ctx.clone())?;
    if grants.contains(&Permission::HttpFetch) {
        yomi.set("http", http(ctx, caller.clone())?)?;
    }
    if grants.contains(&Permission::ContentRead) {
        yomi.set("content", content(ctx, caller.clone())?)?;
    }
    if grants.contains(&Permission::SecretsRead) {
        yomi.set("secrets", secrets(ctx, caller)?)?;
    }
    ctx.globals().set("yomi", yomi)
}

#[derive(Clone)]
struct Caller(Ask);

impl Caller {
    fn call<'js>(&self, ctx: &Ctx<'js>, call: HostCall) -> rquickjs::Result<JsValue<'js>> {
        match (self.0)(call) {
            HostReply::Json(json) => ctx.json_parse(json),
            HostReply::Null => Ok(JsValue::new_null(ctx.clone())),
            HostReply::TypeError(message) => Err(Exception::throw_type(ctx, &message)),
            HostReply::Error(message) => Err(Exception::throw_message(ctx, &message)),
            HostReply::TimeLimit => Err(Exception::throw_internal(ctx, "time limit")),
        }
    }
}

fn http<'js>(ctx: &Ctx<'js>, caller: Caller) -> rquickjs::Result<Object<'js>> {
    let http = Object::new(ctx.clone())?;
    let fetch = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>,
              url: String,
              options: Opt<JsValue<'js>>|
              -> rquickjs::Result<JsValue<'js>> {
            let options = match options.0 {
                Some(v) if !v.is_undefined() && !v.is_null() => ctx
                    .json_stringify(v)?
                    .map(|s| s.to_string())
                    .transpose()?
                    .and_then(|s| serde_json::from_str::<FetchOptions>(&s).ok())
                    .ok_or_else(|| Exception::throw_type(&ctx, INVALID_FETCH_OPTIONS))?,
                _ => FetchOptions::default(),
            };
            caller.call(&ctx, HostCall::Fetch { url, options })
        },
    )?;
    http.set("fetch", fetch)?;
    Ok(http)
}

fn content<'js>(ctx: &Ctx<'js>, caller: Caller) -> rquickjs::Result<Object<'js>> {
    let content = Object::new(ctx.clone())?;
    let by_id = caller.clone();
    let get = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, id: String| -> rquickjs::Result<JsValue<'js>> {
            match Uuid::parse_str(&id) {
                Ok(id) => by_id.call(&ctx, HostCall::Entry(id)),
                Err(_) => Ok(JsValue::new_null(ctx)),
            }
        },
    )?;
    content.set("get", get)?;
    let get_reference = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, value: JsValue<'js>| -> rquickjs::Result<JsValue<'js>> {
            if value.is_null() || value.is_undefined() {
                return Ok(JsValue::new_null(ctx));
            }
            let Some(group) = value.as_string() else {
                // 複数の参照の値（配列）をそのまま渡した誤りを、見つからないことと区別する
                return Err(Exception::throw_type(
                    &ctx,
                    "getReference takes one reference value",
                ));
            };
            match Uuid::parse_str(&group.to_string()?) {
                Ok(group_id) => caller.call(&ctx, HostCall::Reference(group_id)),
                Err(_) => Ok(JsValue::new_null(ctx)),
            }
        },
    )?;
    content.set("getReference", get_reference)?;
    Ok(content)
}

fn secrets<'js>(ctx: &Ctx<'js>, caller: Caller) -> rquickjs::Result<Object<'js>> {
    let secrets = Object::new(ctx.clone())?;
    let get = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, name: String| -> rquickjs::Result<JsValue<'js>> {
            caller.call(&ctx, HostCall::Secret(name))
        },
    )?;
    secrets.set("get", get)?;
    Ok(secrets)
}
