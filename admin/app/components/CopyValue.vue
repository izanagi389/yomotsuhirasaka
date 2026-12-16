<script setup lang="ts">
// コピーのボタンが付いた値（URL・一度だけ表示する秘密の値など）。属性（data-testid など）は値の要素に付ける。
import { Check, Copy } from "@lucide/vue";

import { Button } from "@/components/ui/button";

defineOptions({ inheritAttrs: false });
const props = defineProps<{ value: string }>();
const { t } = useI18n();
const copied = ref(false);

async function copy() {
  try {
    await navigator.clipboard.writeText(props.value);
    copied.value = true;
    setTimeout(() => (copied.value = false), 2000);
  } catch {
    copied.value = false;
  }
}
</script>

<template>
  <div class="flex items-center gap-2">
    <code class="min-w-0 flex-1 rounded bg-muted px-2 py-1 font-mono text-xs break-all text-foreground" v-bind="$attrs">{{ value }}</code>
    <Button type="button" size="sm" variant="outline" :aria-label="t('secretOnce.copy')" @click="copy">
      <component :is="copied ? Check : Copy" class="size-4" />
    </Button>
  </div>
</template>
