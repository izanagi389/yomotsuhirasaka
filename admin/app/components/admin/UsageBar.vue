<script setup lang="ts">
// 上限に対する使用量の棒。上限に達したら色を変える。
const props = defineProps<{ used: number; limit: number; label: string }>();
const percent = computed(() => (props.limit <= 0 ? 100 : Math.min(100, Math.round((props.used / props.limit) * 100))));
</script>

<template>
  <div class="h-2 overflow-hidden rounded-full bg-muted" role="progressbar" :aria-valuenow="percent" aria-valuemin="0" aria-valuemax="100" :aria-label="label">
    <div class="h-full rounded-full" :class="percent >= 100 ? 'bg-destructive' : 'bg-primary'" :style="{ width: `${percent}%` }" />
  </div>
</template>
