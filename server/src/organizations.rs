//! 組織（11-permissions-and-audit.md「組織」）。ワークスペースの上に置く層。
//!
//! すべてのワークスペースは、どれか1つの組織に属する。ワークスペースの所属は組織の所属を前提にし、
//! DBの外部キーで守る（移行 0045）。そのため、ワークスペースに所属させる前に [`add_member`] を呼ぶ。

use anyhow::{Context, Result};
use serde::Serialize;
use sqlx::PgExecutor;
use uuid::Uuid;

/// 既定の組織のID。移行で作り、消せない（インスタンスのIdPのJITで作った利用者の所属先。Q13）。
pub async fn default_id(executor: impl PgExecutor<'_>) -> Result<Uuid> {
    sqlx::query_scalar("SELECT id FROM yomi.organizations WHERE is_default")
        .fetch_optional(executor)
        .await?
        .context("the default organization is missing")
}

/// 利用者を組織の所属者にする。既に所属していれば何もせず、false を返す。
pub async fn add_member(
    executor: impl PgExecutor<'_>,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<bool> {
    let done = sqlx::query(
        "INSERT INTO yomi.organization_members (organization_id, user_id) VALUES ($1, $2)
         ON CONFLICT DO NOTHING",
    )
    .bind(organization_id)
    .bind(user_id)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 既定の組織に管理者がまだいなければ、この利用者を所属者かつ管理者にする。付けたら true。
/// 最初のサーバー管理者を既定の組織の管理者にするために使う（11-permissions-and-audit.md「組織とワークスペース」）。
pub async fn adopt_first_default_admin(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: Uuid,
) -> Result<bool> {
    // 同時に2人を作っても、両方が「管理者がいない」と見て管理者が2人にならないよう、トランザクションの間ロックする
    // （普段用のロールは組織の行を更新できないので、行のロックではなく助言ロックにする）
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('yomi:organizations:first-admin', 0))",
    )
    .execute(&mut **tx)
    .await?;
    let organization_id = default_id(&mut **tx).await?;
    let has_admin: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.organization_admins WHERE organization_id = $1)",
    )
    .bind(organization_id)
    .fetch_one(&mut **tx)
    .await?;
    if has_admin {
        return Ok(false);
    }
    add_member(&mut **tx, organization_id, user_id).await?;
    sqlx::query("INSERT INTO yomi.organization_admins (organization_id, user_id) VALUES ($1, $2)")
        .bind(organization_id)
        .bind(user_id)
        .execute(&mut **tx)
        .await?;
    Ok(true)
}

/// 組織があり、削除を始めていないか。
pub async fn is_active(executor: impl PgExecutor<'_>, organization_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.organizations WHERE id = $1 AND deleting_at IS NULL)",
    )
    .bind(organization_id)
    .fetch_one(executor)
    .await?)
}

/// 組織の管理者か。
pub async fn is_admin(
    executor: impl PgExecutor<'_>,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.organization_admins WHERE organization_id = $1 AND user_id = $2)",
    )
    .bind(organization_id)
    .bind(user_id)
    .fetch_one(executor)
    .await?)
}

/// 組織の短い名前（ログインの入口 `/admin/login?org=<slug>` で使う）として使えるか。DBの制約と同じ規則。
pub fn valid_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && bytes.first() != Some(&b'-')
        && bytes.last() != Some(&b'-')
}

/// 組織の表示名の長さの上限（DBの制約と同じ）。
pub const MAX_NAME_CHARS: usize = 200;

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control)
}

/// そのワークスペースの組織の管理者か。`within` があれば、その組織のワークスペースだけを見る
/// （組織の入口のセッション。INV-ORG-12）。`closed` は、SSO必須のために届かない組織（INV-ORG-14）。
pub async fn is_admin_of_workspace(
    executor: impl PgExecutor<'_>,
    workspace_id: Uuid,
    user_id: Uuid,
    within: Option<Uuid>,
    closed: &[Uuid],
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.workspaces w
                        JOIN yomi.organization_admins oa ON oa.organization_id = w.organization_id
                        WHERE w.id = $1 AND oa.user_id = $2
                          AND ($3::uuid IS NULL OR w.organization_id = $3)
                          AND w.organization_id <> ALL ($4))",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(within)
    .bind(closed)
    .fetch_one(executor)
    .await?)
}

