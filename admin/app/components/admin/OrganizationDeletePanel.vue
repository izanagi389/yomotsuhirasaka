<script setup lang="ts">
// 組織の削除（INV-ORG-02、Q15）。組織のワークスペースもすべて、すぐに完全に消す。既定の組織は消せない。
// 途中で失敗したら、その組織は一覧から消えるが、同じダイアログからもう一度実行すれば続きから消せる。
import { Button } from "@/components/ui/button";
import type { OrganizationInfo } from "~/utils/organization";

const props = defineProps<{ organization: OrganizationInfo }>();
const { t } = useI18n();
const api = useApi();
const toast = useToast();
const confirming = ref(false);

/** 一度失敗したか。応答だけが失われて、サーバーでは消し終わっていることがある。 */
let failed = false;
async function remove(confirmName: string) {
  try {
    await api.del(`/organizations/${props.organization.id}`, {}, { confirmName });
  } catch (e) {
    const alreadyDeleted = failed && e instanceof ApiError && e.status === 404;
    if (!alreadyDeleted) {
      failed = true;
      throw e;
    }
  }
  confirming.value = false;
  toast.show(t("organization.delete.done", { name: props.organization.name }));
  await navigateTo({ path: "/server", query: { tab: "organizations" } });
}
</script>

<template>
  <section class="grid gap-3 rounded-lg border border-destructive/40 p-4" data-testid="organization-delete">
    <h2 class="text-base font-semibold text-destructive">{{ t("dangerZone.title") }}</h2>
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div class="grid gap-1">
        <span class="font-medium">{{ t("organization.delete.title") }}</span>
        <span class="text-muted-foreground">{{ t("organization.delete.summary") }}</span>
      </div>
      <Button variant="destructive" @click="confirming = true">{{ t("workspaceDelete.openDialog") }}</Button>
    </div>
    <DeleteByNameDialog
      v-model:open="confirming"
      :name="organization.name"
      :title="t('workspaceDelete.confirmTitle', { name: organization.name })"
      :help="t('organization.delete.help', { n: organization.workspaceCount })"
      :label="t('organization.delete.typeName', { name: organization.name })"
      :confirm-label="t('organization.delete.delete')"
      :input-id="`organization-delete-name-${organization.id}`"
      test-id="organization-delete"
      :remove="remove"
    />
  </section>
</template>
