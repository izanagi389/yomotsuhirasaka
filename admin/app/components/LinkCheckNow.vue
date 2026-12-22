<script setup lang="ts">
// 「今すぐ確かめる」と、見張りの今の様子（06-corrections-and-freshness.md「リンクと引用元の見張り」）。
// ワークスペース全体のリンクを、予定を待たずに確かめ始める。編集者以上。回数の上限と権限はサーバーが見る。
// 確かめている間は、画面を開いている限り様子を取り直し、そのたびに `progress` で知らせる（結果は少しずつ入る）。
import { Button } from "@/components/ui/button";

const POLL_MS = 10_000;

const props = defineProps<{ workspaceId: string; canRun: boolean }>();
const emit = defineEmits<{ progress: [] }>();
const { t, locale } = useI18n();
const api = useApi();
const { overview, error, refresh } = useLinkChecks(props.workspaceId);

const starting = ref(false);
const runError = ref<unknown>(null);
async function run() {
  starting.value = true;
  runError.value = null;
  try {
    await api.post(`/workspaces/${props.workspaceId}/link-checks/run`);
    await refresh();
  } catch (e) {
    runError.value = e;
  } finally {
    starting.value = false;
  }
}

let timer: ReturnType<typeof setInterval> | undefined;
const stop = () => clearInterval(timer);
watch(
  () => overview.value?.available === true && overview.value.running,
  (running) => {
    stop();
    if (!running) return;
    timer = setInterval(async () => {
      await refresh();
      emit("progress");
    }, POLL_MS);
  },
  { immediate: true },
);
onScopeDispose(stop);

const state = computed(() => {
  const d = overview.value;
  if (!d) return null;
  if (!d.available) return t("linkChecks.unavailable");
  if (d.running) return t("linkChecks.running");
  return d.nextRunAt ? t("linkChecks.next", { at: formatDateTime(d.nextRunAt, locale.value) }) : t("linkChecks.stopped");
});
</script>

<template>
  <div class="grid gap-2">
    <FormError :error="error ?? runError" />
    <p v-if="state" class="text-muted-foreground" role="status" data-testid="link-checks-state">{{ state }}</p>
    <template v-if="canRun && overview?.available">
      <Button class="w-fit" size="sm" variant="outline" :disabled="starting || overview.running" data-testid="link-checks-run" @click="run">{{ t("linkChecks.run") }}</Button>
      <p class="text-xs text-muted-foreground">{{ t("linkChecks.runHelp") }}</p>
    </template>
  </div>
</template>
