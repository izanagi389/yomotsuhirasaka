<script setup lang="ts">
// 質問ログの有効・無効と保存期間（09-qa-chatbot.md「質問ログ」、Q14, Q20）。ワークスペースの管理者とサーバー管理者が使う。
// - 有効にする前に、サイトのプライバシーポリシーへの記載が必要なことと、マスクの限界を示す
// - 似た質問をまとめるかと、まとめる近さの基準（09「似た質問のまとめ」。合う値はモデルによって違う）
// - 無効にすると、残っている質問文をすぐに消す（確かめてから）
// 再認証・権限・値の検査はサーバーが行う（再認証のダイアログは useApi が出す）。
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import type { QuestionLogSettings } from "~/utils/content";

const MIN_DAYS = 7;
const MAX_DAYS = 365;
const MIN_SIMILARITY = 0.5;
const MAX_SIMILARITY = 0.95;
/** 「まとめない」から「まとめる」に変えたときに入れておく値（サーバーの既定と同じ）。 */
const DEFAULT_SIMILARITY = 0.7;

const props = defineProps<{ workspaceId: string }>();
const { t } = useI18n();
const api = useApi();
const path = `/workspaces/${props.workspaceId}/question-log/settings`;
const { data, error } = await useAsyncData(`question-log-settings:${props.workspaceId}`, () => api.get<QuestionLogSettings>(path));

const enabled = ref(false);
const days = ref("90");
const grouping = ref(true);
const similarity = ref(String(DEFAULT_SIMILARITY));
watch(
  data,
  (d) => {
    if (!d) return;
    enabled.value = d.enabled;
    days.value = String(d.retentionDays);
    grouping.value = d.groupSimilarity !== null;
    similarity.value = String(d.groupSimilarity ?? DEFAULT_SIMILARITY);
  },
  { immediate: true },
);
const daysProblem = computed(() => {
  const n = Number(days.value);
  return Number.isInteger(n) && n >= MIN_DAYS && n <= MAX_DAYS ? null : t("questionLog.daysInvalid", { min: MIN_DAYS, max: MAX_DAYS });
});
const similarityProblem = computed(() => {
  if (!grouping.value) return null;
  const n = Number(similarity.value);
  return n >= MIN_SIMILARITY && n <= MAX_SIMILARITY ? null : t("questionLog.similarityInvalid", { min: MIN_SIMILARITY, max: MAX_SIMILARITY });
});
const values = computed<QuestionLogSettings>(() => ({
  enabled: enabled.value,
  retentionDays: Number(days.value),
  groupSimilarity: grouping.value ? Number(similarity.value) : null,
}));

const saving = ref(false);
const saveError = ref<unknown>(null);
const saved = ref(false);
const confirmingDisable = ref(false);
async function put() {
  saving.value = true;
  saveError.value = null;
  saved.value = false;
  try {
    data.value = await api.put<QuestionLogSettings>(path, values.value);
    saved.value = true;
    confirmingDisable.value = false;
  } catch (e) {
    saveError.value = e;
  } finally {
    saving.value = false;
  }
}
function save() {
  if (daysProblem.value || similarityProblem.value || !data.value) return;
  // 無効にするときは、残っている質問文を消すことを確かめてから
  if (data.value.enabled && !enabled.value) {
    confirmingDisable.value = true;
    return;
  }
  void put();
}
</script>

<template>
  <section class="grid gap-3 text-sm" data-testid="question-log-settings">
    <h2 class="text-lg font-semibold">{{ t("questionLog.settingsTitle") }}</h2>
    <p class="text-muted-foreground">{{ t("questionLog.settingsHelp") }}</p>
    <FormError :error="error ?? saveError" />
    <form v-if="data" class="grid gap-3" @submit.prevent="save">
      <div class="flex items-center gap-2">
        <Switch id="question-log-enabled" v-model="enabled" :disabled="saving" />
        <Label for="question-log-enabled">{{ t("questionLog.enable") }}</Label>
      </div>
      <Alert v-if="enabled" data-testid="question-log-privacy">
        <AlertDescription>{{ t("questionLog.privacyNote") }}</AlertDescription>
      </Alert>
      <div class="grid gap-1.5">
        <Label for="question-log-days">{{ t("questionLog.retentionDays", { min: MIN_DAYS, max: MAX_DAYS }) }}</Label>
        <Input id="question-log-days" v-model="days" inputmode="numeric" class="max-w-32" :disabled="saving" :aria-invalid="!!daysProblem" />
        <p v-if="daysProblem" class="text-destructive" role="alert">{{ daysProblem }}</p>
      </div>
      <div class="flex items-center gap-2">
        <Switch id="question-log-grouping" v-model="grouping" :disabled="saving" />
        <Label for="question-log-grouping">{{ t("questionLog.grouping") }}</Label>
      </div>
      <div v-if="grouping" class="grid gap-1.5">
        <Label for="question-log-similarity">{{ t("questionLog.similarity", { min: MIN_SIMILARITY, max: MAX_SIMILARITY }) }}</Label>
        <Input id="question-log-similarity" v-model="similarity" inputmode="decimal" class="max-w-32" :disabled="saving" :aria-invalid="!!similarityProblem" :aria-describedby="similarityProblem ? 'question-log-similarity-problem question-log-similarity-help' : 'question-log-similarity-help'" />
        <p v-if="similarityProblem" id="question-log-similarity-problem" class="text-destructive" role="alert">{{ similarityProblem }}</p>
        <p id="question-log-similarity-help" class="text-muted-foreground">{{ t("questionLog.similarityHelp") }}</p>
      </div>
      <div class="flex items-center gap-3">
        <Button type="submit" size="sm" :disabled="saving || !!daysProblem || !!similarityProblem">{{ t("common.save") }}</Button>
        <span v-if="saved" class="text-muted-foreground" role="status">{{ t("questionLog.saved") }}</span>
      </div>
    </form>
    <ConfirmDialog
      :open="confirmingDisable"
      :title="t('questionLog.disableTitle')"
      :description="t('questionLog.disableDescription')"
      :confirm-label="t('questionLog.disable')"
      destructive
      :busy="saving"
      :error="saveError"
      @update:open="(v) => !v && (confirmingDisable = false)"
      @confirm="put"
    />
  </section>
</template>
