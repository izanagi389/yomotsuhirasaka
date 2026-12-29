//! 組織のSSO必須（13-security.md「OIDC/SSO」の「SSO必須」、INV-ORG-14・15、2026-12-28）。
//!
//! - 必須の組織に届くのは、その組織の入口でログインしたセッションと、そこで発行した個人トークンだけ。
//!   セッションやトークンは失効させず、届かない組織をリクエストのたびに読む（[`closed_to`]）。ほかの組織での使い方は変わらない。
//! - サーバー管理者（組織の入口を使っていないとき）は対象にしない。
//! - 例外に指定された人は、CMS側のパスキーで確かめたときだけ届く（`sso_exemptions`）。
//! - 有効にできるのは、その組織の入口のセッションでパスキーで確かめた管理者だけ。立場の確認は `http::admin_sso_required`。
//! - 今の接続先（秘密の値を含む）でログインし直した後でなければ、有効にできない（[`enable`]）。
//! - 有効な間は、接続先の変更と削除を断る（`organization_oidc`）。
//! - 配信用のAPIキーは対象にしない。有効にする前に、キーの数も見せて入れ替えを促す（[`impact`]）。

use anyhow::Result;
use serde::Serialize;
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use crate::audit::{self, action};
use crate::auth::session;
use crate::config::SessionConfig;
use crate::organization_oidc::lock_organization;

/// 照合するもの（例外の人が、パスキーで確かめたかを読むため）。
#[derive(Debug, Clone, Copy)]
pub enum Credential {
    Session(Uuid),
    PersonalToken(Uuid),
}

/// SSO必須のために届かない組織。所属しているかによらず、すべて返す（既定は通さない）。
/// 期限内の例外の人は、パスキーで確かめたセッションと、指定された後にそのセッションから発行したトークンなら通す。
/// 組織の入口のセッションとトークンが届くのは入口の組織だけ（`Current::reaches_organization`）で、そこは必ず通すので、空になる。
pub async fn closed_to(
    executor: impl PgExecutor<'_>,
    credential: Credential,
    entrance_organization_id: Option<Uuid>,
    is_server_admin: bool,
) -> Result<Vec<Uuid>> {
    if entrance_organization_id.is_some() || is_server_admin {
        return Ok(Vec::new());
    }
    let (session, token) = match credential {
        Credential::Session(id) => (Some(id), None),
        Credential::PersonalToken(id) => (None, Some(id)),
    };
    Ok(sqlx::query_scalar(
        "SELECT c.organization_id FROM yomi.organization_oidc c
         WHERE c.sso_required_since IS NOT NULL
           AND NOT EXISTS (
               SELECT 1 FROM yomi.sso_exemptions e
               WHERE e.organization_id = c.organization_id AND e.expires_at > now()
                 AND (EXISTS (SELECT 1 FROM yomi.sessions s
                              WHERE s.id = $1 AND s.user_id = e.user_id AND s.passkey_confirmed)
                      OR EXISTS (SELECT 1 FROM yomi.personal_tokens t
                                 WHERE t.id = $2 AND t.user_id = e.user_id AND t.passkey_confirmed
                                   AND t.created_at > e.designated_at)))",
    )
    .bind(session)
    .bind(token)
    .fetch_all(executor)
    .await?)
}

/// 組織がSSO必須か。
pub async fn is_required(executor: impl PgExecutor<'_>, organization: Uuid) -> Result<bool> {
    let required: Option<bool> = sqlx::query_scalar(
        "SELECT sso_required_since IS NOT NULL FROM yomi.organization_oidc WHERE organization_id = $1",
    )
    .bind(organization)
    .fetch_optional(executor)
    .await?;
    Ok(required.unwrap_or(false))
}

/// [`is_required`] と同じことを、トランザクションが終わるまで変わらないようにロックして確かめる。
pub async fn is_required_locked(conn: &mut sqlx::PgConnection, organization: Uuid) -> Result<bool> {
    let required: Option<bool> = sqlx::query_scalar(
        "SELECT sso_required_since IS NOT NULL FROM yomi.organization_oidc
         WHERE organization_id = $1 FOR SHARE",
    )
    .bind(organization)
    .fetch_optional(conn)
    .await?;
    Ok(required.unwrap_or(false))
}

