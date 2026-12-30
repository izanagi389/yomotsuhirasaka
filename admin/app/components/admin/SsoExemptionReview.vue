<script setup lang="ts">
// 管理者や所属者を外すときに、その人が決めたSSO必須の例外を見せる。取り消すものを選べる（既定はすべて）。
import type { SsoExemption } from "~/utils/organization";

/** `removed` は、人はもう外し、例外の取り消しだけが残っているか。 */
defineProps<{ exemptions: SsoExemption[]; canManage: boolean; removed: boolean }>();
/** 一緒に取り消す人の利用者ID。 */
const chosen = defineModel<string[]>({ required: true });
const { t, locale } = useI18n();
</script>

<template>
  <fieldset v-if="exemptions.length > 0" class="grid gap-2 rounded-md border p-3 text-sm" data-testid="exemption-review">
    <legend class="px-1 font-medium">{{ t("organization.ssoExemptions.reviewTitle") }}</legend>
    <p v-if="removed" role="alert" class="text-destructive" data-testid="exemption-leftover">{{ t("organization.ssoExemptions.leftover") }}</p>
    <p class="text-muted-foreground">{{ t(canManage ? "organization.ssoExemptions.reviewHelp" : "organization.ssoExemptions.reviewReadOnly") }}</p>
    <div class="grid max-h-60 gap-2 overflow-y-auto">
      <label v-for="e in exemptions" :key="e.userId" class="flex items-start gap-2">
        <input v-model="chosen" type="checkbox" class="mt-1" :value="e.userId" :disabled="!canManage" />
        <span class="break-all">
          {{ e.email }}
          <span class="block text-xs text-muted-foreground">{{ t("organization.ssoExemptions.until", { at: formatDateTime(e.expiresAt, locale) }) }}</span>
        </span>
      </label>
    </div>
  </fieldset>
</template>
