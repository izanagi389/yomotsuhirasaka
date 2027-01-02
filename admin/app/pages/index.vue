<script setup lang="ts">
// 入り口: 所属しているワークスペースの一覧（サーバー管理者はすべて）。選ぶと記事の一覧へ。
// 組織が2つ以上あるときは、組織を選ぶ欄を出し、選んだ組織のワークスペースだけを並べる。
// サーバー管理者と組織の管理者は、ここでワークスペースを作る（WorkspaceCreateDialog）。
import { Plus } from "@lucide/vue";

import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

const { t } = useI18n();
const { me } = useAuth();
const { data: all, error } = await useWorkspaces();
const { organizations, allClosed, error: organizationsError, current: organization, selectable, canCreate: createAllowed, select } = await useOrganizationScope();
// サーバー管理者は、多要素認証（SSOなら CMS のパスキー）を設定するまで、自分が所属するものだけが見え、作ることもできない
const mfaNeeded = computed(() => !!me.value?.isServerAdmin && (me.value.sso ? me.value.passkeyRequired : !me.value.mfaEnabled));
const canCreate = computed(() => createAllowed.value && !mfaNeeded.value);
const workspaces = computed(() => (selectable.value ? all.value?.filter((w) => w.organizationId === organization.value?.id) : all.value));
// 組織の管理者に見えるのは、自分にロールのあるワークスペースだけ。組織のすべてのワークスペースは、組織の設定にある
const emptyHelp = computed(() => {
  if (me.value?.isServerAdmin) return t("workspaces.emptyHelp");
  return t(canCreate.value ? "workspaces.emptyOrganizationAdmin" : "workspaces.emptyMember");
});

// 作った人のロールは付かない。サーバー管理者はそのまま開けるが、組織の管理者は、組織の設定で自分にロールを付けてから使う（INV-ORG-05）
const createOpen = ref(false);
const toast = useToast();
async function created(w: { id: string; name: string; organizationId: string }) {
  if (me.value?.isServerAdmin) return navigateTo(`/w/${w.id}`);
  toast.show(t("organization.workspaces.created", { name: w.name }));
  return navigateTo({ path: `/organizations/${w.organizationId}`, query: { tab: "workspaces" } });
}
</script>

<template>
  <div class="grid gap-6">
    <PageHeader :title="t('workspaces.title')">
      <template v-if="selectable || (canCreate && workspaces && workspaces.length > 0)" #actions>
        <OrganizationSelect v-if="selectable && organization" :organizations="organizations ?? []" :model-value="organization.id" @update:model-value="select" />
        <Button v-if="canCreate && workspaces && workspaces.length > 0" @click="createOpen = true"><Plus class="size-4" />{{ t("workspaces.new") }}</Button>
      </template>
    </PageHeader>
    <FormError :error="error ?? organizationsError" />
    <SsoRequiredNotice />
    <Alert v-if="mfaNeeded" data-testid="workspaces-mfa-needed">
      <AlertDescription>
        {{ t("workspaces.mfaNeeded") }}
        <NuxtLink to="/account/security" class="underline">{{ t("workspaces.mfaNeededLink") }}</NuxtLink>
      </AlertDescription>
    </Alert>
    <EmptyState v-if="workspaces && workspaces.length === 0 && !allClosed && !mfaNeeded" :title="t(selectable ? 'workspaces.emptyInOrganization' : 'workspaces.empty')" :description="emptyHelp">
      <div class="flex flex-wrap justify-center gap-2">
        <Button v-if="canCreate" @click="createOpen = true"><Plus class="size-4" />{{ t("workspaces.new") }}</Button>
        <Button v-if="canCreate && !me?.isServerAdmin" as-child variant="outline">
          <NuxtLink :to="`/organizations/${organization?.id}?tab=workspaces`">{{ t("organization.openWorkspaces") }}</NuxtLink>
        </Button>
      </div>
    </EmptyState>
    <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
      <Card v-for="w in workspaces ?? []" :key="w.id" class="relative h-full transition-colors hover:bg-muted/40" data-testid="workspace-card">
        <CardHeader class="flex flex-row items-start gap-3">
          <Kamon :id="w.id" :crest="w.crest" :size="40" />
          <div class="grid min-w-0 flex-1 gap-1">
            <CardTitle class="truncate text-base">
              <NuxtLink :to="`/w/${w.id}`" class="rounded-sm outline-none after:absolute after:inset-0 after:rounded-xl focus-visible:ring-2 focus-visible:ring-ring">{{ w.name }}</NuxtLink>
            </CardTitle>
            <CardDescription class="text-xs">
              {{ t("workspaces.templateLabel", { name: w.template }) }} ·
              {{ w.role ? t(`roles.${w.role}`) : t("roles.serverAdmin") }}
            </CardDescription>
            <span class="text-xs" :class="w.schemaState === 'ok' ? 'text-muted-foreground' : 'text-warning-text'">{{ t(`workspaces.schema.${w.schemaState}`) }}</span>
          </div>
          <div class="relative z-10 -mt-1 -mr-2">
            <WorkspaceActions :workspace="w" />
          </div>
        </CardHeader>
      </Card>
    </div>

    <!-- 組織を変えたら作り直す（前の組織のテンプレートの選択を残さない） -->
    <WorkspaceCreateDialog :key="organization?.id" v-model:open="createOpen" :organization="organization" :show-organization="selectable" @created="created" />
  </div>
</template>