/// 組織に所属しているか。
pub async fn is_member(
    executor: impl PgExecutor<'_>,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.organization_members WHERE organization_id = $1 AND user_id = $2)",
    )
    .bind(organization_id)
    .bind(user_id)
    .fetch_one(executor)
    .await?)
}

/// ワークスペースがその組織のものか。
pub async fn owns_workspace(
    executor: impl PgExecutor<'_>,
    organization_id: Uuid,
    workspace_id: Uuid,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.workspaces WHERE id = $1 AND organization_id = $2)",
    )
    .bind(workspace_id)
    .bind(organization_id)
    .fetch_one(executor)
    .await?)
}

/// 組織の管理者にする。組織の所属者でなければ false（所属は招待の承諾でだけ作る）。
pub async fn grant_admin(
    executor: impl PgExecutor<'_>,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<bool> {
    let done = sqlx::query(
        "INSERT INTO yomi.organization_admins (organization_id, user_id)
         SELECT organization_id, user_id FROM yomi.organization_members
         WHERE organization_id = $1 AND user_id = $2
         ON CONFLICT DO NOTHING",
    )
    .bind(organization_id)
    .bind(user_id)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 組織の管理者から外す。管理者でなければ false。
pub async fn revoke_admin(
    executor: impl PgExecutor<'_>,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<bool> {
    let done = sqlx::query(
        "DELETE FROM yomi.organization_admins WHERE organization_id = $1 AND user_id = $2",
    )
    .bind(organization_id)
    .bind(user_id)
    .execute(executor)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 組織の管理者を外す変更を、トランザクションの終わりまで待たせる。
/// 普段用のロールは `organization_admins` を更新できないので、行のロック（FOR UPDATE）ではなくアドバイザリーロックにする。
pub async fn lock_admins(conn: &mut sqlx::PgConnection, organization_id: Uuid) -> Result<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('yomi:organization-admins:' || $1::text, 0))",
    )
    .bind(organization_id)
    .execute(conn)
    .await?;
    Ok(())
}

/// その人を組織の管理者から外すと、組織の管理者がいなくなるか（2026-12-11、持ち主の判断: 最後の1人は外せない）。
/// 同時に別の管理者を外す変更に備えて、組織ごとのロック（[`lock_admins`]）を取ってから数える。
/// 管理者がもともといない組織（サーバー管理者が作ったばかりなど）や、管理者でない人なら false。
pub async fn is_last_admin(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    organization_id: Uuid,
    user_id: Uuid,
) -> Result<bool> {
    lock_admins(&mut *tx, organization_id).await?;
    let admins: Vec<Uuid> = sqlx::query_scalar(
        "SELECT user_id FROM yomi.organization_admins WHERE organization_id = $1",
    )
    .bind(organization_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(admins.len() == 1 && admins.contains(&user_id))
}

/// 組織のワークスペースのID（作った順）。
pub async fn workspace_ids(
    executor: impl PgExecutor<'_>,
    organization_id: Uuid,
) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM yomi.workspaces WHERE organization_id = $1 ORDER BY created_at, id",
    )
    .bind(organization_id)
    .fetch_all(executor)
    .await?)
}

/// 組織にワークスペースを1つ加えてよいか（ワークスペースを作るトランザクションの中で呼ぶ）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    Available,
    /// 組織がない、または削除を始めた。
    Gone,
    /// ワークスペースの数の上限に達した（INV-ORG-03）。
    LimitReached,
}

/// ワークスペースを1つ加えてよいかを確かめる。同じ組織への作成と削除の開始を、このトランザクションの終わりまで待たせる
/// （同時に作っても上限を超えないため。INV-ORG-03）。
pub async fn reserve_workspace(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    organization_id: Uuid,
) -> Result<Room> {
    lock_workspaces(tx, organization_id).await?;
    let row: Option<(Option<i32>, bool, i64)> = sqlx::query_as(
        "SELECT o.max_workspaces, o.deleting_at IS NOT NULL,
                (SELECT count(*) FROM yomi.workspaces w WHERE w.organization_id = o.id)
         FROM yomi.organizations o WHERE o.id = $1",
    )
    .bind(organization_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match row {
        None | Some((_, true, _)) => Room::Gone,
        Some((Some(max), false, count)) if count >= i64::from(max) => Room::LimitReached,
        Some(_) => Room::Available,
    })
}