/// ワークスペースの組織がSSO必須なら、有効にした時刻（timestamptz の文字列）。
/// 有効にする前に発行した、人に結び付かないもの（プレビュー用トークン）を使えなくするために使う。
/// 切り替えの確定と同時に発行されたものは残ることがあるが、長くても10分で切れる。
pub async fn since_of_workspace(
    executor: impl PgExecutor<'_>,
    workspace: Uuid,
) -> Result<Option<String>> {
    let since: Option<Option<String>> = sqlx::query_scalar(
        "SELECT c.sso_required_since::text
         FROM yomi.workspaces w JOIN yomi.organization_oidc c ON c.organization_id = w.organization_id
         WHERE w.id = $1",
    )
    .bind(workspace)
    .fetch_optional(executor)
    .await?;
    Ok(since.flatten())
}

/// 有効にすると起きること（有効にする前に見せる）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Impact {
    /// この組織で使えなくなる、所属者のログイン中のセッションの数。
    pub sessions: i64,
    /// この組織で使えなくなる、所属者の個人トークンの数。
    pub personal_tokens: i64,
    /// 組織の接続先のアカウントを、まだひも付けていない所属者の数。
    pub unlinked_members: i64,
    /// 有効にしても使えるままの、ワークスペースのAPIキーの数（入れ替えを促すため）。
    pub api_keys: i64,
}

/// 組織の設定。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub required: bool,
    /// 有効にした時刻（RFC 3339、UTC）。
    pub since: Option<String>,
    pub impact: Impact,
}

/// 組織の設定を読む。接続先がなければ、必須ではない。
pub async fn view(pool: &PgPool, session: &SessionConfig, organization: Uuid) -> Result<View> {
    let since: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT to_char(sso_required_since AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
           FROM yomi.organization_oidc WHERE organization_id = $1"#,
    )
    .bind(organization)
    .fetch_optional(pool)
    .await?;
    let since = since.flatten();
    Ok(View {
        required: since.is_some(),
        since,
        impact: impact(pool, session, organization).await?,
    })
}

/// 有効にしても届く、例外の人のものは数えない。
/// ほかの組織の入口のセッションとトークンは、もともとこの組織に届かないので数えない（ほかの組織への所属も推測させない）。
async fn impact(pool: &PgPool, session: &SessionConfig, organization: Uuid) -> Result<Impact> {
    let (sessions, personal_tokens, unlinked_members, api_keys) = sqlx::query_as(
        "WITH affected AS (
             SELECT u.id, e.designated_at AS exempt_since
             FROM yomi.organization_members om JOIN yomi.users u ON u.id = om.user_id
             LEFT JOIN yomi.sso_exemptions e
                 ON e.organization_id = om.organization_id AND e.user_id = om.user_id AND e.expires_at > now()
             WHERE om.organization_id = $1 AND NOT u.is_server_admin AND NOT u.disabled
         )
         SELECT
             (SELECT count(*) FROM yomi.sessions s JOIN affected a ON a.id = s.user_id
              WHERE s.entrance_organization_id IS NULL AND NOT s.mfa_pending
                AND s.revoked_at IS NULL AND s.expires_at > now()
                AND s.last_seen_at > now() - make_interval(secs => $2)
                AND NOT (s.passkey_confirmed AND a.exempt_since IS NOT NULL)),
             (SELECT count(*) FROM yomi.personal_tokens t JOIN affected a ON a.id = t.user_id
              WHERE t.entrance_organization_id IS NULL AND t.revoked_at IS NULL AND t.expires_at > now()
                AND NOT (t.passkey_confirmed AND coalesce(t.created_at > a.exempt_since, false))
                AND (t.organization_id = $1
                     OR t.workspace_ids && ARRAY(SELECT w.id FROM yomi.workspaces w WHERE w.organization_id = $1))),
             (SELECT count(*) FROM affected a
              WHERE a.exempt_since IS NULL
                AND NOT EXISTS (SELECT 1 FROM yomi.external_identities x
                                JOIN yomi.organization_oidc c ON c.organization_id = $1 AND c.issuer = x.issuer
                                WHERE x.user_id = a.id AND x.entrance_organization_id = $1)),
             (SELECT count(*) FROM yomi.api_keys k JOIN yomi.workspaces w ON w.id = k.workspace_id
              WHERE w.organization_id = $1 AND k.revoked_at IS NULL
                AND (k.expires_at IS NULL OR k.expires_at > now()))",
    )
    .bind(organization)
    .bind(f64::from(session.idle_timeout_seconds))
    .fetch_one(pool)
    .await?;
    Ok(Impact {
        sessions,
        personal_tokens,
        unlinked_members,
        api_keys,
    })
}

