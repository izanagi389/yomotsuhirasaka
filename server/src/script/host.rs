//! ホスト関数（04-hooks.md「外部へのアクセス」、Q11）。
//!
//! - 関数が権限として宣言したものだけを、グローバルの `yomi` に置く（INV-HOOK-02）。
//! - DBは、関数を動かしているワークスペースのロールに切り替えたトランザクションでだけ読む。他のワークスペースのスキーマには、
//!   DBの権限でも触れられない（INV-HOOK-03、INV-DB-01）。
//! - 待つ時間も、関数の実行時間の上限に含める。
//!
//! - 外部への送信は、外部への送信の共通の仕組み（`egress`）だけを通す。宛先は関数が宣言した `allowedHosts` に限り、そのうえで
//!   内部向けのアドレスの遮断・検査したアドレスへの固定・リダイレクトをたどらないことなどを egress が強制する（INV-HOOK-05）。
//!   宛先や相手の応答の本文はログに出さない。
//!
//! | 権限 | 関数 | 内容 |
//! |---|---|---|
//! | `content.read` | `yomi.content.get(id)` | 同じワークスペースの公開中の記事（`{id, contentType, locale, fields}`）。なければ null |
//! | `content.read` | `yomi.content.getReference(value)` | 参照フィールドの値（1つ）が指す、同じロケールの公開中の記事。なければ null |
//! | `secrets.read` | `yomi.secrets.get(name)` | 宣言した名前の秘密の値（文字列）。登録がなければ `null`。非同期のフックだけ |
//! | `http.fetch` | `yomi.http.fetch(url, {method, headers, body})` | `{status, body}`（本文は1MBまで。3xxもそのまま返す）。失敗は例外 |
//!
//! - 失敗（送れなかった、記事を読めなかった）は、関数が `try/catch` で受けられる例外（`Error`）にする。
//!   時間の上限を過ぎたときだけは、受けられない例外（`InternalError`）にして、
//!   関数がそのまま続けられないようにする。

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rquickjs::function::Opt;
use rquickjs::{Ctx, Exception, Function, IntoJs, Object, Value as JsValue};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use tokio::runtime::Handle;
use uuid::Uuid;

use super::Permission;
use crate::content::unpublish_schedule::not_ended;
use crate::egress::{Egress, EgressRequest};
use crate::workspace_db::{self, WorkspaceDb};

/// `http.fetch` の応答の本文と、送る本文の大きさの上限（バイト）。
const MAX_FETCH_BODY_BYTES: usize = 1024 * 1024;
/// `http.fetch` で付けられるヘッダーの数の上限。
const MAX_FETCH_HEADERS: usize = 50;

/// 関数を動かすワークスペース。ホスト関数は、このワークスペースのデータだけを読む。
#[derive(Clone)]
pub struct Host {
    pool: PgPool,
    db: WorkspaceDb,
    fetch: Option<Fetch>,
    /// 宣言した名前の秘密（非同期のフックだけが持つ）。
    secrets: Option<Arc<HashMap<String, String>>>,
    /// 関数が扱っている記事のロケール（`yomi.content.getReference` が読むロケール）。
    locale: Option<Arc<str>>,
    /// 読もうとした記事のIDと、参照をたどった翻訳グループのID（URL生成関数の依存の記録に使う。05-urls-and-redirects.md、Q39）。
    reads: Arc<Mutex<BTreeSet<Uuid>>>,
}

/// 外部へ送る手段（非同期のフックだけが持つ）。
#[derive(Clone)]
struct Fetch {
    egress: Egress,
    allowed_hosts: Vec<String>,
}

impl Host {
    pub fn new(pool: PgPool, db: WorkspaceDb) -> Self {
        Self {
            pool,
            db,
            fetch: None,
            secrets: None,
            locale: None,
            reads: Arc::default(),
        }
    }

