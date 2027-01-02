//! ワークスペースのロールと、操作の可否の判定（Q76, Q90, Q101, Q121, Q122）。
//!
//! - ロールはリクエストのたびに `yomi.memberships` と照合する（セッションに保存した値を信用しない）。
//! - 所属していないワークスペースは、存在しないものと同じに見せる（404）。
//! - サーバー管理者とワークスペースの管理者は、多要素認証を設定していないと管理操作ができない（INV-AUTH-05）。
//! - サーバー管理者は、所属していないワークスペースも操作できる。その操作はワークスペースの監査ログに残す（Q122）。
//! - 重い権限は、ロールの既定に加えて、管理者が個人に追加で付与できる（Q76）。付与もリクエストのたびに照合する。

use std::fmt;
use std::str::FromStr;

use anyhow::Result;
use sqlx::PgPool;
use uuid::Uuid;

use crate::auth::session::Current;

/// ワークスペースの固定のロール。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    Editor,
    Author,
    Viewer,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Editor => "editor",
            Role::Author => "author",
            Role::Viewer => "viewer",
        }
    }

    /// 記事を作成・保存できるロールか（Q192）。
    pub fn can_edit(self) -> bool {
        match self {
            Role::Admin | Role::Editor | Role::Author => true,
            Role::Viewer => false,
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Role {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        match s {
            "admin" => Ok(Role::Admin),
            "editor" => Ok(Role::Editor),
            "author" => Ok(Role::Author),
            "viewer" => Ok(Role::Viewer),
            _ => Err(()),
        }
    }
}

/// 個人に追加で付与できる権限（11-permissions-and-audit.md「ロールと権限」、Q76, Q190）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// 所属者の一覧の閲覧（M1）。
    ViewMembers,
    /// 質問ログの閲覧。どのロールにも既定では付けない（INV-PERM-02）。
    ViewQuestionLog,
    /// LLMの接続設定と予算の変更。
    ManageLlm,
    /// サイトの方針に関わるスイッチ（学習への利用の拒否、外部AI向けの素材に含める、チャットボットの対象）。
    PolicySwitches,
    /// 訂正としての公開と、確認済みの記録。
    Corrections,
    /// 編集の引き継ぎ。
    TakeOverEditing,
    /// テンプレートの切り替え。どのロールにも既定では付けず、付与できるのはサーバー管理者だけ（INV-SCH-09）。
    SwitchTemplate,
}

impl Permission {
    pub const ALL: [Permission; 7] = [
        Permission::ViewMembers,
        Permission::ViewQuestionLog,
        Permission::ManageLlm,
        Permission::PolicySwitches,
        Permission::Corrections,
        Permission::TakeOverEditing,
        Permission::SwitchTemplate,
    ];

    /// 重い権限（管理APIの `grants`・`permissions` で扱うもの。所属者の一覧の閲覧は `canViewMembers` で扱う）。
    pub fn is_heavy(self) -> bool {
        self != Permission::ViewMembers
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Permission::ViewMembers => "viewMembers",
            Permission::ViewQuestionLog => "viewQuestionLog",
            Permission::ManageLlm => "manageLlm",
            Permission::PolicySwitches => "policySwitches",
            Permission::Corrections => "corrections",
            Permission::TakeOverEditing => "takeOverEditing",
            Permission::SwitchTemplate => "switchTemplate",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }

    /// 付与と取り消しをサーバー管理者だけが行える権限か。
    pub fn server_admin_grants_only(self) -> bool {
        self == Permission::SwitchTemplate
    }

    /// ロールが既定で持つか。
    pub fn role_default(self, role: Role) -> bool {
        match self {
            Permission::ViewMembers | Permission::ManageLlm | Permission::PolicySwitches => {
                role == Role::Admin
            }
            Permission::ViewQuestionLog | Permission::SwitchTemplate => false,
            Permission::Corrections | Permission::TakeOverEditing => {
                matches!(role, Role::Admin | Role::Editor)
            }
        }
    }

