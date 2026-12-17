<script setup lang="ts">
// 公開の終了の予約（03-content-and-editing.md）。公開中の記事と、公開を予約した記事の、公開を終える日時を決める・変える。
// 公開できる人だけ（照合はサーバー）。公開の版と下書きには触れないので、ほかの人が編集中でも使える。
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import UnpublishTimeField from "~/components/entry/UnpublishTimeField.vue";
import { fromLocalInput, toLocalInput } from "~/utils/fieldValues";

const props = defineProps<{
  workspaceId: string;
  entryId: string;
  /** いまの予約の日時（なければ null）。 */
  unpublishAt: string | null;
}>();
const open = defineModel<boolean>("open", { required: true });
const emit = defineEmits<{ changed: [] }>();
const { t } = useI18n();
const api = useApi();

const when = ref("");
const saving = ref(false);
const error = ref<unknown>(null);
watch(
  open,
  (v) => {
    if (!v) return;
    when.value = toLocalInput(props.unpublishAt);
    error.value = null;
  },
  { immediate: true },
);

async function save() {
  saving.value = true;
  error.value = null;
  try {
    await api.put(`/workspaces/${props.workspaceId}/entries/${props.entryId}/unpublish-schedule`, { unpublishAt: fromLocalInput(when.value) });
    open.value = false;
    emit("changed");
  } catch (e) {
    error.value = e;
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent>
      <DialogHeader>
        <DialogTitle>{{ t("unpublishSchedule.title") }}</DialogTitle>
        <DialogDescription>{{ t("unpublishSchedule.description") }}</DialogDescription>
      </DialogHeader>
      <FormError :error="error" />
      <UnpublishTimeField v-model="when" />
      <DialogFooter>
        <Button variant="outline" @click="open = false">{{ t("common.cancel") }}</Button>
        <Button :disabled="saving || !when" data-testid="confirm-unpublish-schedule" @click="save">{{ t("unpublishSchedule.confirm") }}</Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
