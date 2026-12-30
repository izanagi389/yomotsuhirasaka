// 管理APIが返す、組織の形（server/src/http/admin_organizations.rs、server/src/organizations.rs）。
import type { EmbeddingEstimate, EmbeddingSwitchRow, LlmSettings } from "./content";

/** GET /me/organizations の1件（本人が所属する組織）。 */
export interface OwnOrganization {
  id: string;
  slug: string;
  name: string;
  /** 本人がこの組織の管理者か。 */
  isAdmin: boolean;
  /** 組織の接続先（IdP）が設定されているか。 */
  ssoEnabled: boolean;
  /** SSO必須のために、今のログインでは届かないか（`isAdmin` も偽になる）。 */
  ssoSignInRequired: boolean;
  /** SSO必須の、期限内の例外に指定されているか。`ssoSignInRequired` なら、パスキーで確かめれば届く。 */
  ssoExempt: boolean;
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

/** GET /organizations/{org}/templates と GET /templates の1件。 */
export interface TemplateOption {
  name: string;
  /** 最後にデプロイした日時（同梱でまだデプロイしていなければ null）。 */
  deployedAt: string | null;
  /** 同梱のテンプレートと同じ名前か。 */
  bundled: boolean;
}

/** 1つの予算の、今月の使用量と上限（null は上限なし）。 */
export interface OrganizationBudgetUsage {
  tokens: number;
  cap: number | null;
  /** 今月、組織の上限で初めて断った時刻（上限を変えるまで）。 */
  exhaustedAt: string | null;
}

/** GET /organizations/{org}/usage。 */
export interface OrganizationUsage {
  /** 月の初日（`YYYY-MM-DD`、UTC）。 */
  monthStart: string;
  answer: OrganizationBudgetUsage;
  assist: OrganizationBudgetUsage;
  embedding: OrganizationBudgetUsage;
  /** 訪問者の検索語と質問文の埋め込み（上限は埋め込みと同じ値で、別に数える）。 */
  visitorEmbedding: OrganizationBudgetUsage;
  /** 今使っている容量（月ごとではない）。 */
  media: { bytes: number; cap: number | null };
}

/** GET /organizations/{org}/llm。 */
export interface OrganizationLlmView {
  /** サーバー管理者が、組織の上書きを許しているか。 */
  allowed: boolean;
  /** 組織のワークスペースの上書きを禁止しているか。 */
  workspaceOverridesForbidden: boolean;
  endpoints: string[];
  embeddingModels: string[];
  settings: LlmSettings | null;
}

/** GET /organizations/{org}/llm/embedding-switch。 */
export interface OrganizationEmbeddingSwitch {
  /** まとめて開始したら始まる切り替えの合計。 */
  total: EmbeddingEstimate & { workspaces: number };
  workspaces: EmbeddingSwitchRow[];
}

/** GET /organizations/{org}/oidc（組織のシングルサインオン）。クライアントの秘密の値は返らない。 */
export interface OrganizationOidc {
  connection: { issuer: string; clientId: string; updatedAt: string } | null;
  /** サーバー管理者が割り当てたドメイン（アカウントを自動で作ってよいもの）。 */
  domains: string[];
  /** IdP に登録する、この組織だけの戻り先。 */
  redirectUri: string;
}

/** GET・PUT /organizations/{org}/sso-required（SSO必須。INV-ORG-15）。 */
export interface SsoRequirement {
  required: boolean;
  /** 有効にした時刻（有効でなければ null）。 */
  since: string | null;
  /** 有効にすると起きること。`apiKeys` は、有効にしても使えるままのワークスペースのAPIキーの数。 */
  impact: { sessions: number; personalTokens: number; unlinkedMembers: number; apiKeys: number };
}

/** SSO必須の例外の1件（INV-ORG-16）。 */
export interface SsoExemption {
  userId: string;
  email: string;
  displayName: string | null;
  /** パスキーを登録しているか（なければ、登録するまで組織に届かない）。 */
  hasPasskey: boolean;
  designatedAt: string;
  /** 最後に決めた人の利用者ID（記録がなければ null）。所属者でないサーバー管理者のこともある。 */
  designatedBy: string | null;
  expiresAt: string;
}

/** GET /organizations/{org}/sso-exemptions。 */
export interface SsoExemptions {
  exemptions: SsoExemption[];
  defaultDays: number;
  maxDays: number;
}

/** 名前の長さの上限（server/src/organizations.rs の MAX_NAME_CHARS と同じ）。 */
export const MAX_ORGANIZATION_NAME_CHARS = 200;

/** 短い名前の形（server/src/organizations.rs の valid_slug と同じ）。入力の途中で誤りを知らせるためで、判断はサーバーが行う。 */
export const ORGANIZATION_SLUG_PATTERN = "[a-z0-9]([a-z0-9\\-]{0,62}[a-z0-9])?";

/** `destination_not_allowed` は Webhook の送信先などと同じコードなので、IdP の設定では別の文言にする。 */
export function identityProviderError(e: unknown): unknown {
  return e instanceof ApiError && e.code === "destination_not_allowed" ? new ApiError(e.status, "identity_provider_not_allowed", e.message) : e;
}

/** `slug_taken` は記事のスラッグと同じコードなので、組織の画面では別の文言にする（FormError は Error の message を翻訳のキーとして引く）。 */
export function organizationError(e: unknown): unknown {
  return e instanceof ApiError && e.code === "slug_taken" ? new Error("organization_slug_taken") : e;
}
