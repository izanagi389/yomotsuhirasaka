<script setup lang="ts">
// 似た質問のまとまり1つ（09-qa-chatbot.md「似た質問のまとめ」の「表示と削除」）。
// - いちばん多い質問を見出しにし、開くと中の質問が並ぶ。質問ごとにも、まとまりごとにも消せる（確認は親の画面）
// - 似た質問のない候補は、開くものがないので見出しだけを出す
// 質問文は文字として出す（v-html は使わない）。
import { Button } from "@/components/ui/button";
import type { QuestionCandidate, QuestionGroup } from "~/utils/content";
import OutlinePanel from "~/components/assist/OutlinePanel.vue";

const props = defineProps<{ workspaceId: string; group: QuestionGroup; heading: QuestionCandidate }>();
const emit = defineEmits<{ remove: [candidates: QuestionCandidate[]] }>();
const { t, locale } = useI18n();

const questionIds = computed(() => props.group.candidates.map((c) => c.id));
const grouped = computed(() => props.group.candidates.length > 1);
/** まとまりの中で、最後に聞かれた時刻（同じ書式の UTC の文字列なので、文字列の順が時刻の順）。 */
const lastAskedAt = computed(() => props.group.candidates.reduce((last, c) => (c.lastAskedAt > last ? c.lastAskedAt : last), ""));
</script>

<template>
  <li class="grid gap-3 rounded-md border p-3" data-testid="question-group">
    <div class="flex flex-wrap items-start gap-3">
      <span class="w-full min-w-0 whitespace-pre-wrap sm:w-auto sm:flex-1 break-words font-medium">{{ heading.question }}</span>
      <span class="text-muted-foreground">{{ heading.locale }}</span>
      <span class="tabular-nums">{{ t(grouped ? "questionLog.groupCount" : "questionLog.count", { count: group.count.toLocaleString(locale) }) }}</span>
      <span class="text-muted-foreground">{{ formatDateTime(lastAskedAt, locale) }}</span>
      <Button variant="outline" size="sm" class="text-destructive hover:text-destructive" data-testid="group-delete" @click="emit('remove', group.candidates)">
        {{ grouped ? t("questionLog.deleteGroup") : t("questionLog.delete") }}
      </Button>
    </div>
    <details v-if="grouped" data-testid="group-questions">
      <summary class="cursor-pointer text-muted-foreground">{{ t("questionLog.similarQuestions", { count: group.candidates.length.toLocaleString(locale) }) }}</summary>
      <ul class="mt-2 grid gap-2 border-l pl-3">
        <li v-for="c in group.candidates" :key="c.id" class="flex flex-wrap items-start gap-3">
          <span class="w-full min-w-0 whitespace-pre-wrap sm:w-auto sm:flex-1 break-words">{{ c.question }}</span>
          <span class="tabular-nums">{{ t("questionLog.count", { count: c.count.toLocaleString(locale) }) }}</span>
          <span class="text-muted-foreground">{{ formatDateTime(c.lastAskedAt, locale) }}</span>
          <Button variant="ghost" size="sm" class="text-destructive hover:text-destructive" data-testid="question-delete" @click="emit('remove', [c])">{{ t("questionLog.delete") }}</Button>
        </li>
      </ul>
    </details>
    <OutlinePanel :workspace-id="workspaceId" :candidate-id="heading.id" :question-ids="questionIds" />
  </li>
</template>
