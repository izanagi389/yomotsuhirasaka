<script setup lang="ts">
// 削除した記事を復元できる日数（03-content-and-editing.md「記事の削除と復元」。既定30日）。ワークスペースの管理者とサーバー管理者が使う。
// 期間を過ぎた記事は、定期処理で中身（版の本文・下書きなど）が消される。短くすると、期間を過ぎた記事は次の定期処理で消える。
// 再認証・権限・値の検査はサーバーが行う（再認証のダイアログは useApi が出す）。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { RestoreSettings } from "~/utils/content";

const MIN_DAYS = 1;
const MAX_DAYS = 365;

const props = defineProps<{ workspaceId: string }>();
const { t } = useI18n();
const api = useApi();
const toast = useToast();
const path = `/workspaces/${props.workspaceId}/deleted-entries/settings`;
const { data, error } = await useAsyncData(`restore-settings:${props.workspaceId}`, () => api.get<RestoreSettings>(path));

const days = ref("30");
watch(
  data,
  (d) => {
    if (d) days.value = String(d.retentionDays);
  },
  { immediate: true },
);
const daysProblem = computed(() => {
  const n = Number(days.value);
  return Number.isInteger(n) && n >= MIN_DAYS && n <= MAX_DAYS ? null : t("restoreSettings.daysInvalid", { min: MIN_DAYS, max: MAX_DAYS });
});

const saving = ref(false);
const saveError = ref<unknown>(null);
async function save() {
  if (daysProblem.value) return;
  saving.value = true;
  saveError.value = null;
  try {
    data.value = await api.put<RestoreSettings>(path, { retentionDays: Number(days.value) });
    toast.show(t("restoreSettings.saved"));
  } catch (e) {
    saveError.value = e;
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <section class="grid gap-3 text-sm" data-testid="restore-settings">
    <h2 class="text-lg font-semibold">{{ t("restoreSettings.title") }}</h2>
    <p class="text-muted-foreground">{{ t("restoreSettings.help") }}</p>
    <FormError :error="error ?? saveError" />
    <form v-if="data" class="grid gap-3" @submit.prevent="save">
      <div class="grid gap-1.5">
        <Label for="restore-days">{{ t("restoreSettings.retentionDays", { min: MIN_DAYS, max: MAX_DAYS }) }}</Label>
        <Input id="restore-days" v-model="days" inputmode="numeric" class="max-w-32" :disabled="saving" :aria-invalid="!!daysProblem" />
        <p v-if="daysProblem" class="text-destructive" role="alert">{{ daysProblem }}</p>
      </div>
      <div>
        <Button type="submit" size="sm" :disabled="saving || !!daysProblem">{{ t("common.save") }}</Button>
      </div>
    </form>
  </section>
</template>