    /// 読んだ記事を新しく数え始める写し（1回の関数の実行の依存を集めるため）。
    #[must_use]
    pub fn tracking(&self) -> Self {
        Self {
            reads: Arc::default(),
            ..self.clone()
        }
    }

    /// 関数が扱う記事のロケールを付ける。
    #[must_use]
    pub fn for_locale(self, locale: &str) -> Self {
        Self {
            locale: Some(locale.into()),
            ..self
        }
    }

    /// これまでに読もうとした記事のIDと翻訳グループのID（見つからなかったものも含む。後から公開されうるため）。
    pub fn reads(&self) -> Vec<Uuid> {
        self.reads
            .lock()
            .map(|r| r.iter().copied().collect())
            .unwrap_or_default()
    }

    /// 外部へ送る手段を付ける（非同期のフック用）。宛先は `allowed_hosts` に限る。
    #[must_use]
    pub fn with_fetch(self, egress: Egress, allowed_hosts: &[String]) -> Self {
        Self {
            fetch: Some(Fetch {
                egress,
                allowed_hosts: allowed_hosts.iter().map(|h| normalize_host(h)).collect(),
            }),
            ..self
        }
    }

    /// 秘密を付ける（非同期のフック用）。
    #[must_use]
    pub fn with_secrets(self, secrets: HashMap<String, String>) -> Self {
        Self {
            secrets: Some(Arc::new(secrets)),
            ..self
        }
    }

    /// 同期の実行用に、外部へ送る手段と秘密を外す。
    pub(super) fn without_fetch(self) -> Self {
        Self {
            fetch: None,
            secrets: None,
            ..self
        }
    }

    pub(super) fn bind(self, handle: Handle) -> Bound {
        Bound { host: self, handle }
    }
}

/// 実行するスレッドから、tokio のランタイムでDBを読むための組。
pub(super) struct Bound {
    host: Host,
    handle: Handle,
}

/// 宣言された権限のホスト関数を、グローバルの `yomi` に置く。権限がなければ `yomi` も置かない。
pub(super) fn install<'js>(
    ctx: &Ctx<'js>,
    permissions: &[Permission],
    bound: Bound,
    deadline: Instant,
) -> rquickjs::Result<()> {
    if permissions.is_empty() {
        return Ok(());
    }
    let yomi = Object::new(ctx.clone())?;
    let Bound { host, handle } = bound;
    let secret_values = host.secrets.clone();
    if permissions.contains(&Permission::HttpFetch)
        && let Some(fetch) = host.fetch.clone()
    {
        let http = Object::new(ctx.clone())?;
        let handle = handle.clone();
        let send = Function::new(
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
                        .ok_or_else(|| Exception::throw_type(&ctx, "invalid fetch options"))?,
                    _ => FetchOptions::default(),
                };
                if !fetch.allows(&url) {
                    return Err(Exception::throw_type(
                        &ctx,
                        "this host is not in allowedHosts",
                    ));
                }
                let request = options
                    .into_request(url)
                    .ok_or_else(|| Exception::throw_type(&ctx, "invalid fetch options"))?;
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return Err(Exception::throw_internal(&ctx, "time limit"));
                };
                match handle.block_on(tokio::time::timeout(left, fetch.egress.send(request))) {
                    Ok(Ok(res)) => {
                        let body = String::from_utf8_lossy(res.body.as_deref().unwrap_or_default())
                            .into_owned();
                        ctx.json_parse(json!({ "status": res.status, "body": body }).to_string())
                    }
                    // 宛先や応答は出さず、種類だけを伝える
                    Ok(Err(e)) => Err(Exception::throw_message(
                        &ctx,
                        &format!("fetch failed: {}", e.code()),
                    )),
                    Err(_) => Err(Exception::throw_internal(&ctx, "time limit")),
                }
            },
        )?;
        http.set("fetch", send)?;
        yomi.set("http", http)?;
    }
    if permissions.contains(&Permission::ContentRead) {
        let content = Object::new(ctx.clone())?;
        let (by_id, reader) = (host.clone(), host.clone());
        let handle_for_reference = handle.clone();
        let get = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: String| -> rquickjs::Result<JsValue<'js>> {
                let Ok(id) = Uuid::parse_str(&id) else {
                    return Ok(JsValue::new_null(ctx));
                };
                read_content(&ctx, &by_id, &handle, deadline, Target::Entry(id))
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
                let Ok(group_id) = Uuid::parse_str(&group.to_string()?) else {
                    return Ok(JsValue::new_null(ctx));
                };
                let Some(locale) = reader.locale.clone() else {
                    return Err(Exception::throw_message(&ctx, "cannot read the entry"));
                };
                let target = Target::Reference { group_id, locale };
                read_content(&ctx, &reader, &handle_for_reference, deadline, target)
            },
        )?;
        content.set("getReference", get_reference)?;
        yomi.set("content", content)?;
    }
    if permissions.contains(&Permission::SecretsRead)
        && let Some(values) = secret_values
    {
        let secrets = Object::new(ctx.clone())?;
        let get = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, name: String| -> rquickjs::Result<JsValue<'js>> {
                match values.get(&name) {
                    Some(value) => value.as_str().into_js(&ctx),
                    None => Ok(JsValue::new_null(ctx)),
                }
            },
        )?;
        secrets.set("get", get)?;
        yomi.set("secrets", secrets)?;
    }
    ctx.globals().set("yomi", yomi)
}

