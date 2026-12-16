<script setup lang="ts">
// 組織の埋め込みのモデルの切り替え（10-llm-and-budget.md「組織」の「埋め込みのモデル」）。
// 対象のワークスペース全体の見積もりを見てから、まとめて始める。自分でモデルを選んでいるワークスペースは対象外。
// 作り直しは各ワークスペースの予算の範囲で行い、そろうまでは前のモデルで検索を続ける。
import EmbeddingSwitchTable from "~/components/admin/EmbeddingSwitchTable.vue";
import { Button } from "@/components/ui/button";
import type { OrganizationEmbeddingSwitch } from "~/utils/organization";

const props = defineProps<{ organizationId: string }>();
const { t, locale } = useI18n();
const api = useApi();
const toast = useToast();
const { confirm } = useConfirm();
const path = `/organizations/${props.organizationId}/llm/embedding-switch`;
const { data, error, refresh, pending } = useAsyncData(`organization-embedding-switch:${props.organizationId}`, () => api.get<OrganizationEmbeddingSwitch>(path));

const busy = ref(false);
const startError = ref<unknown>(null);
async function start() {
  const total = data.value?.total;
  if (!total) return;
  const ok = await confirm({
    title: t("organization.embedding.confirmTitle", { n: total.workspaces }),
    description: t("embeddingSwitch.confirmDescription", {
      chunks: total.chunksToEmbed.toLocaleString(locale.value),
      tokens: total.estimatedTokens.toLocaleString(locale.value),
      cost: total.estimatedCost === null ? t("embeddingSwitch.noPrice") : total.estimatedCost.toLocaleString(locale.value, { maximumFractionDigits: 4 }),
    }),
    confirmLabel: t("embeddingSwitch.start"),
  });
  if (!ok) return;
  busy.value = true;
  startError.value = null;
  try {
    data.value = await api.post<OrganizationEmbeddingSwitch>(path);
    toast.show(t("llmOverride.switchStarted"));
  } catch (e) {
    startError.value = e;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <section class="grid gap-3" data-testid="organization-embedding-switch">
    <div class="grid gap-1">
      <h2 class="text-base font-semibold">{{ t("llmOverride.embeddingSwitchTitle") }}</h2>
      <p class="text-muted-foreground">{{ t("organization.embedding.help") }}</p>
    </div>
    <FormError :error="error ?? startError" />
    <p v-if="data && data.workspaces.length === 0" class="text-muted-foreground">{{ t("organization.embedding.none") }}</p>
    <template v-else-if="data">
      <EmbeddingSwitchTable :workspaces="data.workspaces" :total="data.total" :total-label="t('organization.embedding.total', { n: data.total.workspaces })" />
      <p class="text-xs text-muted-foreground">{{ t("embeddingSwitch.estimateHelp") }}</p>
      <div class="flex flex-wrap items-center gap-2">
        <Button v-if="data.total.workspaces > 0" :disabled="busy" data-testid="organization-embedding-start" @click="start">{{ t("embeddingSwitch.start") }}</Button>
        <Button variant="outline" :disabled="busy || pending" @click="refresh()">{{ t("embeddingSwitch.reload") }}</Button>
      </div>
    </template>
  </section>
</template>