    /// 組織の管理者が、ロールなしで持つか（Q9・Q14）。記事の中身や訪問者の質問に触れる権限（質問ログ・訂正・
    /// 編集の引き継ぎ）は、自分にロールを付けたときだけ。テンプレートの切り替えはサーバー管理者が付与するものだけ。
    pub fn organization_admin_default(self) -> bool {
        matches!(
            self,
            Permission::ViewMembers | Permission::ManageLlm | Permission::PolicySwitches
        )
    }

    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// 個人に付与した権限の集まり。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Grants(u8);

impl Grants {
    /// DBの値（名前の配列）から。知らない名前は無視する（DBの制約で入らない）。
    pub fn from_names<S: AsRef<str>>(names: &[S]) -> Self {
        Grants(
            names
                .iter()
                .filter_map(|n| Permission::parse(n.as_ref()))
                .fold(0, |acc, p| acc | p.bit()),
        )
    }

    pub fn contains(self, p: Permission) -> bool {
        self.0 & p.bit() != 0
    }

    #[must_use]
    pub fn with(self, p: Permission, on: bool) -> Self {
        Grants(if on {
            self.0 | p.bit()
        } else {
            self.0 & !p.bit()
        })
    }

    /// DBに書く値（名前の配列）。
    pub fn names(self) -> Vec<&'static str> {
        Permission::ALL
            .into_iter()
            .filter(|p| self.contains(*p))
            .map(Permission::as_str)
            .collect()
    }
}

/// 操作を拒否する理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// 所属していない（存在を知らせない）。
    NotFound,
    /// 所属しているが、ロールが足りない。
    Forbidden,
    /// 管理操作に必要な多要素認証を設定していない。
    MfaRequired,
    /// 組織の入口でログインしたセッションではできない（ほかの手段でログインし直す。INV-ORG-12）。
    OrganizationSession,
}

/// あるワークスペースに対する、ログイン中の利用者の立場。
#[derive(Debug, Clone, Copy)]
pub struct Access {
    pub workspace_id: Uuid,
    /// 所属しているときのロール。
    pub role: Option<Role>,
    /// サーバー管理者として操作しているか。
    pub server_admin: bool,
    /// 個人に付与した権限（所属しているとき）。
    pub grants: Grants,
    /// そのワークスペースの組織の管理者として扱うか（`administration` を通したときだけ立つ。Q9）。
    pub organization_admin: bool,
}

impl Access {
    /// 権限を持つか（ロールの既定か、個人への付与）。所属していないサーバー管理者は、質問ログの閲覧のほかはすべて持つ。
    pub fn has(&self, p: Permission) -> bool {
        if self.grants.contains(p) || (self.organization_admin && p.organization_admin_default()) {
            return true;
        }
        match self.role {
            Some(role) => p.role_default(role),
            None => self.server_admin && p != Permission::ViewQuestionLog,
        }
    }

    /// 持っている重い権限の名前（管理画面が操作を出し分けるため）。
    pub fn heavy_permissions(&self) -> Vec<&'static str> {
        Permission::ALL
            .into_iter()
            .filter(|p| p.is_heavy() && self.has(*p))
            .map(Permission::as_str)
            .collect()
    }
}

/// ログイン中の利用者が所属しているときのロールと、個人に付与した権限。
/// 組織の入口のセッションでは、入口の組織のワークスペースへの所属だけを見る（INV-ORG-12）。
/// SSO必須のために届かない組織のワークスペースには、所属していないものとして扱う（INV-ORG-14）。
async fn membership(
    pool: &PgPool,
    workspace_id: Uuid,
    current: &Current,
) -> Result<Option<(Role, Grants)>> {
    let row: Option<(String, Vec<String>)> = sqlx::query_as(
        "SELECT role, grants FROM yomi.memberships
         WHERE workspace_id = $1 AND user_id = $2 AND ($3::uuid IS NULL OR organization_id = $3)
           AND organization_id <> ALL ($4)",
    )
    .bind(workspace_id)
    .bind(current.user_id)
    .bind(current.entrance_organization_id)
    .bind(&current.closed_organizations)
    .fetch_optional(pool)
    .await?;
    Ok(row.and_then(|(r, g)| Some((r.parse().ok()?, Grants::from_names(&g)))))
}

/// ログイン中の利用者の、ワークスペースでのロール。操作の対象の利用者のロールは [`role_in`] で読む。
/// 組織の入口のセッションでは、入口の組織の外のワークスペースには所属していないものとして扱う。
pub async fn own_role_in(
    pool: &PgPool,
    workspace_id: Uuid,
    current: &Current,
) -> Result<Option<Role>> {
    Ok(membership(pool, workspace_id, current)
        .await?
        .map(|(role, _)| role))
}

