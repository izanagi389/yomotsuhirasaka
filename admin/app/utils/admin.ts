// 管理APIが返す、所属・招待・キー・Webhook・監査ログの形（server/src/http/admin_*.rs）。

import type { HeavyPermission } from "~/utils/content";

export type Role = "admin" | "editor" | "author" | "viewer";

/** 重い権限を個人に付与できるロール（11-permissions-and-audit.md の表。ロールの既定で持つものは除く）。 */
export const GRANTABLE_TO: Record<HeavyPermission, Role[]> = {
  viewQuestionLog: ["admin", "editor", "author", "viewer"],
  manageLlm: ["editor", "author", "viewer"],
  policySwitches: ["editor", "author"],
  corrections: ["author"],
  takeOverEditing: ["author"],
  // 付与できるのはサーバー管理者だけ（INV-SCH-09。SERVER_ADMIN_GRANTS_ONLY）
  switchTemplate: ["admin"],
};
/** 付与と取り消しをサーバー管理者だけが行える重い権限。 */
export const SERVER_ADMIN_GRANTS_ONLY: HeavyPermission[] = ["switchTemplate"];
export const ROLES: Role[] = ["admin", "editor", "author", "viewer"];

export interface MemberInfo {
  userId: string;
  email: string;
  role: Role;
  canViewMembers: boolean;
  /** 個人に付与した重い権限。 */
  grants: HeavyPermission[];
  /** 実際に持つ重い権限（ロールの既定と、個人への付与）。 */
  permissions: HeavyPermission[];
  mfaEnabled: boolean;
  joinedAt: string;
}

export interface InvitationSummary {
  id: string;
  email: string;
  role: Role;
  createdAt: string;
  expiresAt: string;
  /** SSO必須の例外に指定した招待なら、例外の期限。 */
  ssoExemptUntil?: string;
}

/** 招待やリセットの発行の応答。SMTP がなければ、リンクを一度だけ返す（Q193）。 */
export interface Issued {
  expiresAt: string;
  delivery: "email" | "link";
  inviteUrl?: string;
  resetUrl?: string;
}

export interface ApiKeySummary {
  id: string;
  name: string;
  displayPrefix: string;
  scopes: string[];
  purpose: "build" | "server";
  createdAt: string;
  expiresAt: string | null;
  lastUsedAt: string | null;
}

export interface ApiKeyCreated extends Omit<ApiKeySummary, "displayPrefix" | "createdAt" | "lastUsedAt"> {
  /** 秘密の値（この応答でだけ渡される）。 */
  key: string;
}

export interface WebhookSummary {
  id: string;
  url: string;
  createdAt: string;
  previousSecretUntil: string | null;
}

export interface WebhookDelivery {
  id: string;
  eventId: string;
  eventType: string;
  entryId: string | null;
  state: "pending" | "delivered" | "failed";
  attempts: number;
  lastStatus: number | null;
  lastError: string | null;
  createdAt: string;
  lastAttemptAt: string | null;
}

export interface AuditEntry {
  id: string;
  workspaceId: string | null;
  actorUserId: string | null;
  action: string;
  targetIds: string[];
  createdAt: string;
  /** 管理者に知らせる記録か（計画の15番）。 */
  notify?: boolean;
  /** 急増の通知の詳細（alert.* だけ）。 */
  details?: AlertDetails;
}

/** 急増の通知の詳細（server/src/alerts.rs）。 */
export interface AlertDetails {
  count: number;
  windowSeconds: number;
  /** インスタンス単位の通知だけ。組織の単位の通知には IP アドレスを入れない（Q11）。 */
  topIps?: { ip: string; count: number }[];
  topUsers: { userId: string; email: string | null; count: number }[];
}

/** 監査ログの書き出し先（ワークスペースの Webhook）。 */
export interface AuditSink {
  id: string;
  url: string;
  createdAt: string;
  /** 送れなくなった時刻（送れていれば null）。 */
  failingSince: string | null;
  lastError: string | null;
  /** 停止した時刻（7日間続けて送れなかったとき）。 */
  stoppedAt: string | null;
}

export interface AuditPage {
  entries: AuditEntry[];
  nextBefore: string | null;
}

/** ワークスペースの管理の画面を使えるか（管理者とサーバー管理者）。 */
export function isWorkspaceAdmin(w: { role: string | null } | null | undefined): boolean {
  return !!w && (w.role === null || w.role === "admin");
}

/**
 * ロールのないワークスペースを、組織の管理者として開いているか。管理の画面だけを使え、記事は読み書きできない（INV-ORG-05）。
 * ロールがないのは、サーバー管理者か組織の管理者だけ。
 */
export function isOrganizationAdminOnly(w: { role: string | null } | null | undefined, me: { isServerAdmin: boolean } | null): boolean {
  return !!w && w.role === null && !me?.isServerAdmin;
}
