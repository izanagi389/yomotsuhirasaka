//! CLI用の個人トークン（Q91, Q110, Q119）。
//!
//! - 形は `yomi_pat_<ランダムな43文字>`。発行時に一度だけ渡し、DBにはハッシュだけを保存する（INV-KEY-01）。
//! - 有効期限は必須（最長の日数は範囲で決まる。[`Lifetime`]）。範囲と、使えるワークスペースを発行時に決める。
//! - 有効な権限は、トークンの範囲と、リクエストの時点での本人のロールの重なりだけ。
//!   本人がワークスペースから外されたり、無効にされたりしたら、直ちに使えなくなる（照合のたびに確かめる）。
//! - `Authorization: Bearer` でだけ受け付ける。URLに載ったものは拒否する（INV-AUTH-11）。

use anyhow::Result;
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use super::session::{Current, Reach, TokenGrant};
use super::token;

/// 個人トークンの接頭辞。URLに載ったかどうかの検査にも使う。
pub const PREFIX: &str = "yomi_pat_";
/// 配信APIのキーの接頭辞（キーは次の段階で追加する。URLの検査はここで先に行う）。
pub const API_KEY_PREFIX: &str = "yomi_key_";
/// 使った時刻の記録の間隔（秒）。毎回は書き込まない。
const TOUCH_INTERVAL_SECONDS: f64 = 60.0;

/// トークンの範囲。
pub const SCOPES: [&str; 4] = ["read", "write", DEPLOY_SCOPE, MCP_DRAFT_SCOPE];
/// テンプレートのデプロイの範囲。ほかの範囲と混ぜられない（漏れたときの影響を分ける）。
pub const DEPLOY_SCOPE: &str = "deploy";
/// MCP で下書きを書く範囲。ほかの範囲と混ぜられず、MCP だけに使える（INV-MCP-05）。
pub const MCP_DRAFT_SCOPE: &str = "mcp-draft";

/// 有効期限の日数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifetime {
    /// 指定しないときの日数。
    pub default_days: i32,
    /// 最長の日数。
    pub max_days: i32,
}

impl Lifetime {
    /// 範囲ごとの日数。
    pub fn of(scopes: &[String]) -> Self {
        let has = |scope: &str| scopes.iter().any(|s| s == scope);
        let (default_days, max_days) = if has(DEPLOY_SCOPE) {
            // デプロイはサーバーの上でコードを動かす権限と同じなので短くする
            (30, 30)
        } else if has(MCP_DRAFT_SCOPE) {
            // AIエージェントに渡すので短くする（13-security.md「MCP」）
            (30, 90)
        } else {
            (90, 365)
        };
        Self {
            default_days,
            max_days,
        }
    }
}

/// 新しく発行したトークン。`secret` はこの場でだけ手に入る。
pub struct Issued {
    pub id: Uuid,
    pub secret: String,
    pub expires_at: String,
}

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;

/// 有効期限の誤り。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpiryError {
    /// 時刻として読めない。
    Invalid,
    /// 過去、または最長の日数より先。
    OutOfRange,
}

/// 有効期限を確かめる（時刻の解釈と比較はPostgreSQLで行う）。`expires_at` は RFC 3339 の時刻。
pub async fn check_expiry<'e>(
    executor: impl PgExecutor<'e>,
    expires_at: &str,
    max_days: i32,
) -> Result<Result<(), ExpiryError>> {
    if !crate::timefmt::is_rfc3339(expires_at) {
        return Ok(Err(ExpiryError::Invalid));
    }
    let checked = sqlx::query_scalar::<_, bool>(
        "SELECT $1::timestamptz > now() AND $1::timestamptz <= now() + make_interval(days => $2)",
    )
    .bind(expires_at)
    .bind(max_days)
    .fetch_one(executor)
    .await;
    match checked {
        Ok(true) => Ok(Ok(())),
        Ok(false) => Ok(Err(ExpiryError::OutOfRange)),
        // 22007: invalid_datetime_format、22008: datetime_field_overflow
        Err(e)
            if e.as_database_error()
                .and_then(sqlx::error::DatabaseError::code)
                .is_some_and(|c| c == "22007" || c == "22008") =>
        {
            Ok(Err(ExpiryError::Invalid))
        }
        Err(e) => Err(e.into()),
    }
}

/// 発行するトークンの範囲。
pub struct Scope<'a> {
    pub scopes: &'a [String],
    pub workspaces: &'a [Uuid],
    /// デプロイの範囲のトークンだけが選ぶ組織。
    pub organization_id: Option<Uuid>,
    /// 組織の入口のセッションから発行するときの、入口の組織。使えるのもその組織の中だけになる（INV-ORG-12）。
    pub entrance_organization_id: Option<Uuid>,
    /// CMS側のパスキーで確かめたセッションから発行するか（SSO必須の例外の人のトークンは、これが要る。INV-ORG-14）。
    pub passkey_confirmed: bool,
}