/// 操作で組織を省略したときの組織: 組織の入口のセッションならその組織、そうでなければ既定の組織
/// （組織を1つしか使わない導入では、組織を意識せずに使える）。
pub async fn default_organization(pool: &PgPool, current: &Current) -> Result<Uuid> {
    match current.entrance_organization_id {
        Some(id) => Ok(id),
        None => crate::organizations::default_id(pool).await,
    }
}

/// ログイン中の利用者が、その組織の管理者か。組織の入口のセッションでは、入口の組織だけ。
pub async fn administers_organization(
    pool: &PgPool,
    organization_id: Uuid,
    current: &Current,
) -> Result<bool> {
    Ok(current.reaches_organization(organization_id)
        && crate::organizations::is_admin(pool, organization_id, current.user_id).await?)
}

/// ログイン中の利用者が、そのワークスペースの組織の管理者か。組織の入口のセッションでは、入口の組織だけ。
async fn administers_organization_of(
    pool: &PgPool,
    workspace_id: Uuid,
    current: &Current,
) -> Result<bool> {
    crate::organizations::is_admin_of_workspace(
        pool,
        workspace_id,
        current.user_id,
        current.entrance_organization_id,
        &current.closed_organizations,
    )
    .await
}

/// 操作の対象の利用者の、ワークスペースでのロール。ログイン中の本人のロールは [`own_role_in`] で読む。
pub async fn role_in(pool: &PgPool, workspace_id: Uuid, user_id: Uuid) -> Result<Option<Role>> {
    let role: Option<String> = sqlx::query_scalar(
        "SELECT role FROM yomi.memberships WHERE workspace_id = $1 AND user_id = $2",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(role.and_then(|r| r.parse().ok()))
}

/// 利用者が今もワークスペースの記事を編集できるか（記事を編集できるロールでの所属か、サーバー管理者）。無効にした利用者は、
/// どちらでもできない。発行した人の立場に頼るもの（プレビュー用トークン）を、使うたびに照合するために使う（原則3）。
/// ログイン中の本人の操作の可否は [`member`] で判定する。
pub async fn user_can_edit(pool: &PgPool, workspace_id: Uuid, user_id: Uuid) -> Result<bool> {
    let row: Option<(bool, Option<String>)> = sqlx::query_as(
        "SELECT u.is_server_admin, m.role
         FROM yomi.users u
         LEFT JOIN yomi.memberships m ON m.user_id = u.id AND m.workspace_id = $1
         WHERE u.id = $2 AND NOT u.disabled",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some_and(|(server_admin, role)| {
        server_admin
            || role
                .and_then(|r| r.parse().ok())
                .is_some_and(Role::can_edit)
    }))
}

async fn workspace_exists(pool: &PgPool, workspace_id: Uuid) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM yomi.workspaces WHERE id = $1)")
            .bind(workspace_id)
            .fetch_one(pool)
            .await?,
    )
}

/// サーバー管理者として、所属していないワークスペースも操作できるか。
/// 個人トークンでは、サーバー管理者でもこの立場は取れない（トークンの権限は、本人の所属とロールの範囲だけ。Q119）。
pub fn acts_as_server_admin(current: &Current) -> bool {
    current.is_server_admin && !current.via_token()
}

/// 所属者（どのロールでも）かサーバー管理者なら通す。管理者とサーバー管理者には多要素認証も求める。
pub async fn member(
    pool: &PgPool,
    current: &Current,
    workspace_id: Uuid,
) -> Result<Result<Access, Denied>> {
    if !workspace_exists(pool, workspace_id).await? {
        return Ok(Err(Denied::NotFound));
    }
    // 個人トークンは、発行時に選んだワークスペースでだけ使える（INV-AUTH-09）
    if let Some(grant) = &current.grant
        && !grant.workspaces.contains(&workspace_id)
    {
        return Ok(Err(Denied::NotFound));
    }
    let found = membership(pool, workspace_id, current).await?;
    let role = found.map(|(r, _)| r);
    if role.is_none() && !acts_as_server_admin(current) {
        return Ok(Err(Denied::NotFound));
    }
    // 管理者とサーバー管理者は、多要素認証を満たさなければワークスペースの何も操作できない（INV-AUTH-05）
    if (role == Some(Role::Admin) || acts_as_server_admin(current))
        && !current.admin_mfa_satisfied()
    {
        return Ok(Err(Denied::MfaRequired));
    }
    Ok(Ok(Access {
        workspace_id,
        role,
        server_admin: acts_as_server_admin(current) && role.is_none(),
        grants: found.map(|(_, g)| g).unwrap_or_default(),
        organization_admin: false,
    }))
}

