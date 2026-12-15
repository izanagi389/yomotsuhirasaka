//! 組織ごとのOIDCの接続先と、組織に割り当てたJITのドメイン（13-security.md「OIDC/SSO」の「組織の入口」、2026-12-15）。
//!
//! - 接続先は組織ごとに1つ。設定するのは組織の管理者。クライアントの秘密の値は暗号化して保存し、後から読み出させない。
//! - JITのドメインは、サーバー管理者だけが組織に割り当てる。1つのドメインは1つの組織にだけ。照合は完全一致で、
//!   インスタンスの接続先のJITのドメイン（`auth.oidc.jit_domains`）とも重ねない。
//! - 監査ログには、変えた項目の名前と、割り当てたドメインだけを残す。秘密の値は、応答・ログ・監査ログのどこにも出さない。
//! - 組織の入口でのログイン（JIT、招待、ひも付け、再認証）と、そのセッションの範囲は、この後の変更で加える。

use anyhow::Result;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit::{self, action};
use crate::config::Config;
use crate::keys::KeyRing;

/// 発行者の URL の長さの上限（文字数）。
pub const MAX_ISSUER_CHARS: usize = 2048;
/// クライアントIDの長さの上限（文字数）。
pub const MAX_CLIENT_ID_CHARS: usize = 255;
/// クライアントの秘密の値の長さの上限（文字数）。
pub const MAX_CLIENT_SECRET_CHARS: usize = 1024;
/// ドメインの長さの上限（DNS の名前の上限）。
const MAX_DOMAIN_CHARS: usize = 253;
/// 1つの組織に割り当てられるドメインの数の上限。
pub const MAX_DOMAINS_PER_ORGANIZATION: i64 = 100;

/// クライアントの秘密の値の暗号化に使う AAD（組織IDと用途）。
#[must_use]
pub fn secret_aad(organization: Uuid) -> Vec<u8> {
    let mut aad = b"organization-oidc-secret:".to_vec();
    aad.extend_from_slice(organization.as_bytes());
    aad
}

/// 管理APIで返す接続先（秘密の値は返さない）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub issuer: String,
    pub client_id: String,
    /// 最後に変えた時刻（RFC 3339、UTC）。
    pub updated_at: String,
}

/// 管理APIで返す組織の設定。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// 今の接続先（なければ null）。
    pub connection: Option<Connection>,
    /// 割り当てられたJITのドメイン（名前の順）。
    pub domains: Vec<String>,
}

/// 保存する接続先。`client_secret` が None なら、今の秘密の値を使い続ける。
pub struct Change {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
}

/// 保存や割り当てを断った理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// 組織がない（削除中を含む）。
    NotFound,
    /// 初めての設定か、発行者やクライアントIDを変えるのに、秘密の値がない。
    SecretRequired,
    /// ドメインが、ほかの組織に割り当てられている。
    DomainTaken,
    /// ドメインが、インスタンスの接続先のJITのドメインと重なる。
    DomainUsedByInstance,
    /// 組織に割り当てられるドメインの数の上限を超える。
    TooManyDomains,
    /// ドメインが割り当てられていない（外すとき）。
    DomainNotAssigned,
}

/// 組織の設定を読む。組織がなければ None。
pub async fn view(pool: &PgPool, organization: Uuid) -> Result<Option<View>> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.organizations WHERE id = $1 AND deleting_at IS NULL)",
    )
    .bind(organization)
    .fetch_one(pool)
    .await?;
    if !exists {
        return Ok(None);
    }
    let connection: Option<(String, String, String)> = sqlx::query_as(
        r#"SELECT issuer, client_id, to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
           FROM yomi.organization_oidc WHERE organization_id = $1"#,
    )
    .bind(organization)
    .fetch_optional(pool)
    .await?;
    Ok(Some(View {
        connection: connection.map(|(issuer, client_id, updated_at)| Connection {
            issuer,
            client_id,
            updated_at,
        }),
        domains: domains(pool, organization).await?,
    }))
}

async fn domains(pool: &PgPool, organization: Uuid) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT domain FROM yomi.organization_jit_domains WHERE organization_id = $1 ORDER BY domain",
    )
    .bind(organization)
    .fetch_all(pool)
    .await?)
}

/// 組織の行をロックして、組織があるかを確かめる（削除と同時の保存で、消えた組織に設定が残るのを防ぐ）。
async fn lock_organization(conn: &mut sqlx::PgConnection, organization: Uuid) -> Result<bool> {
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM yomi.organizations WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(organization)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(found.is_some())
}