/// 関数が読む記事の指定。
enum Target {
    Entry(Uuid),
    /// 参照の値（翻訳グループのID）と、関数が扱っている記事のロケール。
    Reference {
        group_id: Uuid,
        locale: Arc<str>,
    },
}

/// 記事を読んで関数に返す。読もうとした記事（見つからなかったものを含む）を、依存先として記録する。
fn read_content<'js>(
    ctx: &Ctx<'js>,
    host: &Host,
    handle: &Handle,
    deadline: Instant,
    target: Target,
) -> rquickjs::Result<JsValue<'js>> {
    if let Ok(mut reads) = host.reads.lock() {
        reads.insert(match target {
            Target::Entry(id) => id,
            Target::Reference { group_id, .. } => group_id,
        });
    }
    let Some(left) = deadline.checked_duration_since(Instant::now()) else {
        return Err(Exception::throw_internal(ctx, "time limit"));
    };
    match handle.block_on(tokio::time::timeout(left, read_entry(host, target))) {
        Ok(Ok(Some(json))) => ctx.json_parse(json),
        Ok(Ok(None)) => Ok(JsValue::new_null(ctx.clone())),
        Ok(Err(e)) => {
            tracing::warn!(workspace_id = %host.db.workspace_id, "reading an entry for a function failed: {e:#}");
            Err(Exception::throw_message(ctx, "cannot read the entry"))
        }
        Err(_) => Err(Exception::throw_internal(ctx, "time limit")),
    }
}

/// 公開中の記事を、公開した版のフィールドで返す（下書きの内容は公開URLに使わない）。
async fn read_entry(host: &Host, target: Target) -> anyhow::Result<Option<String>> {
    // 参照は、配信で解決するときと同じく、同じロケールの記事だけを指す
    let (id, group) = match target {
        Target::Entry(id) => (Some(id), None),
        Target::Reference { group_id, locale } => (None, Some((group_id, locale))),
    };
    let (group_id, locale) = group.unzip();
    let mut tx = workspace_db::begin(&host.pool, &host.db).await?;
    let row: Option<(Uuid, String, String, Option<String>)> = sqlx::query_as(crate::sql!(
        "SELECT e.id, e.content_type, e.locale, v.fields::text
         FROM entries e JOIN versions v ON v.id = e.published_version_id
         WHERE (e.id = $1 OR (e.translation_group_id = $2 AND e.locale = $3))
           AND e.deleted_at IS NULL AND {}",
        not_ended("e")
    ))
    .bind(id)
    .bind(group_id)
    .bind(locale.as_deref())
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let Some((id, content_type, locale, Some(fields))) = row else {
        return Ok(None);
    };
    let fields: serde_json::Value = serde_json::from_str(&fields)?;
    Ok(Some(
        json!({ "id": id, "contentType": content_type, "locale": locale, "fields": fields })
            .to_string(),
    ))
}

