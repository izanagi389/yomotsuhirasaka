<script setup lang="ts">
// 組織の設定（11-permissions-and-audit.md「組織」）。その組織の管理者とサーバー管理者が使う（多要素認証が要る）。
// 権限の判断はサーバー。管理者でない組織は、存在しない組織と同じ「見つかりません」になる（INV-ORG-01）。
// 「基本と上限」のタブは、サーバー管理者だけに出す。
// `?tab=workspaces` などで開くタブを選べる。管理する組織が2つ以上なら、ここで切り替えられる。
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import InvitationsPanel from "~/components/admin/InvitationsPanel.vue";
import NotificationsPanel from "~/components/admin/NotificationsPanel.vue";
import OrganizationAdminsPanel from "~/components/admin/OrganizationAdminsPanel.vue";
import OrganizationAuditPanel from "~/components/admin/OrganizationAuditPanel.vue";
import OrganizationLlmPanel from "~/components/admin/OrganizationLlmPanel.vue";
import OrganizationMembersPanel from "~/components/admin/OrganizationMembersPanel.vue";
import OrganizationServerPanel from "~/components/admin/OrganizationServerPanel.vue";
import OrganizationSsoPanel from "~/components/admin/OrganizationSsoPanel.vue";
import OrganizationTemplatesPanel from "~/components/admin/OrganizationTemplatesPanel.vue";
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
// SSO必須のために届かない組織も「見つかりません」になる。自分の所属する組織なら、代わりに、使えるようにする方法を案内する
const { data: own } = await useOwnOrganizations();
const closed = computed(() => !organization.value && !!own.value?.some((o) => o.id === org && o.ssoSignInRequired));

const TABS = ["members", "invitations", "admins", "sso", "workspaces", "templates", "usage", "llm", "notifications", "audit", ...(me.value?.isServerAdmin ? ["server"] : [])];
// 開いているタブは URL で持つ（この画面の中のリンクでも、別のタブを開けるように）
const tab = computed({
  get: () => (TABS.includes(String(route.query.tab)) ? String(route.query.tab) : "members"),
  set: (value) => void navigateTo({ query: { tab: value } }, { replace: true }),
});

// 監査ログ・通知・テンプレートに、ID の代わりに名前を出す（取れなければ ID のまま）
const { data: members } = useOrganizationMembers(org);
const { data: workspaces } = useOrganizationWorkspaces(org);
const people = computed(() => Object.fromEntries((members.value ?? []).map((m) => [m.userId, m.email])));
const workspaceNames = computed(() => Object.fromEntries((workspaces.value ?? []).map((w) => [w.id, w.name])));
const names = computed(() => ({ ...people.value, ...workspaceNames.value, ...(organization.value ? { [org]: organization.value.name } : {}) }));
// 例外に指定する招待は、指定してよい人にだけ出す（判断はサーバー）
const { data: exemptions, canManage: canExempt } = useSsoExemptions(org);
const invitationExemption = computed(() => (canExempt.value ? (exemptions.value ?? undefined) : undefined));
const { data: notifications } = useNotifications(`/organizations/${org}`);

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
    <SsoRequiredNotice v-if="closed" :organization-id="org" />
    <FormError v-else :error="error" />
    <Tabs v-if="organization" v-model="tab">
      <TabsList>
        <TabsTrigger value="members" data-testid="tab-members">{{ t("adminTabs.members") }}</TabsTrigger>
        <TabsTrigger value="invitations" data-testid="tab-invitations">{{ t("adminTabs.invitations") }}</TabsTrigger>
        <TabsTrigger value="admins" data-testid="tab-admins">{{ t("organization.admins.title") }}</TabsTrigger>
        <TabsTrigger value="sso" data-testid="tab-sso">{{ t("organization.sso.tab") }}</TabsTrigger>
        <TabsTrigger value="workspaces" data-testid="tab-workspaces">{{ t("workspaces.title") }}</TabsTrigger>
        <TabsTrigger value="templates" data-testid="tab-templates">{{ t("bundledTemplates.title") }}</TabsTrigger>
        <TabsTrigger value="usage" data-testid="tab-usage">{{ t("organization.usage.title") }}</TabsTrigger>
        <TabsTrigger value="llm" data-testid="tab-llm">{{ t("organization.llmSettings.tab") }}</TabsTrigger>
        <TabsTrigger value="notifications" data-testid="tab-notifications">
          {{ notifications && notifications.length > 0 ? t("notifications.titleCount", { n: notifications.length }) : t("notifications.title") }}
        </TabsTrigger>
        <TabsTrigger value="audit" data-testid="tab-audit">{{ t("adminTabs.audit") }}</TabsTrigger>
        <TabsTrigger v-if="me?.isServerAdmin" value="server" data-testid="tab-server">{{ t("organization.server.title") }}</TabsTrigger>
      </TabsList>
      <TabsContent value="members" class="mt-4"><OrganizationMembersPanel :organization="organization" /></TabsContent>
      <TabsContent value="invitations" class="mt-4 grid gap-4">
        <p class="text-muted-foreground">{{ t("organization.invitationsHelp") }}</p>
        <InvitationsPanel :base-path="`/organizations/${org}`" :sso-exemption="invitationExemption" />
      </TabsContent>
      <TabsContent value="admins" class="mt-4"><OrganizationAdminsPanel :organization="organization" /></TabsContent>
      <TabsContent value="sso" class="mt-4"><OrganizationSsoPanel :organization="organization" /></TabsContent>
      <TabsContent value="workspaces" class="mt-4"><OrganizationWorkspacesPanel :organization="organization" @changed="workspacesChanged" /></TabsContent>
      <TabsContent value="templates" class="mt-4"><OrganizationTemplatesPanel :organization="organization" :workspaces="workspaceNames" /></TabsContent>
      <TabsContent value="usage" class="mt-4"><OrganizationUsagePanel :organization="organization" /></TabsContent>
      <TabsContent value="llm" class="mt-4"><OrganizationLlmPanel :organization="organization" /></TabsContent>
      <TabsContent value="notifications" class="mt-4">
        <NotificationsPanel :base-path="`/organizations/${org}`" :help="t('organization.notificationsHelp')" :people="names" />
      </TabsContent>
      <TabsContent value="audit" class="mt-4"><OrganizationAuditPanel :organization="organization" :people="people" :workspaces="workspaceNames" /></TabsContent>
      <TabsContent v-if="me?.isServerAdmin" value="server" class="mt-4"><OrganizationServerPanel :organization="organization" @updated="updated" /></TabsContent>
    </Tabs>
  </div>
</template>
