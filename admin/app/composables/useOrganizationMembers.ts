// 組織の所属者の一覧（管理者かどうかを含む）。組織の設定の「所属者」と「管理者」で共有する。
import type { OrganizationMember } from "~/utils/organization";

export function useOrganizationMembers(organizationId: string) {
  const api = useApi();
  return useFreshAsyncData(`organization-members:${organizationId}`, () => api.get<OrganizationMember[]>(`/organizations/${organizationId}/members`));
}
