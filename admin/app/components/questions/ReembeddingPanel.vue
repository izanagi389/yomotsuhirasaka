<script setup lang="ts">
// 質問の埋め込みの作り直し（09-qa-chatbot.md「似た質問のまとめ」の「埋め込みの作り直し」）。
// - 件数とトークン数の見積もりを見て、人がボタンを押したときだけ始める。予算の判断と実際の作り直しはサーバーが裏で行う
// - 動いている間も自動では読み直さない。質問ログは見るたびに監査ログに残るので、記録が埋もれる。「状態を確かめる」で読み直す
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import type { QuestionReembedding } from "~/utils/content";

const props = defineProps<{ workspaceId: string; reembedding: QuestionReembedding; refreshing: boolean }>();
const emit = defineEmits<{ refresh: [] }>();
const { t, locale } = useI18n();
const api = useApi();
const toast = useToast();
// 残りがなくなると枠ごと消えるので、終わったことを知らせる
watch(
  () => props.reembedding,
  (now, before) => {
    if (before.state === "running" && now.state !== "running" && now.questions === 0) toast.show(t("questionLog.reembedding.finished"));
  },
);

const starting = ref(false);
const error = ref<unknown>(null);
async function start() {
  starting.value = true;
  error.value = null;
  try {
    await api.post(`/workspaces/${props.workspaceId}/question-log/reembedding`);
    toast.show(t("questionLog.reembedding.started"));
    emit("refresh");
  } catch (e) {
    // 見積もりを見た後に、ほかの人の作り直しなどで残りがなくなった。古い見積もりを読み直す
    if (e instanceof ApiError && e.code === "nothing_to_reembed") {
      toast.show(t("errors.nothing_to_reembed"), "info");
      emit("refresh");
    } else error.value = e;
  } finally {
    starting.value = false;
  }
}
</script>

<template>
  <div v-if="reembedding.questions > 0 || reembedding.state === 'running'" class="grid gap-2 rounded-md border p-3" data-testid="question-reembedding">
    <template v-if="reembedding.state === 'running'">
      <p role="status">{{ t("questionLog.reembedding.running", { questions: reembedding.questions.toLocaleString(locale) }) }}</p>
      <div>
        <Button variant="outline" size="sm" :disabled="refreshing" data-testid="reembedding-refresh" @click="emit('refresh')">{{ t("questionLog.reembedding.refresh") }}</Button>
      </div>
    </template>
    <template v-else>
      <Alert v-if="reembedding.state !== 'idle'" variant="destructive" data-testid="reembedding-stopped">
        <AlertDescription>{{ t(`questionLog.reembedding.${reembedding.state}`) }}</AlertDescription>
      </Alert>
      <p>
        {{
          t("questionLog.reembedding.estimate", {
            questions: reembedding.questions.toLocaleString(locale),
            tokens: reembedding.estimatedTokens.toLocaleString(locale),
          })
        }}
        <template v-if="reembedding.estimatedCost !== null">
          {{ t("questionLog.reembedding.estimateCost", { cost: reembedding.estimatedCost.toLocaleString(locale, { maximumFractionDigits: 4 }) }) }}
        </template>
      </p>
      <p class="text-muted-foreground">{{ t("questionLog.reembedding.help") }}</p>
      <div>
        <Button size="sm" :disabled="starting || refreshing" data-testid="reembedding-start" @click="start">{{ t("questionLog.reembedding.start") }}</Button>
      </div>
    </template>
    <FormError :error="error" />
  </div>
</template>