/// ワークスペースの管理（設定・所属者・キーなど）のための立場。`member` に加えて、そのワークスペースの組織の管理者を、
/// ロールがなくても通す（Q9）。記事の中身に触れる操作には使わない（組織の管理者は、自分にロールを付けない限り
/// 記事を読み書きできない。INV-ORG-05）。組織の管理者として通すときは多要素認証を求め、個人トークンではこの立場は取れない。
pub async fn administration(
    pool: &PgPool,
    current: &Current,
    workspace_id: Uuid,
) -> Result<Result<Access, Denied>> {
    let base = match member(pool, current, workspace_id).await? {
        // サーバー管理者・個人トークン・ワークスペースの管理者は、組織の管理者であっても扱える範囲が変わらない
        Ok(access)
            if access.server_admin || current.via_token() || access.role == Some(Role::Admin) =>
        {
            return Ok(Ok(access));
        }
        Ok(access) => access,
        Err(Denied::NotFound) if !current.via_token() => Access {
            workspace_id,
            role: None,
            server_admin: false,
            grants: Grants::default(),
            organization_admin: false,
        },
        Err(d) => return Ok(Err(d)),
    };
    let organization_admin = administers_organization_of(pool, workspace_id, current).await?;
    if base.role.is_none() {
        if !organization_admin {
            return Ok(Err(Denied::NotFound));
        }
        if !current.admin_mfa_satisfied() {
            return Ok(Err(Denied::MfaRequired));
        }
    }
    // ロールを持つ人は、多要素認証を満たさなければ、組織の管理者としての権限だけを持たない（ロールの範囲は今までどおり）
    Ok(Ok(Access {
        organization_admin: organization_admin && current.admin_mfa_satisfied(),
        ..base
    }))
}

/// そのワークスペースの組織の管理者として操作しているか。`access` は `administration` で得たもの。
/// 管理者のロールを持つ人は `administration` が組織の管理者かどうかを見ないので、ここで確かめる。個人トークンではこの立場は取れない。
pub async fn acts_as_organization_admin(
    pool: &PgPool,
    current: &Current,
    access: &Access,
) -> Result<bool> {
    if access.organization_admin {
        return Ok(true);
    }
    Ok(access.role == Some(Role::Admin)
        && !current.via_token()
        && administers_organization_of(pool, access.workspace_id, current).await?)
}

impl Access {
    /// ワークスペースを管理する立場か（管理者のロール・組織の管理者・サーバー管理者）。
    pub fn administers(&self) -> bool {
        self.role == Some(Role::Admin) || self.organization_admin || self.server_admin
    }
}

/// 管理する立場でなければ拒否し、管理操作として多要素認証を求める。
fn require_admin(found: Result<Access, Denied>, current: &Current) -> Result<Access, Denied> {
    let access = found?;
    if !access.administers() && !acts_as_server_admin(current) {
        return Err(Denied::Forbidden);
    }
    if !current.admin_mfa_satisfied() {
        return Err(Denied::MfaRequired);
    }
    Ok(access)
}

/// ワークスペースの管理者・その組織の管理者・サーバー管理者で、多要素認証を設定していれば通す
/// （SSOのセッションではCMS側のパスキー。Q131）。組織の管理者はロールがなくても通る（Q9。既定は通す）。
/// 記事の中身や訪問者の質問に触れる管理（Q14）には、`workspace_admin_by_role` を使う。
pub async fn workspace_admin(
    pool: &PgPool,
    current: &Current,
    workspace_id: Uuid,
) -> Result<Result<Access, Denied>> {
    Ok(require_admin(
        administration(pool, current, workspace_id).await?,
        current,
    ))
}

