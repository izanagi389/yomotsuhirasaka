<script setup lang="ts">
// メディアの容量の天井（PUT /workspaces/{ws}/limits の mediaBytes）。サーバー管理者と、その組織の管理者だけに出す。
// 使っている量より小さくしてもよい（今あるファイルは消さず、新しいアップロードだけを断る）。範囲と再認証の判断はサーバーが行う。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { Limits } from "~/utils/content";

const props = defineProps<{ workspaceId: string }>();
const { t } = useI18n();
const api = useApi();
const toast = useToast();
const path = `/workspaces/${props.workspaceId}/limits`;
const { data: limits, error } = useFreshAsyncData(`limits:${props.workspaceId}`, () => api.get<Limits>(path));

const size = ref("");
const useDefault = ref(false);
watch(
  limits,
  (l) => {
    size.value = l ? toGigabytes(l.mediaBytes) : "";
    useDefault.value = false;
  },
  { immediate: true },
);
const bytes = computed(() => parseGigabytes(size.value));
const invalid = computed(() => !useDefault.value && bytes.value === null);
const unchanged = computed(() => !useDefault.value && bytes.value === limits.value?.mediaBytes);

const busy = ref(false);
const saveError = ref<unknown>(null);
async function save() {
  busy.value = true;
  saveError.value = null;
  try {
    limits.value = await api.put<Limits>(path, { mediaBytes: useDefault.value ? null : bytes.value });
    toast.show(t("budget.saved"));
  } catch (e) {
    saveError.value = e;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <section class="grid gap-3 text-sm" data-testid="media-ceiling">
    <h2 class="text-lg font-semibold">{{ t("budget.mediaTitle") }}</h2>
    <p class="text-muted-foreground">{{ t("budget.mediaHelp") }}</p>
    <FormError :error="error ?? saveError" />
    <form v-if="limits" class="grid gap-3" @submit.prevent="save">
      <p class="tabular-nums">{{ t("media.usage", { used: formatBytes(limits.mediaBytesUsed), quota: formatBytes(limits.mediaBytes) }) }}</p>
      <div class="grid gap-1.5">
        <Label for="media-ceiling-size">{{ t("budget.mediaCeiling") }}</Label>
        <div class="flex flex-wrap items-center gap-3">
          <Input id="media-ceiling-size" v-model="size" inputmode="decimal" class="max-w-48" :disabled="useDefault || busy" :aria-invalid="invalid" />
          <label class="flex items-center gap-2">
            <input v-model="useDefault" type="checkbox" :disabled="busy" />
            {{ t("budget.useDefault") }}
          </label>
        </div>
        <p v-if="invalid" class="text-destructive" role="alert">{{ t("organization.caps.invalidSize") }}</p>
      </div>
      <Button type="submit" size="sm" class="w-fit" :disabled="busy || invalid || unchanged">{{ t("common.save") }}</Button>
    </form>
  </section>
</template>
