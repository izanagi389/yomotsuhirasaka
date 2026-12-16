// 組織のすべてのワークスペース（自分のロールのないものも含む）。組織の設定の「ワークスペース」と、監査ログや通知の名前の表示で共有する。
import type { OrganizationWorkspace } from "~/utils/organization";

export function useOrganizationWorkspaces(organizationId: string) {
  const api = useApi();
  return useFreshAsyncData(`organization-workspaces:${organizationId}`, () => api.get<OrganizationWorkspace[]>(`/organizations/${organizationId}/workspaces`));
}