/// トークンを発行する。有効期限は [`check_expiry`] で確かめておくこと。
pub async fn issue<'e>(
    executor: impl PgExecutor<'e>,
    user_id: Uuid,
    name: &str,
    scope: Scope<'_>,
    expires_at: &str,
) -> Result<Issued> {
    let secret = format!("{PREFIX}{}", token::generate());
    let id = Uuid::new_v4();
    let display_prefix: String = secret.chars().take(PREFIX.len() + 4).collect();
    let expires_at: String = sqlx::query_scalar(crate::sql!(
        "INSERT INTO yomi.personal_tokens (id, user_id, name, token_hash, display_prefix, scopes, workspace_ids, organization_id, entrance_organization_id, passkey_confirmed, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::timestamptz)
         RETURNING to_char(expires_at AT TIME ZONE 'UTC', {RFC3339})"
    ))
    .bind(id)
    .bind(user_id)
    .bind(name)
    .bind(token::digest(&secret))
    .bind(&display_prefix)
    .bind(scope.scopes)
    .bind(scope.workspaces)
    .bind(scope.organization_id)
    .bind(scope.entrance_organization_id)
    .bind(scope.passkey_confirmed)
    .bind(expires_at)
    .fetch_one(executor)
    .await?;
    Ok(Issued {
        id,
        secret,
        expires_at,
    })
}

/// 一覧に出す情報（秘密の値は含めない）。
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: Uuid,
    pub name: String,
    pub display_prefix: String,
    pub scopes: Vec<String>,
    pub workspace_ids: Vec<Uuid>,
    /// デプロイの範囲のトークンが選んだ組織。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization_id: Option<Uuid>,
    pub created_at: String,
    pub expires_at: String,
    pub last_used_at: Option<String>,
}

type SummaryRow = (
    Uuid,
    String,
    String,
    Vec<String>,
    Vec<Uuid>,
    Option<Uuid>,
    String,
    String,
    Option<String>,
);

/// 本人の有効なトークンの一覧。組織の入口のセッションには、同じ入口で発行したものだけを出す。
/// SSO必須のために届かない組織のワークスペースは、選んだワークスペースから除いて出す（INV-ORG-14）。
pub async fn list(pool: &PgPool, current: &Current) -> Result<Vec<Summary>> {
    let rows: Vec<SummaryRow> = sqlx::query_as(crate::sql!(
        "SELECT id, name, display_prefix, scopes,
                ARRAY(SELECT chosen.id FROM unnest(workspace_ids) WITH ORDINALITY AS chosen (id, position)
                      WHERE NOT EXISTS (SELECT 1 FROM yomi.workspaces w
                                        WHERE w.id = chosen.id AND w.organization_id = ANY ($3))
                      ORDER BY chosen.position),
                organization_id,
                to_char(created_at AT TIME ZONE 'UTC', {RFC3339}),
                to_char(expires_at AT TIME ZONE 'UTC', {RFC3339}),
                to_char(last_used_at AT TIME ZONE 'UTC', {RFC3339})
         FROM yomi.personal_tokens
         WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > now()
           AND ($2::uuid IS NULL OR entrance_organization_id = $2)
         ORDER BY created_at DESC"
    ))
    .bind(current.user_id)
    .bind(current.entrance_organization_id)
    .bind(&current.closed_organizations)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                id,
                name,
                display_prefix,
                scopes,
                workspace_ids,
                organization_id,
                created_at,
                expires_at,
                last_used_at,
            )| Summary {
                id,
                name,
                display_prefix,
                scopes,
                workspace_ids,
                organization_id,
                created_at,
                expires_at,
                last_used_at,
            },
        )
        .collect())
}

/// 本人のトークンを失効させる。本人のもの（組織の入口のセッションなら、同じ入口で発行したもの）でなければ false。
pub async fn revoke(
    executor: impl sqlx::PgExecutor<'_>,
    current: &Current,
    id: Uuid,
) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE yomi.personal_tokens SET revoked_at = now()
         WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL
           AND ($3::uuid IS NULL OR entrance_organization_id = $3)",
    )
    .bind(id)
    .bind(current.user_id)
    .bind(current.entrance_organization_id)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 組織から外した利用者の、その組織の入口で発行したトークンをすべて失効させる（`session::revoke_entrance` と同じ理由）。
pub async fn revoke_entrance<'e>(
    executor: impl PgExecutor<'e>,
    user_id: Uuid,
    organization_id: Uuid,
) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.personal_tokens SET revoked_at = now()
         WHERE user_id = $1 AND entrance_organization_id = $2 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .bind(organization_id)
    .execute(executor)
    .await?;
    Ok(())
}