/// `yomi.http.fetch` の第2引数。
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FetchOptions {
    method: Option<String>,
    headers: std::collections::BTreeMap<String, String>,
    body: Option<String>,
}

impl FetchOptions {
    fn into_request(self, url: String) -> Option<EgressRequest> {
        let method = match self
            .method
            .as_deref()
            .map(str::to_ascii_uppercase)
            .as_deref()
        {
            None | Some("GET") => hyper::Method::GET,
            Some("POST") => hyper::Method::POST,
            Some("PUT") => hyper::Method::PUT,
            Some("PATCH") => hyper::Method::PATCH,
            Some("DELETE") => hyper::Method::DELETE,
            Some(_) => return None,
        };
        if self.headers.len() > MAX_FETCH_HEADERS {
            return None;
        }
        let mut headers = Vec::with_capacity(self.headers.len());
        for (name, value) in self.headers {
            let name = hyper::header::HeaderName::from_bytes(name.as_bytes()).ok()?;
            // 宛先と長さは egress が決める
            if name == hyper::header::HOST || name == hyper::header::CONTENT_LENGTH {
                return None;
            }
            headers.push((name, hyper::header::HeaderValue::from_str(&value).ok()?));
        }
        let body = self.body.unwrap_or_default().into_bytes();
        if body.len() > MAX_FETCH_BODY_BYTES {
            return None;
        }
        Some(EgressRequest {
            method,
            url,
            headers,
            body,
            read_body_limit: Some(MAX_FETCH_BODY_BYTES),
        })
    }
}

impl Fetch {
    /// URLのホストが、宣言した宛先のどれかと同じか。
    fn allows(&self, url: &str) -> bool {
        url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(normalize_host))
            .is_some_and(|h| self.allowed_hosts.contains(&h))
    }
}

/// ホスト名を比べる形にする（小文字、IPv6の角括弧と末尾の点を外す）。
fn normalize_host(h: &str) -> String {
    h.trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_compared_exactly() {
        let f = |hosts: &[&str]| Fetch {
            egress: Egress::from_config(&crate::config::EgressConfig::default()).unwrap(),
            allowed_hosts: hosts.iter().map(|h| normalize_host(h)).collect(),
        };
        let fetch = f(&["API.example.com", "127.0.0.1", "[::1]"]);
        assert!(fetch.allows("https://api.example.com/x"));
        assert!(fetch.allows("http://127.0.0.1:8080/x"));
        assert!(fetch.allows("http://[::1]/x"));
        for url in [
            "https://evil.example.com/",
            "https://api.example.com.evil.test/",
            "https://example.com/",
            "not a url",
            "https://user@evil.test/?api.example.com",
        ] {
            assert!(!fetch.allows(url), "{url}");
        }
    }

    #[test]
    fn fetch_options() {
        let ok = FetchOptions {
            method: Some("post".into()),
            headers: [("content-type".to_owned(), "application/json".to_owned())].into(),
            body: Some("{}".into()),
        };
        assert!(ok.into_request("https://example.com".into()).is_some());
        for bad in [
            FetchOptions {
                method: Some("CONNECT".into()),
                ..Default::default()
            },
            FetchOptions {
                headers: [("host".to_owned(), "x".to_owned())].into(),
                ..Default::default()
            },
            FetchOptions {
                headers: [("bad header".to_owned(), "x".to_owned())].into(),
                ..Default::default()
            },
            FetchOptions {
                body: Some("x".repeat(MAX_FETCH_BODY_BYTES + 1)),
                ..Default::default()
            },
        ] {
            assert!(bad.into_request("https://example.com".into()).is_none());
        }
    }
}
