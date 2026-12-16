<script setup lang="ts">
// ワークスペースの管理: hookSecrets。管理者のロールを持つ人とサーバー管理者だけ（組織の管理者でも、ロールがなければサーバーが断る。Q14）。
import HookSecretsPanel from "~/components/admin/HookSecretsPanel.vue";

const ws = useRoute().params.ws as string;
const { t } = useI18n();
const { workspace } = await useWorkspace(ws);
const { administersByRole } = useWorkspaceAccess(workspace);
</script>

<template>
  <div class="grid gap-6">
    <PageHeader :title="t('adminTabs.hookSecrets')" :description="workspace?.name" />
    <HookSecretsPanel v-if="administersByRole" :workspace-id="ws" />
    <p v-else class="text-muted-foreground">{{ t("errors.forbidden") }}</p>
  </div>
</template>
