<script setup lang="ts">
// 発行したリセットの結果。メールで送れなかったときだけ、本人に渡すリンクを一度だけ表示する。
import type { IssuedReset } from "~/composables/useIssuedReset";

const issued = defineModel<IssuedReset | null>({ required: true });
const { t } = useI18n();
</script>

<template>
  <template v-if="issued">
    <p v-if="issued.result.delivery === 'email'" class="rounded-md border p-3" role="status">
      {{ t(issued.kind === "password" ? "members.passwordResetSent" : "members.mfaResetSent", { email: issued.email }) }}
    </p>
    <SecretOnce
      v-else-if="issued.result.resetUrl"
      :value="issued.result.resetUrl"
      :label="t(issued.kind === 'password' ? 'members.passwordResetLink' : 'members.mfaResetLink', { email: issued.email })"
      @dismiss="issued = null"
    />
  </template>
</template>
