<script setup lang="ts">
// リンクと引用元の見張りの設定（06-corrections-and-freshness.md「リンクと引用元の見張り」。既定は7日ごと）。
// 間隔の変更はワークスペースの管理者とサーバー管理者。再認証・権限・値の検査はサーバーが行う（再認証のダイアログは useApi が出す）。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { LinkCheckSettings } from "~/utils/content";

const MIN_DAYS = 1;
const MAX_DAYS = 30;
const DEFAULT_DAYS = 7;

const props = defineProps<{ workspaceId: string }>();
const { t } = useI18n();
const api = useApi();
const toast = useToast();
const { overview, refresh } = useLinkChecks(props.workspaceId);

const scheduled = ref(true);
const days = ref(String(DEFAULT_DAYS));
// 保存した値が変わったときだけ入れ直す（確かめている間の取り直しで、書きかけの値を消さない）
watch(
  () => overview.value?.intervalDays,
  (interval) => {
    if (interval === undefined) return;
    scheduled.value = interval !== null;
    if (interval !== null) days.value = String(interval);
  },
  { immediate: true },
);
const daysProblem = computed(() => {
  if (!scheduled.value) return null;
  const n = Number(days.value);
  return Number.isInteger(n) && n >= MIN_DAYS && n <= MAX_DAYS ? null : t("linkChecks.daysInvalid", { min: MIN_DAYS, max: MAX_DAYS });
});

const saving = ref(false);
const saveError = ref<unknown>(null);
async function save() {
  if (daysProblem.value) return;
  saving.value = true;
  saveError.value = null;
  try {
    const settings: LinkCheckSettings = { intervalDays: scheduled.value ? Number(days.value) : null };
    await api.put<LinkCheckSettings>(`/workspaces/${props.workspaceId}/link-checks/settings`, settings);
    await refresh();
    toast.show(t("linkChecks.saved"));
  } catch (e) {
    saveError.value = e;
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <section class="grid gap-3 text-sm" data-testid="link-check-settings">
    <h2 class="text-lg font-semibold">{{ t("linkChecks.title") }}</h2>
    <p class="text-muted-foreground">{{ t("linkChecks.settingsHelp") }}</p>
    <FormError :error="saveError" />
    <form v-if="overview" class="grid gap-3" @submit.prevent="save">
      <label class="flex items-center gap-2">
        <input v-model="scheduled" type="checkbox" :disabled="saving" />
        {{ t("linkChecks.scheduled") }}
      </label>
      <div v-if="scheduled" class="grid gap-1.5">
        <Label for="link-check-days">{{ t("linkChecks.intervalDays", { min: MIN_DAYS, max: MAX_DAYS }) }}</Label>
        <Input id="link-check-days" v-model="days" inputmode="numeric" class="max-w-32" :disabled="saving" :aria-invalid="!!daysProblem" />
        <p v-if="daysProblem" class="text-destructive" role="alert">{{ daysProblem }}</p>
      </div>
      <div>
        <Button type="submit" size="sm" :disabled="saving || !!daysProblem">{{ t("common.save") }}</Button>
      </div>
    </form>
    <LinkCheckNow :workspace-id="workspaceId" can-run />
  </section>
</template>
