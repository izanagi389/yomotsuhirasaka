//! ホスト関数の中身（04-hooks.md「外部へのアクセス」、Q11）。関数からの呼び出し（`bridge.rs`）に、本体の側で答える。
//!
//! - DBは、関数を動かしているワークスペースのロールに切り替えたトランザクションでだけ読む。他のワークスペースのスキーマには、
//!   DBの権限でも触れられない（INV-HOOK-03、INV-DB-01）。
//! - 外部への送信は、外部への送信の共通の仕組み（`egress`）だけを通す。宛先は関数が宣言した `allowedHosts` に限り、そのうえで
//!   内部向けのアドレスの遮断・検査したアドレスへの固定・リダイレクトをたどらないことなどを egress が強制する（INV-HOOK-05）。
//!   宛先や相手の応答の本文はログに出さない。

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use super::Permission;
use super::bridge::{FetchOptions, HostCall, HostReply, INVALID_FETCH_OPTIONS};
use crate::content::unpublish_schedule::not_ended;
use crate::egress::{Egress, EgressRequest};
use crate::organization_slots::Tenant;
use crate::workspace_db::{self, WorkspaceDb};

/// `http.fetch` の応答の本文と、送る本文の大きさの上限（バイト）。
const MAX_FETCH_BODY_BYTES: usize = 1024 * 1024;
/// `http.fetch` で付けられるヘッダーの数の上限。
const MAX_FETCH_HEADERS: usize = 50;

const NOT_ALLOWED: &str = "this host is not in allowedHosts";
const CANNOT_READ: &str = "cannot read the entry";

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
    /// 関数を動かすワークスペースの組織（実行の枠を分けるため）。
    pub fn tenant(&self) -> Option<Tenant> {
        self.db.tenant
    }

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

    /// 権限として宣言されたもののうち、この実行に渡すもの（外部へ送る手段や秘密を持たない実行には、それらを置かない）。
    pub(super) fn grants(&self, declared: &[Permission]) -> Vec<Permission> {
        declared
            .iter()
            .copied()
            .filter(|p| match p {
                Permission::HttpFetch => self.fetch.is_some(),
                Permission::SecretsRead => self.secrets.is_some(),
                Permission::ContentRead => true,
            })
            .collect()
    }

    /// 関数からの1回の呼び出しに答える。`left` は、待ってよい残りの時間。
    pub(super) async fn answer(&self, call: HostCall, left: Duration) -> HostReply {
        match call {
            HostCall::Entry(id) => self.read(Target::Entry(id), left).await,
            HostCall::Reference(group_id) => match self.locale.clone() {
                Some(locale) => {
                    self.read(Target::Reference { group_id, locale }, left)
                        .await
                }
                None => HostReply::Error(CANNOT_READ.to_owned()),
            },
            HostCall::Fetch { url, options } => match &self.fetch {
                Some(fetch) => fetch.send(url, options, left).await,
                None => HostReply::TypeError(NOT_ALLOWED.to_owned()),
            },
            HostCall::Secret(name) => {
                match self.secrets.as_ref().and_then(|values| values.get(&name)) {
                    Some(value) => HostReply::Json(json!(value).to_string()),
                    None => HostReply::Null,
                }
            }
        }
    }

    /// 記事を読む。読もうとした記事（見つからなかったものを含む）を、依存先として記録する。
    async fn read(&self, target: Target, left: Duration) -> HostReply {
        if let Ok(mut reads) = self.reads.lock() {
            reads.insert(match target {
                Target::Entry(id) => id,
                Target::Reference { group_id, .. } => group_id,
            });
        }
        match within(left, read_entry(self, target)).await {
            None => HostReply::TimeLimit,
            Some(Ok(Some(json))) => HostReply::Json(json),
            Some(Ok(None)) => HostReply::Null,
            Some(Err(e)) => {
                tracing::warn!(workspace_id = %self.db.workspace_id, "reading an entry for a function failed: {e:#}");
                HostReply::Error(CANNOT_READ.to_owned())
            }
        }
    }
}

/// 残りの時間だけ待つ。残っていなければ始めない。
async fn within<T>(left: Duration, work: impl Future<Output = T>) -> Option<T> {
    if left.is_zero() {
        return None;
    }
    tokio::time::timeout(left, work).await.ok()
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
    async fn send(&self, url: String, options: FetchOptions, left: Duration) -> HostReply {
        if !self.allows(&url) {
            return HostReply::TypeError(NOT_ALLOWED.to_owned());
        }
        let Some(request) = options.into_request(url) else {
            return HostReply::TypeError(INVALID_FETCH_OPTIONS.to_owned());
        };
        match within(left, self.egress.send(request)).await {
            None => HostReply::TimeLimit,
            Some(Ok(res)) => {
                let body = String::from_utf8_lossy(res.body.as_deref().unwrap_or_default());
                HostReply::Json(json!({ "status": res.status, "body": body }).to_string())
            }
            // 宛先や応答は出さず、種類だけを伝える
            Some(Err(e)) => HostReply::Error(format!("fetch failed: {}", e.code())),
        }
    }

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
