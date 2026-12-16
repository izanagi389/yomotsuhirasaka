// ワークスペースの管理の画面の出し分け（server/src/access.rs の administration・workspace_admin_by_role と同じ区別）。
// 権限の判断はサーバーがリクエストのたびに行う。ここでは、開いてもエラーになるだけの画面や欄を出さないために使う。
import type { Ref } from "vue";

import type { HeavyPermission } from "~/utils/content";

type Workspace = { role: string | null; organizationId: string; permissions?: HeavyPermission[] } | null | undefined;

/** `ready` は、組織の一覧を取り終えるまで待つための Promise（待たずに出すと、組織の管理者に一瞬「権限がありません」が出る）。 */
export function useWorkspaceAccess(workspace: Readonly<Ref<Workspace>>) {
  const { me } = useAuth();
  const own = useOwnOrganizations();

  const organizationAdmin = computed(() => !!own.data.value?.some((o) => o.isAdmin && o.id === workspace.value?.organizationId));
  /** 管理者のロールを持つ人か、ロールのないサーバー管理者。記事の中身や訪問者の質問に触れる管理（質問ログ・フック・削除した記事）も使える（Q14）。 */
  const administersByRole = computed(() => !!workspace.value && (workspace.value.role === "admin" || (workspace.value.role === null && !!me.value?.isServerAdmin)));
  /** 管理の画面に入れるか。組織の管理者は、どのロールでも（ロールがなくても）入れる（Q9）。 */
  const administers = computed(() => administersByRole.value || organizationAdmin.value);
  /** ワークスペースを削除できるか（サーバー管理者と、その組織の管理者。INV-TEN-07・INV-ORG-04）。 */
  const canDelete = computed(() => !!me.value?.isServerAdmin || organizationAdmin.value);

  /** 天井を変えられるか（サーバー管理者と、その組織の管理者。組織の管理者は範囲の中でだけ）。 */
  const canSetCeiling = canDelete;

  /**
   * テンプレートを切り替えられるか（サーバー管理者と、その組織の管理者と、重い権限 switchTemplate を付与された管理者。INV-SCH-09）。
   * `permissions` は1件の取得のときだけ入るので、一覧のワークスペースでは使わない。
   */
  const canSwitchTemplate = computed(
    () => canDelete.value || (workspace.value?.role === "admin" && !!workspace.value.permissions?.includes("switchTemplate")),
  );

  return { administers, administersByRole, canDelete, canSetCeiling, canSwitchTemplate, ready: own };
}
