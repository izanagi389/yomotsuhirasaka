<script setup lang="ts">
// ワークスペースの管理: テンプレートの切り替え。サーバー管理者と、その組織の管理者と、重い権限 switchTemplate を持つ管理者だけ
// （権限の判断はサーバー。持っていない人には画面を出さない）。
import TemplateSwitchPanel from "~/components/admin/TemplateSwitchPanel.vue";

const ws = useRoute().params.ws as string;
const { t } = useI18n();
const { me } = useAuth();
const { workspace } = await useWorkspace(ws);
const { canSwitchTemplate } = useWorkspaceAccess(workspace);
// 書き出しには記事の本文が入るので、ロールのない組織の管理者にはサーバーが断る（INV-ORG-05）
const canExport = computed(() => !isOrganizationAdminOnly(workspace.value, me.value));
</script>

<template>
  <div class="grid gap-6">
    <PageHeader :title="t('adminTabs.template')" :description="workspace?.name" />
    <TemplateSwitchPanel v-if="canSwitchTemplate && workspace" :workspace-id="ws" :organization-id="workspace.organizationId" :can-export="canExport" />
    <p v-else class="text-muted-foreground">{{ t("errors.forbidden") }}</p>
  </div>
</template>
