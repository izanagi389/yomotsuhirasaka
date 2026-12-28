//! 組織ごとのOIDCの接続先と、組織に割り当てたJITのドメイン（13-security.md「OIDC/SSO」の「組織の入口」、2026-12-15）。
//!
//! - 接続先は組織ごとに1つ。設定するのは組織の管理者。クライアントの秘密の値は暗号化して保存し、後から読み出させない。
//! - JITのドメインは、サーバー管理者だけが組織に割り当てる。1つのドメインは1つの組織にだけ。照合は完全一致で、
//!   インスタンスの接続先のJITのドメイン（`auth.oidc.jit_domains`）とも重ねない。
//! - 監査ログには、変えた項目の名前と、割り当てたドメインだけを残す。秘密の値は、応答・ログ・監査ログのどこにも出さない。
//! - 発行者かクライアントIDを変えるか、接続先を消すと、その入口のセッションと、そこで発行した個人トークンをすべて失効させる。
//!   ひも付けは残す（発行者ごとなので、別のIdPでは使えない）。秘密の値だけの入れ替えでは、何も失効させない。
//! - SSO必須の間は、秘密の値の入れ替えだけを受け付ける（INV-ORG-17。`sso_required`）。
//! - 組織の入口でのログイン（JIT、招待）・ひも付け・再認証は `http::admin_oidc`。

use anyhow::{Context as _, Result};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit::{self, action};
use crate::auth::{personal_tokens, session};
use crate::config::{Config, OidcConfig};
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
    /// SSO必須の間は、接続先を変えることも消すこともできない（INV-ORG-17）。
    SsoRequired,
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

/// ログインに使う組織の接続先。
pub struct Entrance {
    pub in_use: InUse,
    /// `display_name` と `jit_domains` は空（JITのドメインは [`jit_allows`] で、使うときに確かめる）。
    pub config: OidcConfig,
}

/// ログインに使っている接続先（途中で変わっていないかを、[`still_connected`] で確かめるため）。
#[derive(Debug, Clone)]
pub struct InUse {
    pub organization: Uuid,
    issuer: String,
    client_id: String,
}

/// 短い名前の組織に、接続先が設定されているか（設定されていれば、組織のID）。
pub async fn connected_organization(pool: &PgPool, slug: &str) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT o.id FROM yomi.organizations o JOIN yomi.organization_oidc c ON c.organization_id = o.id
         WHERE o.slug = $1 AND o.deleting_at IS NULL",
    )
    .bind(slug)
    .fetch_optional(pool)
    .await?)
}

/// 接続先が設定されている組織の、短い名前（設定されていなければ None）。
pub async fn connected_slug(
    executor: impl sqlx::PgExecutor<'_>,
    organization: Uuid,
) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT o.slug FROM yomi.organizations o JOIN yomi.organization_oidc c ON c.organization_id = o.id
         WHERE o.id = $1 AND o.deleting_at IS NULL",
    )
    .bind(organization)
    .fetch_optional(executor)
    .await?)
}

/// ログインに使う接続先を読む。組織がないか、接続先が設定されていなければ None。
pub async fn entrance(
    pool: &PgPool,
    keys: &KeyRing,
    organization: Uuid,
) -> Result<Option<Entrance>> {
    let row: Option<(String, String, Vec<u8>)> = sqlx::query_as(
        "SELECT c.issuer, c.client_id, c.client_secret
         FROM yomi.organizations o JOIN yomi.organization_oidc c ON c.organization_id = o.id
         WHERE o.id = $1 AND o.deleting_at IS NULL",
    )
    .bind(organization)
    .fetch_optional(pool)
    .await?;
    let Some((issuer, client_id, sealed)) = row else {
        return Ok(None);
    };
    let secret = keys
        .decrypt(&sealed, &secret_aad(organization))
        .context("decrypt the client secret of an organization's identity provider")?;
    Ok(Some(Entrance {
        in_use: InUse {
            organization,
            issuer: issuer.clone(),
            client_id: client_id.clone(),
        },
        config: OidcConfig {
            issuer,
            client_id,
            client_secret: String::from_utf8(secret)
                .context("the client secret is not valid UTF-8")?,
            display_name: String::new(),
            jit_domains: Vec::new(),
        },
    }))
}

/// IdP とやり取りする間に、接続先が変わったり消えたりしていないか。セッションやアカウントを作るトランザクションの中で呼ぶ。
/// 接続先の行をロックするので、確かめた後に変わったときは、変える側がこのセッションも失効させる。
/// 組織の行を先にロックするのは、組織の削除とロックの順をそろえるため。
pub async fn still_connected(conn: &mut sqlx::PgConnection, in_use: &InUse) -> Result<bool> {
    let active: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM yomi.organizations WHERE id = $1 AND deleting_at IS NULL FOR KEY SHARE",
    )
    .bind(in_use.organization)
    .fetch_optional(&mut *conn)
    .await?;
    if active.is_none() {
        return Ok(false);
    }
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT organization_id FROM yomi.organization_oidc
         WHERE organization_id = $1 AND issuer = $2 AND client_id = $3 FOR SHARE",
    )
    .bind(in_use.organization)
    .bind(&in_use.issuer)
    .bind(&in_use.client_id)
    .fetch_optional(conn)
    .await?;
    Ok(found.is_some())
}