/// 接続先を保存する（なければ作る）。値の形の検査は呼び出す側（管理API）で済ませておく。
pub async fn save(
    pool: &PgPool,
    keys: &KeyRing,
    organization: Uuid,
    user: Uuid,
    change: &Change,
) -> Result<Result<(), Rejected>> {
    let mut tx = pool.begin().await?;
    if !lock_organization(&mut tx, organization).await? {
        return Ok(Err(Rejected::NotFound));
    }
    let before: Option<(String, String)> = sqlx::query_as(
        "SELECT issuer, client_id FROM yomi.organization_oidc WHERE organization_id = $1",
    )
    .bind(organization)
    .fetch_optional(&mut *tx)
    .await?;
    // 発行者かクライアントIDを変えるときは、秘密の値も入れ直させる（別のIdPに古い秘密の値を送らない）
    let same_client = before
        .as_ref()
        .is_some_and(|(i, c)| *i == change.issuer && *c == change.client_id);
    if change.client_secret.is_none() && !same_client {
        return Ok(Err(Rejected::SecretRequired));
    }
    let sealed = match &change.client_secret {
        Some(secret) => Some(keys.encrypt(secret.as_bytes(), &secret_aad(organization))?),
        None => None,
    };
    // 組織の行をロックしてあるので、読んでから書くまでの間に、ほかの保存は割り込まない
    if before.is_some() {
        sqlx::query(
            "UPDATE yomi.organization_oidc SET issuer = $2, client_id = $3,
               client_secret = COALESCE($4, client_secret), updated_by = $5, updated_at = now()
             WHERE organization_id = $1",
        )
        .bind(organization)
        .bind(&change.issuer)
        .bind(&change.client_id)
        .bind(sealed.as_ref())
        .bind(user)
        .execute(&mut *tx)
        .await?;
    } else if let Some(sealed) = &sealed {
        sqlx::query(
            "INSERT INTO yomi.organization_oidc (organization_id, issuer, client_id, client_secret, updated_by)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(organization)
        .bind(&change.issuer)
        .bind(&change.client_id)
        .bind(sealed)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    }
    let fields = changed_fields(before.as_ref(), change);
    audit::record_in_organization(
        &mut *tx,
        organization,
        Some(user),
        action::ORGANIZATION_OIDC_CHANGED,
        &[organization],
        true,
        Some(&serde_json::json!({ "fields": fields })),
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(()))
}

/// 監査ログに残す、変えた項目の名前（値は残さない）。
fn changed_fields(before: Option<&(String, String)>, change: &Change) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if before.is_none_or(|(issuer, _)| *issuer != change.issuer) {
        fields.push("issuer");
    }
    if before.is_none_or(|(_, client_id)| *client_id != change.client_id) {
        fields.push("clientId");
    }
    if change.client_secret.is_some() {
        fields.push("clientSecret");
    }
    fields
}

