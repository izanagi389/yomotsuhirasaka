<script setup lang="ts">
// 組織の監査ログと、その書き出し先（11-permissions-and-audit.md「組織の監査ログと通知」）。組織の管理者とサーバー管理者が使う。
// 組織の操作と、組織のすべてのワークスペースの記録を出す。
import { Button } from "@/components/ui/button";
import AuditPanel from "~/components/admin/AuditPanel.vue";
import AuditSinksPanel from "~/components/admin/AuditSinksPanel.vue";

const props = defineProps<{
  organization: { id: string };
  /** 利用者のID → メールアドレス。 */
  people: Record<string, string>;
  /** ワークスペースのID → 名前。 */
  workspaces: Record<string, string>;
}>();
const { t } = useI18n();
const basePath = `/organizations/${props.organization.id}`;
const showSinks = ref(false);
</script>

<template>
  <div class="grid gap-6">
    <div class="flex flex-wrap items-start justify-between gap-3">
      <p class="max-w-2xl text-muted-foreground">{{ t("organization.auditHelp") }}</p>
      <Button variant="outline" :aria-expanded="showSinks" data-testid="audit-sinks-toggle" @click="showSinks = !showSinks">{{ t("auditSinks.toggle") }}</Button>
    </div>
    <AuditSinksPanel v-if="showSinks" :base-path="basePath" :help="t('auditSinks.helpOrganization')" />
    <AuditPanel :base-path="basePath" :people="people" :workspaces="workspaces" />
  </div>
</template>