/// ワークスペースの管理者のロールを持つ人かサーバー管理者だけを通す。組織の管理者でも、自分にロールを付けていなければ
/// 通さない（質問ログ・フックなど、記事の中身や訪問者の質問に触れる管理。Q14）。
pub async fn workspace_admin_by_role(
    pool: &PgPool,
    current: &Current,
    workspace_id: Uuid,
) -> Result<Result<Access, Denied>> {
    Ok(require_admin(
        member(pool, current, workspace_id).await?,
        current,
    ))
}

/// 所属者の一覧を見られる人なら通す（Q190）。
/// 管理する立場の人は管理操作として多要素認証を求める。閲覧の権限を与えられた所属者はそのまま通す。
pub async fn member_list_viewer(
    pool: &PgPool,
    current: &Current,
    workspace_id: Uuid,
) -> Result<Result<Access, Denied>> {
    let access = match administration(pool, current, workspace_id).await? {
        Ok(a) => a,
        Err(d) => return Ok(Err(d)),
    };
    if access.administers() || acts_as_server_admin(current) {
        return Ok(require_admin(Ok(access), current));
    }
    if access.grants.contains(Permission::ViewMembers) {
        Ok(Ok(access))
    } else {
        Ok(Err(Denied::Forbidden))
    }
}

/// ワークスペース・組織の管理者が、利用者のリセットを発行できるか（Q117、INV-AUTH-14、INV-ORG-06）。
/// 対象が所属するすべてのワークスペースで、発行する人がそのワークスペースの管理者か、その組織の管理者であり、
/// かつ、対象がワークスペースに所属せずに所属している組織があれば、発行する人がその組織の管理者であれば true。
/// 対象が組織の管理者なら、その組織の管理者でなければ false（ワークスペースの管理者に、上の立場の人のリセットを発行させない）。
/// 組織の入口のセッションでは、入口の組織での立場だけを数える（対象がほかの組織にも所属していれば、発行する人が
/// その組織の管理者でもあっても false。リセットで、ほかの組織の人のアカウントに手を伸ばさせない。INV-ORG-12）。
/// SSO必須のために届かない組織での立場も数えない（INV-ORG-14）。
pub async fn reset_within_scope(pool: &PgPool, issuer: &Current, target: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS (
             SELECT 1 FROM yomi.memberships t
             WHERE t.user_id = $2
               AND NOT EXISTS (SELECT 1 FROM yomi.memberships c
                               WHERE c.workspace_id = t.workspace_id AND c.user_id = $1 AND c.role = 'admin'
                                 AND ($3::uuid IS NULL OR c.organization_id = $3)
                                 AND c.organization_id <> ALL ($4))
               AND NOT EXISTS (SELECT 1 FROM yomi.organization_admins oa
                               WHERE oa.organization_id = t.organization_id AND oa.user_id = $1
                                 AND ($3::uuid IS NULL OR oa.organization_id = $3)
                                 AND oa.organization_id <> ALL ($4)))
         AND NOT EXISTS (
             SELECT 1 FROM yomi.organization_members om
             WHERE om.user_id = $2
               AND NOT EXISTS (SELECT 1 FROM yomi.memberships t
                               WHERE t.user_id = $2 AND t.organization_id = om.organization_id)
               AND NOT EXISTS (SELECT 1 FROM yomi.organization_admins oa
                               WHERE oa.organization_id = om.organization_id AND oa.user_id = $1
                                 AND ($3::uuid IS NULL OR oa.organization_id = $3)
                                 AND oa.organization_id <> ALL ($4)))
         AND NOT EXISTS (
             SELECT 1 FROM yomi.organization_admins ta
             WHERE ta.user_id = $2
               AND NOT EXISTS (SELECT 1 FROM yomi.organization_admins oa
                               WHERE oa.organization_id = ta.organization_id AND oa.user_id = $1
                                 AND ($3::uuid IS NULL OR oa.organization_id = $3)
                                 AND oa.organization_id <> ALL ($4)))",
    )
    .bind(issuer.user_id)
    .bind(target)
    .bind(issuer.entrance_organization_id)
    .bind(&issuer.closed_organizations)
    .fetch_one(pool)
    .await?)
}

/// 組織に対する、ログイン中の利用者の立場。
#[derive(Debug, Clone, Copy)]
pub struct OrganizationAccess {
    pub organization_id: Uuid,
    /// サーバー管理者として操作しているか（その組織の管理者でなくても）。
    pub server_admin: bool,
}

