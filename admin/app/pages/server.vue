<script setup lang="ts">
// サーバー管理者の画面: 組織の一覧と作成、インスタンス単位の通知、利用者（リセットの発行）、同梱のテンプレートのデプロイ、埋め込みモデルの切り替え、インスタンス全体の監査ログ。
// 権限の判断はサーバー。`?tab=embedding` などで開くタブを選べる（to-do のカードから飛ぶため）。
// サーバー管理者自身のリセットは、どの経路でもできない（サーバーのCLIで行う。INV-AUTH-10）。
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import AuditPanel from "~/components/admin/AuditPanel.vue";
import BundledTemplatesPanel from "~/components/admin/BundledTemplatesPanel.vue";
import EmbeddingSwitchPanel from "~/components/admin/EmbeddingSwitchPanel.vue";
import IssuedReset from "~/components/admin/IssuedReset.vue";
import NotificationsPanel from "~/components/admin/NotificationsPanel.vue";
import OrganizationsPanel from "~/components/admin/OrganizationsPanel.vue";

interface UserInfo {
  id: string;
  email: string;
  isServerAdmin: boolean;
  disabled: boolean;
  mfaEnabled: boolean;
}

const { t } = useI18n();
const api = useApi();
const { me } = useAuth();
const TABS = ["workspaces", "organizations", "users", "templates", "notifications", "embedding", "audit"];
const route = useRoute();
const tab = ref(TABS.includes(String(route.query.tab)) ? String(route.query.tab) : "workspaces");
const { data: users, error } = await useAsyncData("server:users", () =>
  me.value?.isServerAdmin ? api.get<UserInfo[]>("/users") : Promise.resolve([] as UserInfo[]),
);
const { data: workspaces, error: workspacesError } = await useWorkspaces();
// 組織が2つ以上あるときだけ、ワークスペースの表に組織の名前を出す
const { data: organizations } = await useManagedOrganizations();
const showOrganization = computed(() => (organizations.value?.length ?? 0) > 1);
const organizationName = (id: string) => organizations.value?.find((o) => o.id === id)?.name;
const people = computed(() => Object.fromEntries((users.value ?? []).map((u) => [u.id, u.email])));

// 組織の単位の通知には、対象に組織の ID が入る
const notificationNames = computed(() => ({ ...people.value, ...Object.fromEntries((organizations.value ?? []).map((o) => [o.id, o.name])) }));
const workspaceNames = computed(() => Object.fromEntries((workspaces.value ?? []).map((w) => [w.id, w.name])));
const defaultOrganization = computed(() => organizations.value?.find((o) => o.isDefault));

const { issued, issueError, issuing, issueReset } = useIssuedReset(() => "/users");
</script>

