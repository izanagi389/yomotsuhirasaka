// 組織の名前・短い名前・上限・LLM の許可の変更（PATCH /organizations/{org}。サーバー管理者だけ。再認証が要る）。
import type { OrganizationInfo } from "~/utils/organization";

export function useOrganizationUpdate(organizationId: string) {
  const { t } = useI18n();
  const api = useApi();
  const toast = useToast();
  const busy = ref(false);
  const error = ref<unknown>(null);

  async function update(body: Record<string, unknown>): Promise<OrganizationInfo | null> {
    busy.value = true;
    error.value = null;
    try {
      const updated = await api.patch<OrganizationInfo>(`/organizations/${organizationId}`, body);
      toast.show(t("organization.server.saved"));
      return updated;
    } catch (e) {
      error.value = organizationError(e);
      return null;
    } finally {
      busy.value = false;
    }
  }

  return { busy, error, update };
}