/// 組織の入口で発行したトークンを、全員分すべて失効させる（組織の接続先を変えたか、消したとき。前の IdP で偽のログインをして
/// 作ったトークンを残さない）。
pub async fn revoke_entrance_of_everyone<'e>(
    executor: impl PgExecutor<'e>,
    organization_id: Uuid,
) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.personal_tokens SET revoked_at = now()
         WHERE entrance_organization_id = $1 AND revoked_at IS NULL",
    )
    .bind(organization_id)
    .execute(executor)
    .await?;
    Ok(())
}

/// 利用者のトークンをすべて失効させる（リセットの完了、サーバー上の復旧のコマンド、利用者を止めるとき）。
pub async fn revoke_all<'e>(executor: impl sqlx::PgExecutor<'e>, user_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.personal_tokens SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .execute(executor)
    .await?;
    Ok(())
}

type ResolvedRow = (
    Uuid,
    Vec<String>,
    Vec<Uuid>,
    Option<Uuid>,
    bool,
    Uuid,
    String,
    bool,
    bool,
    Option<String>,
    Option<Uuid>,
);

/// `Authorization: Bearer` で受け取ったトークンを照合する。無効なら None。
pub async fn resolve(pool: &PgPool, presented: &str) -> Result<Option<Current>> {
    if !presented.starts_with(PREFIX) {
        return Ok(None);
    }
    let row: Option<ResolvedRow> = sqlx::query_as(
        crate::sql!(
        "SELECT t.id, t.scopes, t.workspace_ids, t.organization_id,
                t.last_used_at IS NULL OR t.last_used_at < now() - make_interval(secs => $2),
                u.id, u.email, u.is_server_admin AND t.entrance_organization_id IS NULL, {}, u.locale,
                t.entrance_organization_id
         FROM yomi.personal_tokens t JOIN yomi.users u ON u.id = t.user_id
         WHERE t.token_hash = $1 AND t.revoked_at IS NULL AND t.expires_at > now() AND NOT u.disabled
           AND (t.entrance_organization_id IS NULL
                OR EXISTS (SELECT 1 FROM yomi.organization_members om
                           WHERE om.organization_id = t.entrance_organization_id AND om.user_id = u.id))",
        crate::auth::mfa::MFA_ENABLED_U
    ),
    )
    .bind(token::digest(presented))
    .bind(TOUCH_INTERVAL_SECONDS)
    .fetch_optional(pool)
    .await?;
    let Some((
        token_id,
        scopes,
        workspaces,
        organization_id,
        stale,
        user_id,
        email,
        is_server_admin,
        mfa_enabled,
        locale,
        entrance_organization_id,
    )) = row
    else {
        return Ok(None);
    };
    if stale {
        sqlx::query("UPDATE yomi.personal_tokens SET last_used_at = now() WHERE id = $1")
            .bind(token_id)
            .execute(pool)
            .await?;
    }
    let closed_organizations = crate::sso_required::closed_to(
        pool,
        crate::sso_required::Credential::PersonalToken(token_id),
        entrance_organization_id,
        is_server_admin,
    )
    .await?;
    Ok(Some(Current::from_token(
        user_id,
        email,
        is_server_admin,
        mfa_enabled,
        locale.and_then(|l| l.parse().ok()),
        Reach {
            entrance_organization_id,
            closed_organizations,
        },
        TokenGrant {
            token_id,
            scopes,
            workspaces,
            organization_id,
        },
    )))
}

/// URLのクエリに、キーやトークンらしい値が含まれているか（INV-AUTH-11）。
/// パーセントエンコードされていても見つけられるよう、`%5F`（`_`）を戻してから探す。
pub fn credential_in_query(query: &str) -> bool {
    let lower = query.to_ascii_lowercase().replace("%5f", "_");
    lower.contains(PREFIX)
        || lower.contains(API_KEY_PREFIX)
        || lower.contains(crate::content::previews::PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifetimes_depend_on_the_scope() {
        let days = |scopes: &[&str]| {
            let scopes: Vec<String> = scopes.iter().map(|s| (*s).to_owned()).collect();
            let l = Lifetime::of(&scopes);
            (l.default_days, l.max_days)
        };
        assert_eq!(days(&["read", "write"]), (90, 365));
        assert_eq!(days(&["deploy"]), (30, 30));
        assert_eq!(days(&["mcp-draft"]), (30, 90));
    }

    #[test]
    fn credentials_in_urls_are_detected() {
        assert!(credential_in_query("token=yomi_pat_abc"));
        assert!(credential_in_query("x=1&access_token=YOMI_PAT_abc"));
        assert!(credential_in_query("key=yomi%5Fkey%5Fabc"));
        assert!(credential_in_query("api_key=yomi_key_abc"));
        assert!(!credential_in_query("q=hello&page=2"));
        assert!(!credential_in_query(""));
    }
}
