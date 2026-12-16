<script setup lang="ts">
// ワークスペースの削除の確認（11-permissions-and-audit.md「ワークスペースと利用者」、INV-TEN-07・08）。サーバー管理者と、その組織の管理者だけが使う。
// すぐに完全に消し、元に戻せない。
const props = defineProps<{ workspaceId: string; name: string }>();
const open = defineModel<boolean>("open", { required: true });
const emit = defineEmits<{ deleted: [] }>();
const { t } = useI18n();
const api = useApi();
const toast = useToast();

async function remove(confirmName: string) {
  await api.del(`/workspaces/${props.workspaceId}`, {}, { confirmName });
  open.value = false;
  toast.show(t("workspaceDelete.done", { name: props.name }));
  await refreshNuxtData("workspaces");
  emit("deleted");
}
</script>

<template>
  <DeleteByNameDialog
    v-model:open="open"
    :name="name"
    :title="t('workspaceDelete.confirmTitle', { name })"
    :help="t('workspaceDelete.help')"
    :label="t('workspaceDelete.typeName', { name })"
    :confirm-label="t('workspaceDelete.delete')"
    :input-id="`workspace-delete-name-${workspaceId}`"
    test-id="workspace-delete"
    :remove="remove"
  />
</template>
