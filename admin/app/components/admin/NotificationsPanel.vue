<script setup lang="ts">
// 管理者への通知（13-security.md「管理者への通知」、計画の15番）。インスタンス単位（サーバー管理者）と、組織の単位（組織の管理者とサーバー管理者）で使う。
// まだ「確認した」にしていない、直近7日の分を古い順に出す。「確認した」は1人ずつで、監査ログの記録は変わらない。
import NotificationCard from "~/components/admin/NotificationCard.vue";
import type { AuditEntry } from "~/utils/admin";

const props = defineProps<{
  /** 組織の単位なら `/organizations/{org}`。省略するとインスタンス単位。 */
  basePath?: string;
  /** 何の通知かの説明。 */
  help: string;
  /** ID → 表示（利用者など、分かるものだけ）。 */
  people?: Record<string, string>;
}>();
const { t } = useI18n();
const api = useApi();
const { data: items, error, refresh } = useNotifications(props.basePath);
const busy = ref(false);
const readError = ref<unknown>(null);
async function read(e: AuditEntry) {
  busy.value = true;
  readError.value = null;
  try {
    await api.post(`${props.basePath ?? ""}/notifications/${e.id}/read`);
    await refresh();
  } catch (err) {
    readError.value = err;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-3 text-sm" data-testid="notifications">
    <p class="text-muted-foreground">{{ help }}</p>
    <FormError :error="error ?? readError" />
    <p v-if="items && items.length === 0" class="text-muted-foreground">{{ t("notifications.none") }}</p>
    <NotificationCard v-for="e in items ?? []" :key="e.id" :entry="e" :people="people" :busy="busy" @read="read(e)" />
  </div>
</template>