/// 切り替えを断った理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// 組織がない（削除中を含む）。
    NotFound,
    /// 接続先を最後に保存した後に始めたセッションではない。
    SignInAgain,
    /// 有効にする人のセッションが、操作の途中で失効した（接続先が変わったときなど）。
    SessionEnded,
}

/// 有効にする。`session` は操作する人の、その組織の入口のセッション。既に有効なら何もしない（有効にした時刻も変えない）。
/// 接続先を保存した後に始めたセッションだけを受け付ける。ログインできることを確かめていない接続先を必須にして、
/// 全員を締め出さないため（秘密の値だけの入れ替えでは、前のセッションが残る）。
pub async fn enable(
    pool: &PgPool,
    organization: Uuid,
    user: Uuid,
    session: Uuid,
) -> Result<Result<(), Rejected>> {
    let mut tx = pool.begin().await?;
    if !lock_organization(&mut tx, organization).await? {
        return Ok(Err(Rejected::NotFound));
    }
    if !signed_in_since_last_change(&mut tx, organization, session).await? {
        return Ok(Err(Rejected::SignInAgain));
    }
    let changed = sqlx::query(
        "UPDATE yomi.organization_oidc SET sso_required_since = clock_timestamp()
         WHERE organization_id = $1 AND sso_required_since IS NULL",
    )
    .bind(organization)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    if changed {
        record(&mut tx, organization, user, action::SSO_REQUIRED_ENABLED).await?;
    }
    // 接続先の行、セッションの行の順にロックする（所属者を外す操作や、接続先の変更と同じ順）
    if !session::lock_active(&mut *tx, session).await? {
        return Ok(Err(Rejected::SessionEnded));
    }
    tx.commit().await?;
    Ok(Ok(()))
}

/// 接続先を最後に保存した後に始めたセッションか。組織の行をロックしてから呼ぶ。
async fn signed_in_since_last_change(
    conn: &mut sqlx::PgConnection,
    organization: Uuid,
    session: Uuid,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.sessions s
                        JOIN yomi.organization_oidc c ON c.organization_id = s.entrance_organization_id
                        WHERE s.id = $2 AND c.organization_id = $1 AND s.created_at > c.updated_at)",
    )
    .bind(organization)
    .bind(session)
    .fetch_one(conn)
    .await?)
}

/// 無効にする。有効でなければ何もしない。
pub async fn disable(
    pool: &PgPool,
    organization: Uuid,
    user: Uuid,
) -> Result<Result<(), Rejected>> {
    let mut tx = pool.begin().await?;
    if !lock_organization(&mut tx, organization).await? {
        return Ok(Err(Rejected::NotFound));
    }
    let changed = sqlx::query(
        "UPDATE yomi.organization_oidc SET sso_required_since = NULL
         WHERE organization_id = $1 AND sso_required_since IS NOT NULL",
    )
    .bind(organization)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    if changed {
        record(&mut tx, organization, user, action::SSO_REQUIRED_DISABLED).await?;
    }
    tx.commit().await?;
    Ok(Ok(()))
}

/// 切り替えを組織の監査ログに残し、組織の管理者に知らせる。
async fn record(
    tx: &mut sqlx::PgConnection,
    organization: Uuid,
    user: Uuid,
    action: &'static str,
) -> Result<()> {
    audit::record_in_organization(
        tx,
        organization,
        Some(user),
        action,
        &[organization],
        true,
        None,
    )
    .await
}