/// 接続先を消す。組織がなければ Err(NotFound)。接続先がなければ何もしない。
pub async fn remove(pool: &PgPool, organization: Uuid, user: Uuid) -> Result<Result<(), Rejected>> {
    let mut tx = pool.begin().await?;
    if !lock_organization(&mut tx, organization).await? {
        return Ok(Err(Rejected::NotFound));
    }
    let removed = sqlx::query("DELETE FROM yomi.organization_oidc WHERE organization_id = $1")
        .bind(organization)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if removed > 0 {
        audit::record_in_organization(
            &mut *tx,
            organization,
            Some(user),
            action::ORGANIZATION_OIDC_REMOVED,
            &[organization],
            true,
            None,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Ok(()))
}

/// ドメインを正規化して検査する（小文字の ASCII の DNS の名前で、2つ以上のラベル）。
/// 国際化ドメイン名は、Punycode（`xn--`）の形で受け付ける。正しくなければ None。
#[must_use]
pub fn normalize_domain(raw: &str) -> Option<String> {
    let domain = raw.trim().to_ascii_lowercase();
    if domain.is_empty() || domain.len() > MAX_DOMAIN_CHARS {
        return None;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    let valid_label = |l: &&str| {
        (1..=63).contains(&l.len())
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    (labels.len() >= 2 && labels.iter().all(valid_label)).then_some(domain)
}

/// 組織にドメインを割り当てる（サーバー管理者の操作）。`domain` は [`normalize_domain`] を通したもの。
pub async fn assign_domain(
    pool: &PgPool,
    config: &Config,
    organization: Uuid,
    user: Uuid,
    domain: &str,
) -> Result<Result<(), Rejected>> {
    if config
        .auth
        .oidc
        .as_ref()
        .is_some_and(|oidc| oidc.jit_domains.iter().any(|d| d == domain))
    {
        return Ok(Err(Rejected::DomainUsedByInstance));
    }
    let mut tx = pool.begin().await?;
    if !lock_organization(&mut tx, organization).await? {
        return Ok(Err(Rejected::NotFound));
    }
    let owner: Option<Uuid> = sqlx::query_scalar(
        "SELECT organization_id FROM yomi.organization_jit_domains WHERE domain = $1",
    )
    .bind(domain)
    .fetch_optional(&mut *tx)
    .await?;
    match owner {
        Some(o) if o == organization => return Ok(Ok(())),
        Some(_) => return Ok(Err(Rejected::DomainTaken)),
        None => {}
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM yomi.organization_jit_domains WHERE organization_id = $1",
    )
    .bind(organization)
    .fetch_one(&mut *tx)
    .await?;
    if count >= MAX_DOMAINS_PER_ORGANIZATION {
        return Ok(Err(Rejected::TooManyDomains));
    }
    // 同じドメインを2つの組織へ同時に割り当てたときは、主キーで片方だけが通る
    let inserted = sqlx::query(
        "INSERT INTO yomi.organization_jit_domains (domain, organization_id, assigned_by)
         VALUES ($1, $2, $3) ON CONFLICT (domain) DO NOTHING",
    )
    .bind(domain)
    .bind(organization)
    .bind(user)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Ok(Err(Rejected::DomainTaken));
    }
    audit::record_in_organization(
        &mut *tx,
        organization,
        Some(user),
        action::ORGANIZATION_JIT_DOMAIN_ASSIGNED,
        &[organization],
        true,
        Some(&serde_json::json!({ "domain": domain })),
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(()))
}

/// 組織からドメインを外す（サーバー管理者の操作）。
pub async fn unassign_domain(
    pool: &PgPool,
    organization: Uuid,
    user: Uuid,
    domain: &str,
) -> Result<Result<(), Rejected>> {
    let mut tx = pool.begin().await?;
    if !lock_organization(&mut tx, organization).await? {
        return Ok(Err(Rejected::NotFound));
    }
    let removed = sqlx::query(
        "DELETE FROM yomi.organization_jit_domains WHERE domain = $1 AND organization_id = $2",
    )
    .bind(domain)
    .bind(organization)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if removed == 0 {
        return Ok(Err(Rejected::DomainNotAssigned));
    }
    audit::record_in_organization(
        &mut *tx,
        organization,
        Some(user),
        action::ORGANIZATION_JIT_DOMAIN_UNASSIGNED,
        &[organization],
        true,
        Some(&serde_json::json!({ "domain": domain })),
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_lowercase_dns_names() {
        assert_eq!(
            normalize_domain(" Example.COM "),
            Some("example.com".to_owned())
        );
        assert_eq!(
            normalize_domain("xn--r8jz45g.jp"),
            Some("xn--r8jz45g.jp".to_owned())
        );
        assert_eq!(
            normalize_domain("a-b.example.co.jp"),
            Some("a-b.example.co.jp".to_owned())
        );
        for bad in [
            "",
            "example",
            "user@example.com",
            "-a.example",
            "a-.example",
            "a..example",
            "example.com.",
            "*.example.com",
            "例え.jp",
            "a_b.example",
        ] {
            assert_eq!(normalize_domain(bad), None, "{bad}");
        }
        assert_eq!(normalize_domain(&format!("{}.com", "a".repeat(64))), None);
    }

    #[test]
    fn changed_fields_name_only_what_changed() {
        let change = |secret: Option<&str>| Change {
            issuer: "https://idp.example".to_owned(),
            client_id: "cms".to_owned(),
            client_secret: secret.map(str::to_owned),
        };
        assert_eq!(
            changed_fields(None, &change(Some("s"))),
            ["issuer", "clientId", "clientSecret"]
        );
        let before = ("https://idp.example".to_owned(), "cms".to_owned());
        assert_eq!(
            changed_fields(Some(&before), &change(Some("s"))),
            ["clientSecret"]
        );
        assert!(changed_fields(Some(&before), &change(None)).is_empty());
    }
}
