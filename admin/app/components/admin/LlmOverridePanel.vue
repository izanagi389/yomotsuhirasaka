<script setup lang="ts">
// ワークスペースの LLM の接続設定の上書き（10-llm-and-budget.md「接続設定の単位」、Q26。M4）。
// - サーバー管理者: このワークスペースに上書きを許すか（PUT /limits の llmOverride）
// - 重い権限 manageLlm を持つ人: 接続先（サーバー管理者が許可した名前から）・APIキー・チャットのモデル・単価・埋め込みのモデル
// - 埋め込みのモデルを変えたら、見積もりを見てから切り替えを開始する（そろうまで前のモデルで検索を続ける）
// 再認証・権限・値の検査はサーバーが行う（再認証のダイアログは useApi が出す）。
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import LlmSettingsForm from "~/components/admin/LlmSettingsForm.vue";
import type { WorkspaceLlmView } from "~/utils/content";

const props = defineProps<{ workspaceId: string; serverAdmin: boolean }>();
const emit = defineEmits<{
  /** LLM の設定を変えた（予算の画面の「設定されているか」と単価が変わる）。 */
  changed: [];
}>();
const { t, locale } = useI18n();
const api = useApi();
const { confirm } = useConfirm();
const path = `/workspaces/${props.workspaceId}/llm`;
const { data, error, refresh } = await useAsyncData(`workspace-llm:${props.workspaceId}`, () => api.get<WorkspaceLlmView>(path));

const busy = ref(false);
const saveError = ref<unknown>(null);
const saved = ref<string | null>(null);
async function run(what: string, call: () => Promise<unknown>) {
  busy.value = true;
  saveError.value = null;
  saved.value = null;
  try {
    await call();
    emit("changed");
    await refresh();
    saved.value = what;
  } catch (e) {
    saveError.value = e;
  } finally {
    busy.value = false;
  }
}
const save = (body: Record<string, unknown>) => run("saved", () => api.put(path, body));
async function allow(v: boolean) {
  if (!v && data.value?.settings) {
    const ok = await confirm({
      title: t("llmOverride.revokeTitle"),
      description: t("llmOverride.removeDescription"),
      confirmLabel: t("organization.llm.revoke"),
      destructive: true,
    });
    if (!ok) return;
  }
  await run("allowSaved", () => api.put(`/workspaces/${props.workspaceId}/limits`, { llmOverride: v }));
}
const confirmingRemove = ref(false);
const remove = () =>
  run("removed", async () => {
    await api.del(path);
    confirmingRemove.value = false;
  });
const startSwitch = () => run("switchStarted", () => api.post(`${path}/embedding-switch`));
// 組織が選んだモデルへは、組織の管理者が「組織の設定」からまとめて始める（ここから始めると 403 になる）
const startedByOrganization = computed(() => {
  const d = data.value;
  if (!d || d.inherited.source !== "organization" || d.inherited.embeddingModel === null) return false;
  const s = d.settings;
  // 許可の一覧から消えた接続先やモデルの上書きは使われず、組織の設定で動く
  const ownModel = !!s?.embeddingModel && d.embeddingModels.includes(s.embeddingModel) && (s.endpoint === null || d.endpoints.includes(s.endpoint));
  return !ownModel;
});
const waiting = computed(() => {
  const e = data.value?.embedding;
  return !!e && (!!e.failedCode || (e.desiredModel !== e.activeModel && (e.state === "notStarted" || e.state === "needsMigration")));
});
</script>

<template>
  <section class="grid gap-4 text-sm" data-testid="llm-override">
    <h2 class="text-lg font-semibold">{{ t("llmOverride.title") }}</h2>
    <p class="text-muted-foreground">{{ t("llmOverride.help") }}</p>
    <FormError :error="error ?? saveError" />
    <span v-if="saved" class="text-muted-foreground" role="status">{{ t(`llmOverride.${saved}`) }}</span>

    <template v-if="data">
      <!-- サーバー管理者: 上書きを許すか -->
      <div v-if="serverAdmin" class="flex items-center gap-2" data-testid="llm-override-allow">
        <Switch id="llm-override-allow" :model-value="data.allowed" :disabled="busy" @update:model-value="(v: boolean) => allow(v)" />
        <Label for="llm-override-allow">{{ t("llmOverride.allow") }}</Label>
      </div>
      <p v-if="serverAdmin" class="text-muted-foreground">{{ t("llmOverride.allowHelp") }}</p>
      <p v-if="data.forbiddenByOrganization" class="text-muted-foreground" data-testid="llm-override-forbidden">{{ t("llmOverride.forbiddenByOrganization") }}</p>
      <p v-else-if="!data.allowed" class="text-muted-foreground" data-testid="llm-override-not-allowed">{{ t("llmOverride.notAllowed") }}</p>
      <LlmSettingsForm
        v-else
        :settings="data.settings"
        :endpoints="data.endpoints"
        :embedding-models="data.embeddingModels"
        :inherited="data.inherited"
        :busy="busy"
        @save="save"
        @remove="confirmingRemove = true"
      />

      <!-- 埋め込みのモデルの切り替え -->
      <div v-if="data.embedding" class="grid gap-2 border-t pt-4" data-testid="llm-embedding-switch">
        <h3 class="font-medium">{{ t("llmOverride.embeddingSwitchTitle") }}</h3>
        <p>{{ t(`llmOverride.state.${data.embedding.state}`, { active: data.embedding.activeModel, desired: data.embedding.desiredModel }) }}</p>
        <Alert v-if="data.embedding.failedCode" variant="destructive" data-testid="llm-embedding-failed">
          <AlertDescription>{{ t("llmOverride.switchFailed", { code: data.embedding.failedCode }) }}</AlertDescription>
        </Alert>
        <p v-if="waiting && startedByOrganization" class="text-muted-foreground">{{ t("llmOverride.startedByOrganization") }}</p>
        <template v-else-if="waiting">
          <p class="text-muted-foreground">
            {{
              t("llmOverride.estimate", {
                chunks: data.embedding.chunksToEmbed.toLocaleString(locale),
                tokens: data.embedding.estimatedTokens.toLocaleString(locale),
              })
            }}
            <template v-if="data.embedding.estimatedCost !== null">
              {{ t("llmOverride.estimateCost", { cost: data.embedding.estimatedCost.toLocaleString(locale, { maximumFractionDigits: 4 }) }) }}
            </template>
          </p>
          <div>
            <Button size="sm" :disabled="busy" @click="startSwitch">{{ t("llmOverride.startSwitch") }}</Button>
          </div>
        </template>
      </div>
    </template>

    <ConfirmDialog
      :open="confirmingRemove"
      :title="t('llmOverride.removeTitle')"
      :description="t('llmOverride.removeDescription')"
      :confirm-label="t('llmOverride.remove')"
      destructive
      :busy="busy"
      :error="saveError"
      @update:open="(v) => !v && (confirmingRemove = false)"
      @confirm="remove"
    />
  </section>
</template>
