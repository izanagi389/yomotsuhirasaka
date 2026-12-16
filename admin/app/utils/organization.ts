// 管理APIが返す、組織の形（server/src/http/admin_organizations.rs、server/src/organizations.rs）。

/** GET /me/organizations の1件（本人が所属する組織）。 */
export interface OwnOrganization {
  id: string;
  slug: string;
  name: string;
  /** 本人がこの組織の管理者か。 */
  isAdmin: boolean;
  /** 組織の接続先（IdP）が設定されているか。 */
  ssoEnabled: boolean;
}

/** GET /organizations の1件（サーバー管理者はすべて、ほかの人は自分が管理者の組織）。 */
export interface OrganizationInfo {
  id: string;
  slug: string;
  name: string;
  isDefault: boolean;
  workspaceCount: number;
  createdAt: string;
}

/** GET /organizations/{org}/members の1件。 */
export interface OrganizationMember {
  userId: string;
  email: string;
  displayName: string | null;
  /** 組織の管理者か。 */
  admin: boolean;
  joinedAt: string;
}

/** GET /organizations/{org}/workspaces の1件。 */
export interface OrganizationWorkspace {
  id: string;
  name: string;
  template: string;
  createdAt: string;
}