<template>
  <div class="grid gap-6 text-sm">
    <PageHeader :title="t('server.title')" />
    <p v-if="!me?.isServerAdmin" class="text-muted-foreground">{{ t("errors.forbidden") }}</p>
    <Tabs v-else v-model="tab">
      <TabsList>
        <TabsTrigger value="workspaces" data-testid="tab-workspaces">{{ t("workspaces.title") }}</TabsTrigger>
        <TabsTrigger value="organizations" data-testid="tab-organizations">{{ t("organization.label") }}</TabsTrigger>
        <TabsTrigger value="users">{{ t("server.users") }}</TabsTrigger>
        <TabsTrigger value="templates" data-testid="tab-templates">{{ t("bundledTemplates.title") }}</TabsTrigger>
        <TabsTrigger value="notifications" data-testid="tab-notifications">{{ t("notifications.title") }}</TabsTrigger>
        <TabsTrigger value="embedding" data-testid="tab-embedding">{{ t("embeddingSwitch.title") }}</TabsTrigger>
        <TabsTrigger value="audit">{{ t("adminTabs.audit") }}</TabsTrigger>
      </TabsList>
      <TabsContent value="workspaces" class="mt-4 grid gap-4" data-testid="server-workspaces">
        <FormError :error="workspacesError" />
        <p class="text-sm text-muted-foreground">{{ t("server.workspacesHelp") }}</p>
        <EmptyState v-if="workspaces && workspaces.length === 0" :title="t('server.workspacesEmpty')" :description="t('server.workspacesEmptyHelp')">
          <Button as-child variant="outline"><NuxtLink to="/">{{ t("server.openWorkspaces") }}</NuxtLink></Button>
        </EmptyState>
        <div v-else class="relative overflow-x-auto rounded-lg border bg-card">
          <table class="w-full min-w-[560px] text-sm">
            <thead class="bg-muted/50 text-left text-xs text-muted-foreground">
              <tr>
                <th class="px-4 py-2.5 font-medium">{{ t("workspaces.name") }}</th>
                <th v-if="showOrganization" class="px-3 py-2.5 font-medium">{{ t("organization.label") }}</th>
                <th class="px-3 py-2.5 font-medium">{{ t("workspaces.template") }}</th>
                <th class="px-3 py-2.5 font-medium">{{ t("workspaces.schemaColumn") }}</th>
                <th class="px-3 py-2.5 font-medium">{{ t("workspaces.yourRole") }}</th>
                <th class="w-12 px-3 py-2.5"><span class="sr-only">{{ t("workspaces.actionsColumn") }}</span></th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="w in workspaces ?? []" :key="w.id" class="border-t">
                <td class="px-4 py-2.5">
                  <NuxtLink :to="`/w/${w.id}`" class="flex items-center gap-2.5 font-medium hover:underline"><Kamon :id="w.id" :crest="w.crest" :size="24" />{{ w.name }}</NuxtLink>
                </td>
                <td v-if="showOrganization" class="px-3 py-2.5">{{ organizationName(w.organizationId) }}</td>
                <td class="px-3 py-2.5">{{ w.template }}</td>
                <td class="px-3 py-2.5" :class="w.schemaState === 'ok' ? 'text-muted-foreground' : 'text-warning-text'">{{ t(`workspaces.schema.${w.schemaState}`) }}</td>
                <td class="px-3 py-2.5 text-muted-foreground">{{ w.role ? t(`roles.${w.role}`) : t("roles.serverAdmin") }}</td>
                <td class="px-3 py-1.5 text-right"><WorkspaceActions :workspace="w" /></td>
              </tr>
            </tbody>
          </table>
        </div>
      </TabsContent>
      <TabsContent value="organizations" class="mt-4"><OrganizationsPanel /></TabsContent>
      <TabsContent value="users" class="mt-4 grid gap-4">
        <FormError :error="error ?? issueError" />
        <IssuedReset v-model="issued" />
        <ul class="grid gap-2">
          <li v-for="u in users ?? []" :key="u.id" class="flex flex-wrap items-center gap-2 rounded-md border p-3">
            <span class="font-medium">{{ u.email }}</span>
            <Badge v-if="u.isServerAdmin">{{ t("roles.serverAdmin") }}</Badge>
            <Badge v-if="u.disabled" variant="destructive">{{ t("server.disabled") }}</Badge>
            <Badge v-if="!u.mfaEnabled" variant="outline">{{ t("members.noMfa") }}</Badge>
            <div v-if="!u.isServerAdmin" class="ml-auto flex gap-2">
              <Button size="sm" variant="outline" :disabled="issuing" @click="issueReset(u, 'password')">{{ t("members.issuePasswordReset") }}</Button>
              <Button size="sm" variant="outline" :disabled="issuing || !u.mfaEnabled" @click="issueReset(u, 'mfa')">{{ t("members.issueMfaReset") }}</Button>
            </div>
            <span v-else class="ml-auto text-muted-foreground">{{ t("server.cliOnly") }}</span>
          </li>
        </ul>
      </TabsContent>
      <TabsContent value="templates" class="mt-4 grid gap-4">
        <p v-if="showOrganization && defaultOrganization" data-testid="templates-organization">{{ t("server.templatesOrganization", { name: defaultOrganization.name }) }}</p>
        <BundledTemplatesPanel :workspaces="workspaceNames" />
      </TabsContent>
      <TabsContent value="notifications" class="mt-4"><NotificationsPanel :help="t('notifications.serverHelp')" :people="notificationNames" /></TabsContent>
      <TabsContent value="embedding" class="mt-4"><EmbeddingSwitchPanel /></TabsContent>
      <TabsContent value="audit" class="mt-4"><AuditPanel :people="people" /></TabsContent>
    </Tabs>
  </div>
</template>
