<script setup lang="ts">
// 組織の LLM の接続設定（10-llm-and-budget.md「接続設定の単位」の「組織」、INV-ORG-11）。組織の管理者とサーバー管理者が使う。
// 上書きしてよいかは、サーバー管理者が「基本と上限」で決める。ワークスペースの上書きの禁止と、埋め込みの切り替えは、許可がなくても使える。
import OrganizationEmbeddingSwitch from "~/components/admin/OrganizationEmbeddingSwitch.vue";
import LlmSettingsForm from "~/components/admin/LlmSettingsForm.vue";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import type { OrganizationInfo, OrganizationLlmView } from "~/utils/organization";

const props = defineProps<{ organization: OrganizationInfo }>();
const { t } = useI18n();
const api = useApi();
const toast = useToast();
const { confirm } = useConfirm();
const path = `/organizations/${props.organization.id}/llm`;
const { data, error, refresh } = useAsyncData(`organization-llm:${props.organization.id}`, () => api.get<OrganizationLlmView>(path));

const busy = ref(false);
const actionError = ref<unknown>(null);
/** 設定を変えるたびに、切り替え先と見積もりを取り直すための番号。 */
const revision = ref(0);
async function run(done: string, action: () => Promise<unknown>) {
  busy.value = true;
  actionError.value = null;
  try {
    await action();
    toast.show(done);
    revision.value += 1;
    await refresh();
  } catch (e) {
    actionError.value = e;
  } finally {
    busy.value = false;
  }
}
const save = (body: Record<string, unknown>) => run(t("llmOverride.saved"), () => api.put(path, body));
async function remove() {
  const ok = await confirm({
    title: t("organization.llmSettings.removeTitle"),
    description: t("organization.llmSettings.removeDescription"),
    confirmLabel: t("llmOverride.remove"),
    destructive: true,
  });
  if (ok) await run(t("llmOverride.removed"), () => api.del(path));
}
async function setForbidden(forbidden: boolean) {
  if (forbidden) {
    const ok = await confirm({
      title: t("organization.llmSettings.forbidTitle"),
      description: t("organization.llmSettings.forbidDescription"),
      confirmLabel: t("organization.llmSettings.forbidConfirm"),
      destructive: true,
    });
    if (!ok) return;
  }
  await run(t("llmOverride.saved"), () => api.put(`${path}/workspace-overrides`, { forbidden }));
}
</script>

<template>
  <div class="grid gap-8" data-testid="organization-llm">
    <FormError :error="error ?? actionError" />
    <template v-if="data">
      <section class="grid gap-4">
        <div class="grid gap-1">
          <h2 class="text-base font-semibold">{{ t("organization.llmSettings.title") }}</h2>
          <p class="text-muted-foreground">{{ t("organization.llmSettings.help") }}</p>
        </div>
        <p v-if="!data.allowed" class="text-muted-foreground" data-testid="organization-llm-not-allowed">{{ t("organization.llmSettings.notAllowed") }}</p>
        <LlmSettingsForm
          v-else
          :settings="data.settings"
          :endpoints="data.endpoints"
          :embedding-models="data.embeddingModels"
          :inherited="{ source: 'instance' }"
          :busy="busy"
          @save="save"
          @remove="remove"
        />
      </section>

      <section class="grid gap-3">
        <div class="grid gap-1">
          <h2 class="text-base font-semibold">{{ t("organization.llmSettings.forbidHeading") }}</h2>
          <p class="text-muted-foreground">{{ t("organization.llmSettings.forbidHelp") }}</p>
        </div>
        <div class="flex items-center gap-2">
          <Switch id="organization-llm-forbid" :model-value="data.workspaceOverridesForbidden" :disabled="busy" @update:model-value="(v: boolean) => setForbidden(v)" />
          <Label for="organization-llm-forbid">{{ t("organization.llmSettings.forbid") }}</Label>
        </div>
      </section>

      <OrganizationEmbeddingSwitch :key="revision" :organization-id="organization.id" />
    </template>
  </div>
</template>
