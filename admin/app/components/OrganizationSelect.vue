<script setup lang="ts">
// 組織を選ぶ欄。組織が2つ以上あるときだけ、使う側が出す（1つだけなら、組織のことを見せない）。
defineProps<{ organizations: { id: string; name: string }[] }>();
const model = defineModel<string>({ required: true });
const { t } = useI18n();
</script>

<template>
  <label class="flex items-center gap-2 text-sm">
    <span class="text-muted-foreground">{{ t("organization.label") }}</span>
    <select v-model="model" class="h-9 max-w-60 rounded-md border bg-background px-2" data-testid="organization-select">
      <option v-for="o in organizations" :key="o.id" :value="o.id">{{ o.name }}</option>
    </select>
  </label>
</template>
