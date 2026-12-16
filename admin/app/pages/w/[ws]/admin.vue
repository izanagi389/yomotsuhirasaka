<script setup lang="ts">
// ワークスペースの管理（管理者・サーバー管理者・その組織の管理者）。所属者・招待・配信APIのキー・Webhook・フックの秘密・訂正の定型文・
// テンプレート・監査ログ・設定を、それぞれ別の画面（admin/*.vue）にし、サイドバーから開く。
// ここでは、入れる人かだけを確かめる。権限の最終的な判断はサーバーが行う。
// 発行や変更の多くは再認証が要り、サーバーが求めたらダイアログで確認する。
const ws = useRoute().params.ws as string;
const { t } = useI18n();
const { workspace, error } = await useWorkspace(ws);
const { administers, ready } = useWorkspaceAccess(workspace);
await ready;
</script>

<template>
  <div class="grid gap-6">
    <FormError :error="error" />
    <p v-if="workspace && !administers" class="text-muted-foreground">{{ t("errors.forbidden") }}</p>
    <NuxtPage v-else-if="workspace" />
  </div>
</template>
