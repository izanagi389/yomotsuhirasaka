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

/** 組織の上限（null は上限なし）。予算は月ごとのトークン数、メディアはバイト。 */
export interface OrganizationCaps {
  workspaces: number | null;
  answerTokensPerMonth: number | null;
  assistTokensPerMonth: number | null;
  embeddingTokensPerMonth: number | null;
  mediaBytes: number | null;
}

/** GET /organizations の1件（サーバー管理者はすべて、ほかの人は自分が管理者の組織）。 */
export interface OrganizationInfo {
  id: string;
  slug: string;
  name: string;
  isDefault: boolean;
  caps: OrganizationCaps;
  /** サーバー管理者が、LLM の接続設定の上書きを組織に許しているか。 */
  llmOverride: boolean;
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

/** 名前の長さの上限（server/src/organizations.rs の MAX_NAME_CHARS と同じ）。 */
export const MAX_ORGANIZATION_NAME_CHARS = 200;

/** 短い名前の形（server/src/organizations.rs の valid_slug と同じ）。入力の途中で誤りを知らせるためで、判断はサーバーが行う。 */
export const ORGANIZATION_SLUG_PATTERN = "[a-z0-9]([a-z0-9\\-]{0,62}[a-z0-9])?";

/** `slug_taken` は記事のスラッグと同じコードなので、組織の画面では別の文言にする（FormError は Error の message を翻訳のキーとして引く）。 */
export function organizationError(e: unknown): unknown {
  return e instanceof ApiError && e.code === "slug_taken" ? new Error("organization_slug_taken") : e;
}