/// 組織の入口で進んでいるログインが終わるのを待ち、トランザクションが終わるまで新しいログインを待たせる
/// （[`still_connected`] のロックとぶつかる）。所属者を外すときに使い、外した人のセッションを失効させそこねないようにする。
pub async fn pause_logins(conn: &mut sqlx::PgConnection, organization: Uuid) -> Result<()> {
    sqlx::query("SELECT 1 FROM yomi.organization_oidc WHERE organization_id = $1 FOR UPDATE")
        .bind(organization)
        .execute(conn)
        .await?;
    Ok(())
}

/// 組織の入口で、このメールアドレスのアカウントを新しく作ってよいか（INV-ORG-08・13）。
/// サーバー管理者が割り当てたドメインと、`@` より後ろが完全に一致するときだけ。
/// 後からインスタンスの接続先のJITのドメインにも加えられたときは、インスタンスの設定を優先し、ここでは作らない。
pub async fn jit_allows(
    executor: impl sqlx::PgExecutor<'_>,
    config: &Config,
    organization: Uuid,
    email: &str,
) -> Result<bool> {
    let Some((_, domain)) = email.rsplit_once('@') else {
        return Ok(false);
    };
    if used_by_instance(config, domain) {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.organization_jit_domains WHERE organization_id = $1 AND domain = $2)",
    )
    .bind(organization)
    .bind(domain)
    .fetch_one(executor)
    .await?)
}

fn used_by_instance(config: &Config, domain: &str) -> bool {
    config
        .auth
        .oidc
        .as_ref()
        .is_some_and(|oidc| oidc.jit_domains.iter().any(|d| d == domain))
}

/// 組織に割り当てたドメインのうち、インスタンスの接続先のJITのドメインと重なるもの（起動時に知らせる）。
pub async fn domains_shared_with_instance(pool: &PgPool, config: &Config) -> Result<Vec<String>> {
    let Some(oidc) = config.auth.oidc.as_ref() else {
        return Ok(Vec::new());
    };
    Ok(sqlx::query_scalar(
        "SELECT domain FROM yomi.organization_jit_domains WHERE domain = ANY($1) ORDER BY domain",
    )
    .bind(&oidc.jit_domains)
    .fetch_all(pool)
    .await?)
}

/// 組織の入口のセッション、そこで発行したトークン、ログインの途中の状態をすべて使えなくする。
async fn close_entrance(conn: &mut sqlx::PgConnection, organization: Uuid) -> Result<()> {
    session::revoke_entrance_of_everyone(&mut *conn, organization).await?;
    personal_tokens::revoke_entrance_of_everyone(&mut *conn, organization).await?;
    sqlx::query("DELETE FROM yomi.oidc_logins WHERE entrance_organization_id = $1")
        .bind(organization)
        .execute(conn)
        .await?;
    Ok(())
}

/// 組織の行をロックして、組織があるかを確かめる（削除と同時の保存で、消えた組織に設定が残るのを防ぐ）。
pub(crate) async fn lock_organization(
    conn: &mut sqlx::PgConnection,
    organization: Uuid,
) -> Result<bool> {
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM yomi.organizations WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(organization)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(found.is_some())
}

/// 組織がSSO必須か。組織の行をロックしてから呼ぶ（切り替えも同じ行をロックするので、確かめた後に変わらない）。
async fn sso_required(conn: &mut sqlx::PgConnection, organization: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.organization_oidc
                        WHERE organization_id = $1 AND sso_required_since IS NOT NULL)",
    )
    .bind(organization)
    .fetch_one(conn)
    .await?)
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
    let sso_required = sso_required(&mut tx, organization).await?;
    // 発行者かクライアントIDを変えるときは、秘密の値も入れ直させる（別のIdPに古い秘密の値を送らない）
    let same_client = before
        .as_ref()
        .is_some_and(|(i, c)| *i == change.issuer && *c == change.client_id);
    if sso_required && !same_client {
        return Ok(Err(Rejected::SsoRequired));
    }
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
    if before.is_some() && !same_client {
        close_entrance(&mut tx, organization).await?;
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
    if sso_required(&mut tx, organization).await? {
        return Ok(Err(Rejected::SsoRequired));
    }
    let removed = sqlx::query("DELETE FROM yomi.organization_oidc WHERE organization_id = $1")
        .bind(organization)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if removed > 0 {
        close_entrance(&mut tx, organization).await?;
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
    if used_by_instance(config, domain) {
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
