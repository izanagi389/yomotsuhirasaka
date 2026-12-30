<script setup lang="ts">
// SSO必須の例外の期限を、今日からの日数で入れる欄（期限は必須で、最長は1年。INV-ORG-16）。`null`（まだ触っていない）なら既定の日数。
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

const props = defineProps<{ id: string; limits: { defaultDays: number; maxDays: number } }>();
const days = defineModel<number | null>({ required: true });
const { t } = useI18n();
const shown = computed({
  get: () => days.value ?? props.limits.defaultDays,
  set: (v: string | number) => (days.value = Number(v)),
});
</script>

<template>
  <div class="grid gap-2">
    <Label :for="id">{{ t("organization.ssoExemptions.days", { max: limits.maxDays }) }}</Label>
    <Input :id="id" v-model="shown" type="number" required min="1" :max="limits.maxDays" step="1" class="w-32" />
  </div>
</template>
