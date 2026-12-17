<script setup lang="ts">
// 公開を終える日時の知らせ（03-content-and-editing.md「公開の終了の予約」）。記事の画面の上に出す。
// 変更と取り消しは公開できる人だけ（照合はサーバー）。
import { Button } from "@/components/ui/button";

const props = defineProps<{ workspaceId: string; entryId: string; unpublishAt: string; canPublish: boolean }>();
const emit = defineEmits<{ change: []; cancelled: [] }>();
const { t, locale } = useI18n();
const api = useApi();
const { confirm } = useConfirm();

const busy = ref(false);
const error = ref<unknown>(null);
async function cancel() {
  const ok = await confirm({
    title: t("confirmations.unpublishScheduleCancel.title"),
    description: t("confirmations.unpublishScheduleCancel.description"),
    confirmLabel: t("unpublishSchedule.cancel"),
  });
  if (!ok) return;
  busy.value = true;
  error.value = null;
  try {
    await api.del(`/workspaces/${props.workspaceId}/entries/${props.entryId}/unpublish-schedule`);
    emit("cancelled");
  } catch (e) {
    error.value = e;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-2">
    <FormError :error="error" />
    <div class="flex flex-wrap items-center gap-3 rounded-md border border-info/50 bg-info/10 p-3 text-sm" role="status" data-testid="unpublish-open">
      <span class="flex-1">{{ t("unpublishSchedule.pending", { at: formatDateTime(unpublishAt, locale) }) }}</span>
      <template v-if="canPublish">
        <Button size="sm" variant="outline" :disabled="busy" data-testid="unpublish-change" @click="emit('change')">{{ t("unpublishSchedule.change") }}</Button>
        <Button size="sm" variant="outline" :disabled="busy" data-testid="unpublish-cancel" @click="cancel">{{ t("unpublishSchedule.cancel") }}</Button>
      </template>
    </div>
  </div>
</template>