/// 組織の管理者かサーバー管理者で、多要素認証を設定していれば通す（11-permissions-and-audit.md「組織」）。
/// 組織の管理者でなければ、存在しない組織と同じ404にする（ほかの組織の存在を知らせない。INV-ORG-01、Q2）。
/// 個人トークンでは、組織の操作はできない（トークンの権限はワークスペースの範囲だけ）。
pub async fn organization_admin(
    pool: &PgPool,
    current: &Current,
    organization_id: Uuid,
) -> Result<Result<OrganizationAccess, Denied>> {
    if current.via_token() {
        return Ok(Err(Denied::NotFound));
    }
    let server_admin = acts_as_server_admin(current);
    let allowed: bool = if server_admin {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM yomi.organizations WHERE id = $1)")
            .bind(organization_id)
            .fetch_one(pool)
            .await?
    } else {
        administers_organization(pool, organization_id, current).await?
    };
    if !allowed {
        return Ok(Err(Denied::NotFound));
    }
    if !current.admin_mfa_satisfied() {
        return Ok(Err(Denied::MfaRequired));
    }
    Ok(Ok(OrganizationAccess {
        organization_id,
        server_admin,
    }))
}

/// サーバー管理者で、多要素認証を設定していれば通す。
pub fn server_admin(current: &Current) -> Result<(), Denied> {
    // 本人がサーバー管理者かどうかによらず同じに断る（立場を推測させない。INV-ORG-12）
    if current.entrance_organization_id.is_some() && !current.via_token() {
        return Err(Denied::OrganizationSession);
    }
    // インスタンス全体の操作は、個人トークンではできない（デプロイの範囲は、デプロイの機能とともに扱う）
    if !acts_as_server_admin(current) {
        return Err(Denied::Forbidden);
    }
    if !current.admin_mfa_satisfied() {
        return Err(Denied::MfaRequired);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_round_trip() {
        for r in [Role::Admin, Role::Editor, Role::Author, Role::Viewer] {
            assert_eq!(r.as_str().parse::<Role>(), Ok(r));
        }
        assert!("owner".parse::<Role>().is_err());
        assert!("Admin".parse::<Role>().is_err());
    }

    #[test]
    fn permissions_round_trip_and_defaults() {
        for p in Permission::ALL {
            assert_eq!(Permission::parse(p.as_str()), Some(p));
        }
        // 質問ログの閲覧は、どのロールにも既定で付かない（INV-PERM-02）
        for r in [Role::Admin, Role::Editor, Role::Author, Role::Viewer] {
            assert!(!Permission::ViewQuestionLog.role_default(r));
        }
        let access = |role, grants| Access {
            workspace_id: Uuid::nil(),
            role,
            server_admin: role.is_none(),
            grants,
            organization_admin: false,
        };
        assert!(!access(Some(Role::Editor), Grants::default()).has(Permission::PolicySwitches));
        assert!(access(Some(Role::Editor), Grants::default()).has(Permission::Corrections));
        let g = Grants::default().with(Permission::Corrections, true);
        assert!(access(Some(Role::Author), g).has(Permission::Corrections));
        assert!(
            !access(Some(Role::Author), g.with(Permission::Corrections, false))
                .has(Permission::Corrections)
        );
        assert!(!access(None, Grants::default()).has(Permission::ViewQuestionLog));
        assert!(access(None, Grants::default()).has(Permission::ManageLlm));
        assert_eq!(Grants::from_names(&g.names()), g);
        // 組織の管理者は、ロールなしで設定の権限を持つが、記事の中身や質問に触れる権限は持たない（Q9・Q14）
        let organization_admin = Access {
            workspace_id: Uuid::nil(),
            role: None,
            server_admin: false,
            grants: Grants::default(),
            organization_admin: true,
        };
        for p in [
            Permission::ViewMembers,
            Permission::ManageLlm,
            Permission::PolicySwitches,
        ] {
            assert!(organization_admin.has(p), "{p:?}");
        }
        for p in [
            Permission::ViewQuestionLog,
            Permission::Corrections,
            Permission::TakeOverEditing,
            Permission::SwitchTemplate,
        ] {
            assert!(!organization_admin.has(p), "{p:?}");
        }
    }
}
