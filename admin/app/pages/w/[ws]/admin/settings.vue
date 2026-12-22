<script setup lang="ts">
// ワークスペースの管理: 設定（紋・編集の引き継ぎ・プレビュー・削除した記事を復元できる日数・リンクの見張り・質問ログ・関連記事の再計算）と、一番下に「危険な操作」（削除。サーバー管理者と、その組織の管理者だけ）。
import CrestPanel from "~/components/admin/CrestPanel.vue";
import LinkCheckSettingsPanel from "~/components/admin/LinkCheckSettingsPanel.vue";
import QuestionLogSettingsPanel from "~/components/admin/QuestionLogSettingsPanel.vue";
import RelatedRecomputePanel from "~/components/admin/RelatedRecomputePanel.vue";
import RestoreSettingsPanel from "~/components/admin/RestoreSettingsPanel.vue";
import WorkspaceDeletePanel from "~/components/admin/WorkspaceDeletePanel.vue";
import WorkspaceSettingsPanel from "~/components/admin/WorkspaceSettingsPanel.vue";

const ws = useRoute().params.ws as string;
const { t } = useI18n();
const { workspace } = await useWorkspace(ws);
// 削除した記事・リンクの見張り・質問ログの設定は、管理者のロールを持つ人だけ（組織の管理者でも、ロールがなければサーバーが断る。Q14）
const { administersByRole, canDelete } = useWorkspaceAccess(workspace);
</script>

<template>
  <div class="grid gap-8">
    <PageHeader :title="t('adminTabs.settings')" :description="workspace?.name" />
    <CrestPanel :workspace-id="ws" />
    <WorkspaceSettingsPanel :workspace-id="ws" />
    <RestoreSettingsPanel v-if="administersByRole" :workspace-id="ws" />
    <LinkCheckSettingsPanel v-if="administersByRole" :workspace-id="ws" />
    <QuestionLogSettingsPanel v-if="administersByRole" :workspace-id="ws" />
    <RelatedRecomputePanel :workspace-id="ws" />
    <WorkspaceDeletePanel v-if="canDelete && workspace" :workspace-id="ws" :name="workspace.name" />
  </div>
</template>
