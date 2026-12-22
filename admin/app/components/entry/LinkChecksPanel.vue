<script setup lang="ts">
// 記事のリンクと引用元の見張りの結果（06-corrections-and-freshness.md「リンクと引用元の見張り」）。「鮮度」の欄に出す。
// - 公開中の版の本文にあるリンクが対象（下書きのリンクは、公開するまで出ない）
// - 「確認した」は執筆者以上、「対象から外す」は編集者以上。どちらもこの記事のこのリンクだけに効く
// - 「確認した」には見ていた状態と始まりの時刻を送る。その後に変わっていれば、サーバーが断るので読み直す
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import type { LinkCheckResult } from "~/utils/content";

const props = defineProps<{ workspaceId: string; entryId: string; canConfirm: boolean; canExclude: boolean; reveal: boolean }>();
const emit = defineEmits<{ revealed: [] }>();
const { t, locale } = useI18n();
const { data: links, error, refresh } = useEntryLinkChecks(props.workspaceId, props.entryId);
const api = useApi();
const base = `/workspaces/${props.workspaceId}/entries/${props.entryId}/link-checks`;

// 知らせのあるリンクを先に出す（ほかはURLの順）
const sorted = computed(() => [...(links.value ?? [])].sort((a, b) => Number(b.needsAttention) - Number(a.needsAttention)));

/** 右の欄が自分で送れる幅ではその中だけを動かし（ページごと動くと上の帯が隠れる）、狭い画面ではページを動かす。 */
function scrollTo(section: HTMLElement) {
  const side = section.closest("aside");
  if (!side || getComputedStyle(side).overflowY !== "auto") return section.scrollIntoView({ block: "start" });
  // 欄の上に張り付いているタブの高さ（折り返しで変わる）の分を空ける
  const tabs = side.querySelector<HTMLElement>("[data-side-tabs]")?.offsetHeight ?? 0;
  side.scrollTop += section.getBoundingClientRect().top - side.getBoundingClientRect().top - tabs - 16;
}

// 知らせや「やること」から開いたときは、この欄まで動かす。上の鮮度の欄が後から伸びて位置がずれないよう、どちらのデータも届いてから動かす
const root = useTemplateRef<HTMLElement>("root");
const { data: freshness } = useNuxtData(`freshness:${props.entryId}`);
watch(
  () => props.reveal && !!root.value && !!links.value && !!freshness.value,
  (ready) => {
    if (!ready || !root.value) return;
    scrollTo(root.value);
    emit("revealed");
  },
  { flush: "post" },
);

const busy = ref(false);
const actionError = ref<unknown>(null);
async function act(action: () => Promise<unknown>) {
  busy.value = true;
  actionError.value = null;
  try {
    await action();
  } catch (e) {
    actionError.value = e;
  }
  // 断られたとき（状態が変わっていたとき）も、今の状態を見せる
  await Promise.all([refresh(), refreshNuxtData(`todo:${props.workspaceId}`)]);
  busy.value = false;
}
const confirmLink = (l: LinkCheckResult) => act(() => api.post(`${base}/confirm`, { url: l.url, status: l.status, since: l.since }));
const setExcluded = (l: LinkCheckResult, excluded: boolean) => act(() => api.put(`${base}/exclusion`, { url: l.url, excluded }));
</script>

<template>
  <section ref="root" class="grid scroll-mt-48 gap-3 text-sm" data-testid="entry-link-checks">
    <h3 class="font-medium">{{ t("linkChecks.title") }}</h3>
    <p class="text-muted-foreground">{{ t("linkChecks.entryHelp") }}</p>
    <FormError :error="error ?? actionError" />
    <p v-if="links && links.length === 0" class="text-muted-foreground" data-testid="link-checks-empty">{{ t("linkChecks.none") }}</p>
    <ul v-else class="grid gap-2">
      <li v-for="l in sorted" :key="l.url" class="grid gap-1.5 rounded-md border p-2" :class="l.needsAttention ? 'border-warning/50 bg-warning/10' : ''" data-testid="link-check">
        <a :href="l.url" target="_blank" rel="noopener noreferrer" class="break-all text-primary underline">{{ l.url }}</a>
        <div class="flex flex-wrap items-center gap-2">
          <Badge :variant="l.status === 'broken' ? 'destructive' : 'outline'">{{ t(`linkChecks.status.${l.status}`) }}</Badge>
          <span v-if="l.checkedAt" class="text-xs text-muted-foreground">{{ t("linkChecks.checkedAt", { at: formatDateTime(l.checkedAt, locale) }) }}</span>
        </div>
        <p class="text-xs text-muted-foreground">{{ t(`linkChecks.statusHelp.${l.status}`) }}</p>
        <div class="flex flex-wrap gap-2">
          <Button v-if="canConfirm && l.needsAttention" size="sm" variant="outline" :disabled="busy" :aria-label="t('linkChecks.confirmLabel', { url: l.url })" data-testid="link-check-confirm" @click="confirmLink(l)">
            {{ t("linkChecks.confirm") }}
          </Button>
          <template v-if="canExclude && l.status !== 'notHttps'">
            <Button v-if="l.status === 'excluded'" size="sm" variant="outline" :disabled="busy" :aria-label="t('linkChecks.includeLabel', { url: l.url })" data-testid="link-check-include" @click="setExcluded(l, false)">
              {{ t("linkChecks.include") }}
            </Button>
            <Button v-else size="sm" variant="ghost" :disabled="busy" :aria-label="t('linkChecks.excludeLabel', { url: l.url })" data-testid="link-check-exclude" @click="setExcluded(l, true)">
              {{ t("linkChecks.exclude") }}
            </Button>
          </template>
        </div>
      </li>
    </ul>
    <LinkCheckNow :workspace-id="workspaceId" :can-run="canExclude" @progress="refresh()" />
  </section>
</template>
