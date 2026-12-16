<script setup lang="ts">
// 埋め込みモデルの切り替え（08-search-and-related.md「モデルの変更」、Q30・Q138）。サーバー管理者だけが使う。
// - 切り替え先は設定ファイル（[llm.next_embedding]）にだけ書ける。画面では選べない
// - ワークスペースごとの状態と、作り直すチャンクの数・トークン数（単価があれば費用）の見積もりを見せ、確認してから始める
// - 開始（止まっていれば再開）は再認証が要る（サーバーが判断し、useApi が再認証のダイアログを出す）
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import EmbeddingSwitchTable from "~/components/admin/EmbeddingSwitchTable.vue";
import type { EmbeddingSwitch } from "~/utils/content";

const { t, locale } = useI18n();
const api = useApi();
const { data, error, refresh, pending } = await useAsyncData("server:embedding-switch", () => api.get<EmbeddingSwitch>("/embedding-switch"));

const number = (n: number) => n.toLocaleString(locale.value);
const cost = (n: number) => n.toLocaleString(locale.value, { maximumFractionDigits: 4 });
const total = computed(() => {
  const rows = data.value?.workspaces ?? [];
  const costs = rows.map((w) => w.estimatedCost);
  return {
    chunksToEmbed: rows.reduce((s, w) => s + w.chunksToEmbed, 0),
    estimatedTokens: rows.reduce((s, w) => s + w.estimatedTokens, 0),
    estimatedCost: costs.length > 0 && costs.every((c) => c !== null) ? costs.reduce((s, c) => s + (c ?? 0), 0) : null,
  };
});
const started = computed(() => !!data.value?.nextModel && data.value.startedModel === data.value.nextModel);
const paused = computed(() => (data.value?.workspaces ?? []).some((w) => w.state === "paused"));

const confirming = ref(false);
// 確認の画面を開いたときの「開始か再開か」（開始した直後に、閉じる途中の画面の文が変わらないように）
const resuming = ref(false);
function ask() {
  resuming.value = started.value;
  confirming.value = true;
}
const busy = ref(false);
const startError = ref<unknown>(null);
async function start() {
  busy.value = true;
  startError.value = null;
  try {
    data.value = await api.post<EmbeddingSwitch>("/embedding-switch/start");
    confirming.value = false;
  } catch (e) {
    startError.value = e;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-4" data-testid="embedding-switch">
    <FormError :error="error" />
    <template v-if="data">
      <p v-if="!data.llmConfigured" class="text-muted-foreground">{{ t("embeddingSwitch.noLlm") }}</p>
      <template v-else>
        <dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
          <dt class="text-muted-foreground">{{ t("embeddingSwitch.currentModel") }}</dt>
          <dd><code>{{ data.currentModel }}</code></dd>
          <dt class="text-muted-foreground">{{ t("embeddingSwitch.nextModel") }}</dt>
          <dd>
            <code v-if="data.nextModel">{{ data.nextModel }} ({{ t("embeddingSwitch.dimensions", { n: data.nextDimensions }) }})</code>
            <span v-else class="text-muted-foreground">{{ t("embeddingSwitch.noNext") }}</span>
          </dd>
        </dl>
        <Alert v-if="!data.nextModel">
          <AlertDescription>
            {{ t("embeddingSwitch.howToSet") }}
            <pre class="mt-2 overflow-x-auto rounded bg-muted p-2 text-xs">[llm.next_embedding]
model = "…"
dimensions = …</pre>
          </AlertDescription>
        </Alert>
        <EmbeddingSwitchTable :workspaces="data.workspaces" :total="total" :total-label="t('embeddingSwitch.total')" />
        <p class="text-xs text-muted-foreground">{{ t("embeddingSwitch.estimateHelp") }}</p>
        <div v-if="data.nextModel" class="flex flex-wrap items-center gap-2">
          <Button v-if="!started || paused" data-testid="embedding-switch-start" @click="ask">
            {{ started ? t("embeddingSwitch.resume") : t("embeddingSwitch.start") }}
          </Button>
          <span v-else class="text-muted-foreground" role="status">{{ t("embeddingSwitch.running") }}</span>
          <Button variant="outline" :disabled="pending" @click="refresh()">{{ t("embeddingSwitch.reload") }}</Button>
        </div>
      </template>
    </template>
    <ConfirmDialog
      v-model:open="confirming"
      :title="resuming ? t('embeddingSwitch.confirmResumeTitle') : t('embeddingSwitch.confirmTitle', { model: data?.nextModel ?? '' })"
      :description="
        t('embeddingSwitch.confirmDescription', {
          chunks: number(total.chunksToEmbed),
          tokens: number(total.estimatedTokens),
          cost: total.estimatedCost === null ? t('embeddingSwitch.noPrice') : cost(total.estimatedCost),
        })
      "
      :confirm-label="resuming ? t('embeddingSwitch.resume') : t('embeddingSwitch.start')"
      :busy="busy"
      :error="startError"
      @confirm="start"
    />
  </div>
</template>