/// 組織のワークスペースの作成と削除の開始を、1つずつにする助言ロック（トランザクションの終わりまで）。
async fn lock_workspaces(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    organization_id: Uuid,
) -> Result<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('yomi:organization-workspaces:' || $1::text, 0))",
    )
    .bind(organization_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// 組織の削除を始める（以後、その組織にワークスペースを作らない）。組織がなければ false。
pub async fn begin_deletion(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    organization_id: Uuid,
) -> Result<bool> {
    lock_workspaces(tx, organization_id).await?;
    let done = sqlx::query(
        "UPDATE yomi.organizations SET deleting_at = coalesce(deleting_at, now()) WHERE id = $1",
    )
    .bind(organization_id)
    .execute(&mut **tx)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// 本人が所属している組織（管理画面が、組織の名前と、組織の入口を使えるかを出すため）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
// 応答の項目をそのまま持つ（それぞれ独立した状態で、まとめると意味が読み取りにくくなる）
#[allow(clippy::struct_excessive_bools)]
pub struct Own {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    /// 本人がこの組織の管理者か（SSOでのログインが必要な間は、常に false）。
    pub is_admin: bool,
    /// 組織の接続先（IdP）が設定されているか。
    pub sso_enabled: bool,
    /// SSO必須のため、この組織の入口でログインし直さないと届かないか（INV-ORG-14）。
    pub sso_sign_in_required: bool,
    /// SSO必須の、期限内の例外に指定されているか。`sso_sign_in_required` なら、CMS側のパスキーで確かめれば届く。
    pub sso_exempt: bool,
}

/// 本人が所属している組織（既定の組織が先、あとは作った順）。`within` があれば、その組織だけ（組織の入口のセッション。INV-ORG-12）。
/// `closed` はSSO必須のために届かない組織で、名前と、SSOでのログインが必要なことだけを知らせる。
pub async fn own(
    executor: impl PgExecutor<'_>,
    user_id: Uuid,
    within: Option<Uuid>,
    closed: &[Uuid],
) -> Result<Vec<Own>> {
    let rows: Vec<(Uuid, String, String, bool, bool, bool)> = sqlx::query_as(
        "SELECT o.id, o.slug, o.name,
                EXISTS (SELECT 1 FROM yomi.organization_admins a
                        WHERE a.organization_id = o.id AND a.user_id = m.user_id) AS is_admin,
                EXISTS (SELECT 1 FROM yomi.organization_oidc c WHERE c.organization_id = o.id) AS sso_enabled,
                EXISTS (SELECT 1 FROM yomi.sso_exemptions e
                        WHERE e.organization_id = o.id AND e.user_id = m.user_id AND e.expires_at > now()) AS sso_exempt
         FROM yomi.organization_members m JOIN yomi.organizations o ON o.id = m.organization_id
         WHERE m.user_id = $1 AND o.deleting_at IS NULL AND ($2::uuid IS NULL OR o.id = $2)
         ORDER BY o.is_default DESC, o.created_at, o.id",
    )
    .bind(user_id)
    .bind(within)
    .fetch_all(executor)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, slug, name, is_admin, sso_enabled, sso_exempt)| {
            let sso_sign_in_required = closed.contains(&id);
            Own {
                id,
                slug,
                name,
                is_admin: is_admin && !sso_sign_in_required,
                sso_enabled,
                sso_sign_in_required,
                sso_exempt,
            }
        })
        .collect())
}

/// 利用者が所属している組織のID。
pub async fn of_user(executor: impl PgExecutor<'_>, user_id: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT organization_id FROM yomi.organization_members WHERE user_id = $1 ORDER BY organization_id",
    )
    .bind(user_id)
    .fetch_all(executor)
    .await?)
}
