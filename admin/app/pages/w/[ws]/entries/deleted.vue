<script setup lang="ts">
// 削除した記事（/w/{ws}/entries/deleted）。削除から一定の期間（既定30日）は「復元」で下書きに戻せる
// （03-content-and-editing.md「記事の削除と復元」）。復元できるのは管理者と編集者だけ（サーバーが判定する）。
// 復元しても公開し直さない。公開し直すまで公開サイトには出ず、URLは「消えた」のまま。期間を過ぎた記事は中身が消され、ここに出ない。
import { ArrowLeft } from "@lucide/vue";

import { Button } from "@/components/ui/button";
import type { DeletedEntries, DeletedEntry } from "~/utils/content";

const route = useRoute();
const ws = route.params.ws as string;
const { t, locale } = useI18n();
const api = useApi();
const toast = useToast();
const { workspace, manifest, error: wsError } = await useWorkspace(ws);
const allowed = computed(() => canPublish(workspace.value));
const { data, error, refresh } = await useAsyncData(`deleted-entries:${ws}`, () =>
  allowed.value && manifest.value ? api.get<DeletedEntries>(`/workspaces/${ws}/deleted-entries`) : Promise.resolve(null),
);

const titleOf = (e: DeletedEntry) =>
  entryTitle(
    manifest.value?.contentTypes.find((c) => c.name === e.contentType),
    e.fields,
  );

const restoring = ref<string | null>(null);
const restoreError = ref<unknown>(null);
async function restore(e: DeletedEntry) {
  restoring.value = e.id;
  restoreError.value = null;
  try {
    await api.post(`/workspaces/${ws}/entries/${e.id}/restore`);
    toast.show(t("deletedEntries.restored", { title: titleOf(e) ?? t("entries.untitled") }));
    await refresh();
  } catch (err) {
    restoreError.value = err;
  } finally {
    restoring.value = null;
  }
}
</script>

<template>
  <div class="grid gap-6">
    <PageHeader :title="t('deletedEntries.title')" :description="data ? t('deletedEntries.help', { days: data.retentionDays }) : workspace?.name">
      <template #actions>
        <Button variant="outline" as-child>
          <NuxtLink :to="`/w/${ws}/entries`"><ArrowLeft class="size-4" />{{ t("entries.backToList") }}</NuxtLink>
        </Button>
      </template>
    </PageHeader>
    <FormError :error="wsError ?? error ?? restoreError" />
    <p v-if="workspace && !allowed" class="text-muted-foreground">{{ t("errors.forbidden") }}</p>

    <template v-else-if="data">
      <EmptyState v-if="data.entries.length === 0" :title="t('deletedEntries.empty')" />
      <div v-else class="overflow-x-auto rounded-xl border bg-card">
        <table class="w-full min-w-[640px] text-sm" data-testid="deleted-entries">
          <thead class="bg-muted/50 text-left text-xs text-muted-foreground">
            <tr>
              <th class="px-5 py-2.5 font-medium">{{ t("entries.title") }}</th>
              <th v-if="(manifest?.locales.length ?? 0) > 1" class="px-3 py-2.5 font-medium">{{ t("entries.locale") }}</th>
              <th class="px-3 py-2.5 font-medium">{{ t("deletedEntries.deletedAt") }}</th>
              <th class="px-3 py-2.5 font-medium">{{ t("deletedEntries.restorableUntil") }}</th>
              <th class="px-3 py-2.5"><span class="sr-only">{{ t("deletedEntries.restore") }}</span></th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="e in data.entries" :key="e.id" class="border-t">
              <td class="px-5 py-3 font-medium">{{ titleOf(e) ?? t("entries.untitled") }}</td>
              <td v-if="(manifest?.locales.length ?? 0) > 1" class="px-3 py-3 whitespace-nowrap text-muted-foreground">{{ localeName(e.locale, locale) }}</td>
              <td class="px-3 py-3 whitespace-nowrap text-muted-foreground">{{ formatDateTime(e.deletedAt, locale) }}</td>
              <td class="px-3 py-3 whitespace-nowrap text-muted-foreground">{{ formatDateTime(e.restorableUntil, locale) }}</td>
              <td class="px-3 py-3 text-right">
                <Button variant="outline" size="sm" :disabled="restoring !== null" @click="restore(e)">{{ t("deletedEntries.restore") }}</Button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <p class="text-sm text-muted-foreground">{{ t("deletedEntries.afterRestore") }}</p>
    </template>
  </div>
</template>
