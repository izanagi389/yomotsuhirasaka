<script setup lang="ts">
// 質問ログと「書くべき記事の候補」（09-qa-chatbot.md「質問ログ」、Q14, Q20, Q76）。重い権限 viewQuestionLog を持つ人が使う
// （管理者にも既定では付かない）。見るには再認証が要り、見るたびに監査ログに残る（サーバー）。
// - 候補: 答えられなかった質問を、意味の近さでまとめたもの（件数の多い順）。質問文はマスクしたもの。質問ごとにも、まとまりごとにも消せる
// - 埋め込みがなくてまとめられていない質問は、見積もりを見てから作り直せる（ReembeddingPanel）
// - 直近の日ごとの件数（答えた・情報なし・拒否・エラー）
// - 候補から、書くべき記事の構成案を作れる（AI支援。M4。OutlinePanel）
// 質問文は文字として出す（v-html は使わない）。
import type { QuestionCandidate, QuestionLogView } from "~/utils/content";
import QuestionGroupItem from "~/components/questions/QuestionGroupItem.vue";
import ReembeddingPanel from "~/components/questions/ReembeddingPanel.vue";

const route = useRoute();
const ws = route.params.ws as string;
const { t, locale } = useI18n();
const api = useApi();
const { workspace, error: wsError } = await useWorkspace(ws);
const allowed = computed(() => hasPermission(workspace.value, "viewQuestionLog"));
const { data, error, refresh, status } = await useAsyncData(`question-log:${ws}`, () =>
  allowed.value ? api.get<QuestionLogView>(`/workspaces/${ws}/question-log`) : Promise.resolve(null),
);

/** 最後に読めた質問ログ。読み直しに失敗しても（再認証の取り消しなど）、見ていた一覧と構成案を残す。 */
const view = shallowRef(data.value);
watch(data, (d) => {
  if (d) view.value = d;
});

/** まとまりと、その見出し（いちばん多い質問）。 */
const groups = computed(() =>
  (view.value?.groups ?? []).flatMap((group) => {
    const heading = group.candidates[0];
    return heading ? [{ group, heading }] : [];
  }),
);

/** 消してよいか確かめている候補（1つ、またはまとまりのすべて）。 */
const deleting = ref<QuestionCandidate[]>([]);
const confirming = ref(false);
const deleteDescription = computed(() => {
  const count = deleting.value.reduce((sum, c) => sum + c.count, 0).toLocaleString(locale.value);
  return deleting.value.length > 1
    ? t("questionLog.deleteGroupDescription", { questions: deleting.value.length.toLocaleString(locale.value), count })
    : t("questionLog.deleteDescription", { count });
});
function askToDelete(candidates: QuestionCandidate[]) {
  deleteError.value = null;
  deleting.value = candidates;
  confirming.value = true;
}
const busy = ref(false);
const deleteError = ref<unknown>(null);
async function remove() {
  busy.value = true;
  deleteError.value = null;
  try {
    // まとまりは見るたびに計算されるので、画面で見ていた質問を指定して消す
    await api.post(`/workspaces/${ws}/question-log/candidates/delete`, { ids: deleting.value.map((c) => c.id) });
    confirming.value = false;
  } catch (e) {
    deleteError.value = e;
    return;
  } finally {
    busy.value = false;
  }
  await refresh();
}
</script>

<template>
  <div class="grid gap-6">
    <PageHeader :title="t('nav.questions')" :description="workspace?.name" />
    <FormError :error="wsError ?? error" />
    <p v-if="workspace && !allowed" class="text-muted-foreground">{{ t("errors.forbidden") }}</p>

    <template v-else-if="view">
      <section class="grid gap-3 text-sm" data-testid="question-candidates">
        <h2 class="text-lg font-semibold">{{ t("questionLog.candidatesTitle") }}</h2>
        <p class="text-muted-foreground">{{ t("questionLog.candidatesHelp", { days: view.retentionDays }) }}</p>
        <p v-if="!view.enabled" class="text-muted-foreground" data-testid="question-log-disabled">{{ t("questionLog.disabled") }}</p>
        <p v-else-if="groups.length === 0" class="text-muted-foreground">{{ t("questionLog.noCandidates") }}</p>
        <template v-else>
          <ReembeddingPanel v-if="view.reembedding" :workspace-id="ws" :reembedding="view.reembedding" :refreshing="status === 'pending'" @refresh="refresh()" />
          <p v-else class="text-muted-foreground" data-testid="question-not-grouped">{{ view.groupSimilarity === null ? t("questionLog.groupingOff") : t("questionLog.groupingUnavailable") }}</p>
          <ul class="grid gap-2">
            <QuestionGroupItem v-for="{ group, heading } in groups" :key="heading.id" :workspace-id="ws" :group="group" :heading="heading" @remove="askToDelete" />
          </ul>
        </template>
      </section>

      <section class="grid gap-3 border-t pt-6 text-sm" data-testid="question-daily">
        <h2 class="text-lg font-semibold">{{ t("questionLog.dailyTitle") }}</h2>
        <p v-if="view.daily.length === 0" class="text-muted-foreground">{{ t("questionLog.noDaily") }}</p>
        <table v-else class="w-full max-w-2xl text-left">
          <thead class="text-muted-foreground">
            <tr>
              <th class="py-1 font-medium">{{ t("questionLog.date") }}</th>
              <th class="py-1 font-medium">{{ t("questionLog.answered") }}</th>
              <th class="py-1 font-medium">{{ t("questionLog.noInformation") }}</th>
              <th class="py-1 font-medium">{{ t("questionLog.refused") }}</th>
              <th class="py-1 font-medium">{{ t("questionLog.error") }}</th>
            </tr>
          </thead>
          <tbody class="tabular-nums">
            <tr v-for="d in view.daily" :key="d.date" class="border-t">
              <td class="py-1">{{ d.date }}</td>
              <td class="py-1">{{ d.answered }}</td>
              <td class="py-1">{{ d.noInformation }}</td>
              <td class="py-1">{{ d.refused }}</td>
              <td class="py-1">{{ d.error }}</td>
            </tr>
          </tbody>
        </table>
      </section>
    </template>

    <ConfirmDialog
      :open="confirming"
      :title="deleting.length > 1 ? t('questionLog.deleteGroupTitle') : t('questionLog.deleteTitle')"
      :description="deleteDescription"
      :confirm-label="t('questionLog.delete')"
      destructive
      :busy="busy"
      :error="deleteError"
      @update:open="(open) => !busy && (confirming = open)"
      @confirm="remove"
    />
  </div>
</template>
