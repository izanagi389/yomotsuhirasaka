<script setup lang="ts">
// 組織の設定（11-permissions-and-audit.md「組織」）。その組織の管理者とサーバー管理者が使う（多要素認証が要る）。
// 権限の判断はサーバー。管理者でない組織は、存在しない組織と同じ「見つかりません」になる（INV-ORG-01）。
// 「基本と上限」のタブは、サーバー管理者だけに出す。
// `?tab=workspaces` などで開くタブを選べる。管理する組織が2つ以上なら、ここで切り替えられる。
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import InvitationsPanel from "~/components/admin/InvitationsPanel.vue";
import OrganizationAdminsPanel from "~/components/admin/OrganizationAdminsPanel.vue";
import OrganizationLlmPanel from "~/components/admin/OrganizationLlmPanel.vue";
import OrganizationMembersPanel from "~/components/admin/OrganizationMembersPanel.vue";
import OrganizationServerPanel from "~/components/admin/OrganizationServerPanel.vue";
import OrganizationSsoPanel from "~/components/admin/OrganizationSsoPanel.vue";
import OrganizationUsagePanel from "~/components/admin/OrganizationUsagePanel.vue";
import OrganizationWorkspacesPanel from "~/components/admin/OrganizationWorkspacesPanel.vue";
import type { OrganizationInfo } from "~/utils/organization";

const route = useRoute();
const org = route.params.org as string;
const { t } = useI18n();
const api = useApi();
const { prefer } = usePreferredOrganization();
const { data: organization, error, refresh } = await useAsyncData(`organization:${org}`, () => api.get<OrganizationInfo>(`/organizations/${org}`));
const { data: managed, refresh: refreshManaged } = await useManagedOrganizations();
const { me } = useAuth();

const TABS = ["members", "invitations", "admins", "sso", "workspaces", "usage", "llm", ...(me.value?.isServerAdmin ? ["server"] : [])];
const tab = ref(TABS.includes(String(route.query.tab)) ? String(route.query.tab) : "members");

/** 変えた名前や上限を、見出しと組織を選ぶ欄にも反映する。 */
async function updated(o: OrganizationInfo) {
  organization.value = o;
  await refreshManaged();
}

/** ワークスペースの数を取り直す（上限の欄と、組織の削除の確認に出す）。 */
const workspacesChanged = () => Promise.all([refresh(), refreshManaged()]);

/** 同じタブのまま、別の組織を開く。 */
function open(id: string) {
  prefer(id);
  return navigateTo({ path: `/organizations/${id}`, query: { tab: tab.value } });
}
</script>

<template>
  <div class="grid gap-6 text-sm">
    <PageHeader :title="t('organization.title')" :description="organization?.name">
      <template v-if="managed && managed.length > 1" #actions>
        <OrganizationSelect :organizations="managed" :model-value="org" @update:model-value="open" />
      </template>
    </PageHeader>
    <FormError :error="error" />
    <Tabs v-if="organization" v-model="tab">
      <TabsList>
        <TabsTrigger value="members" data-testid="tab-members">{{ t("adminTabs.members") }}</TabsTrigger>
        <TabsTrigger value="invitations" data-testid="tab-invitations">{{ t("adminTabs.invitations") }}</TabsTrigger>
        <TabsTrigger value="admins" data-testid="tab-admins">{{ t("organization.admins.title") }}</TabsTrigger>
        <TabsTrigger value="sso" data-testid="tab-sso">{{ t("organization.sso.tab") }}</TabsTrigger>
        <TabsTrigger value="workspaces" data-testid="tab-workspaces">{{ t("workspaces.title") }}</TabsTrigger>
        <TabsTrigger value="usage" data-testid="tab-usage">{{ t("organization.usage.title") }}</TabsTrigger>
        <TabsTrigger value="llm" data-testid="tab-llm">{{ t("organization.llmSettings.tab") }}</TabsTrigger>
        <TabsTrigger v-if="me?.isServerAdmin" value="server" data-testid="tab-server">{{ t("organization.server.title") }}</TabsTrigger>
      </TabsList>
      <TabsContent value="members" class="mt-4"><OrganizationMembersPanel :organization="organization" /></TabsContent>
      <TabsContent value="invitations" class="mt-4 grid gap-4">
        <p class="text-muted-foreground">{{ t("organization.invitationsHelp") }}</p>
        <InvitationsPanel :base-path="`/organizations/${org}`" />
      </TabsContent>
      <TabsContent value="admins" class="mt-4"><OrganizationAdminsPanel :organization="organization" /></TabsContent>
      <TabsContent value="sso" class="mt-4"><OrganizationSsoPanel :organization="organization" /></TabsContent>
      <TabsContent value="workspaces" class="mt-4"><OrganizationWorkspacesPanel :organization="organization" @changed="workspacesChanged" /></TabsContent>
      <TabsContent value="usage" class="mt-4"><OrganizationUsagePanel :organization="organization" /></TabsContent>
      <TabsContent value="llm" class="mt-4"><OrganizationLlmPanel :organization="organization" /></TabsContent>
      <TabsContent v-if="me?.isServerAdmin" value="server" class="mt-4"><OrganizationServerPanel :organization="organization" @updated="updated" /></TabsContent>
    </Tabs>
  </div>
</template>
