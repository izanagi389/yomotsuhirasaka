<script setup lang="ts">
// リンクと引用元の見張りの知らせ（記事の画面の上）。記事を編集できる人に、まだ「確認した」にしていない問題があるときだけ出す。
// データは「鮮度」の欄と同じキーで共有する（欄で「確認した」にすると、ここも消える）。
import { Button } from "@/components/ui/button";

const props = defineProps<{ workspaceId: string; entryId: string }>();
const emit = defineEmits<{ openTab: [tab: string] }>();
const { t } = useI18n();
const { data: links } = useEntryLinkChecks(props.workspaceId, props.entryId);
const problems = computed(() => (links.value ?? []).filter((l) => l.needsAttention).length);
</script>

<template>
  <div v-if="problems > 0" class="flex flex-wrap items-center gap-3 rounded-md border border-warning/50 bg-warning/10 p-3 text-sm" role="status" data-testid="notice-links">
    <span class="flex-1">{{ t("todo.notice.links", { n: problems }) }}</span>
    <Button size="sm" variant="outline" @click="emit('openTab', 'links')">{{ t("todo.notice.openLinks") }}</Button>
  </div>
</template>
