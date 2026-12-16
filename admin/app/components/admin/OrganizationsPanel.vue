<script setup lang="ts">
// サーバーの管理: 組織の一覧と作成（サーバー管理者だけ。INV-ORG-02）。名前や上限の変更と削除は、組織の設定の「基本と上限」で行う。
// 作った組織には、まだ誰も所属していない。組織の設定から招待し、承諾した人を組織の管理者にする。
import { Plus } from "@lucide/vue";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { MAX_ORGANIZATION_NAME_CHARS, ORGANIZATION_SLUG_PATTERN, type OrganizationInfo, organizationError } from "~/utils/organization";

const { t, locale } = useI18n();
const api = useApi();
const toast = useToast();
// 多要素認証を設定していないと一覧を取れない。ここではその理由をそのまま見せる（useManagedOrganizations は空にする）
const { data: organizations, error } = useAsyncData("server:organizations", () => api.get<OrganizationInfo[]>("/organizations"));

const creating = ref(false);
const name = ref("");
const slug = ref("");
const busy = ref(false);
const createError = ref<unknown>(null);
watch(creating, (open) => {
  if (!open) return;
  name.value = "";
  slug.value = "";
  createError.value = null;
});
async function create() {
  busy.value = true;
  createError.value = null;
  try {
    const created = await api.post<OrganizationInfo>("/organizations", { name: name.value.trim(), slug: slug.value });
    creating.value = false;
    toast.show(t("organization.list.created", { name: created.name }));
    await navigateTo({ path: `/organizations/${created.id}`, query: { tab: "invitations" } });
  } catch (e) {
    createError.value = organizationError(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-4" data-testid="server-organizations">
    <div class="flex flex-wrap items-start justify-between gap-3">
      <p class="max-w-2xl text-muted-foreground">{{ t("organization.list.help") }}</p>
      <Button @click="creating = true"><Plus class="size-4" />{{ t("organization.list.new") }}</Button>
    </div>
    <FormError :error="error" />
    <div v-if="organizations" class="relative overflow-x-auto rounded-lg border bg-card">
      <table class="w-full min-w-[560px]">
        <thead class="bg-muted/50 text-left text-xs text-muted-foreground">
          <tr>
            <th class="px-4 py-2.5 font-medium">{{ t("organization.server.name") }}</th>
            <th class="px-3 py-2.5 font-medium">{{ t("organization.server.slug") }}</th>
            <th class="px-3 py-2.5 font-medium">{{ t("workspaces.title") }}</th>
            <th class="px-3 py-2.5 font-medium">{{ t("organization.workspaces.createdAt") }}</th>
            <th class="px-3 py-2.5"><span class="sr-only">{{ t("workspaces.actionsColumn") }}</span></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="o in organizations" :key="o.id" class="border-t" data-testid="organization-row">
            <td class="px-4 py-2.5 font-medium">
              {{ o.name }}
              <Badge v-if="o.isDefault" variant="secondary" class="ml-1">{{ t("organization.list.default") }}</Badge>
            </td>
            <td class="px-3 py-2.5 text-muted-foreground">{{ o.slug }}</td>
            <td class="px-3 py-2.5 tabular-nums">
              {{ o.caps.workspaces === null ? o.workspaceCount : t("organization.list.workspacesOf", { n: o.workspaceCount, cap: o.caps.workspaces }) }}
            </td>
            <td class="px-3 py-2.5 text-muted-foreground">{{ formatDateTime(o.createdAt, locale) }}</td>
            <td class="px-3 py-1.5 text-right">
              <Button as-child size="sm" variant="outline">
                <NuxtLink :to="`/organizations/${o.id}`" :aria-label="t('organization.list.openOf', { name: o.name })">{{ t("organization.list.open") }}</NuxtLink>
              </Button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <Dialog v-model:open="creating">
      <DialogContent>
        <form class="grid gap-4" @submit.prevent="create">
          <DialogHeader>
            <DialogTitle>{{ t("organization.list.new") }}</DialogTitle>
            <DialogDescription>{{ t("organization.list.newHelp") }}</DialogDescription>
          </DialogHeader>
          <div class="grid gap-2">
            <Label for="new-organization-name">{{ t("organization.server.name") }}</Label>
            <Input id="new-organization-name" v-model="name" required :maxlength="MAX_ORGANIZATION_NAME_CHARS" autocomplete="off" />
          </div>
          <div class="grid gap-2">
            <Label for="new-organization-slug">{{ t("organization.server.slug") }}</Label>
            <Input id="new-organization-slug" v-model="slug" required :pattern="ORGANIZATION_SLUG_PATTERN" :title="t('organization.server.slugHelp')" autocomplete="off" placeholder="example-inc" />
            <p class="text-xs text-muted-foreground">{{ t("organization.server.slugHelp") }}</p>
          </div>
          <FormError :error="createError" />
          <DialogFooter>
            <Button type="button" variant="outline" @click="creating = false">{{ t("common.cancel") }}</Button>
            <Button type="submit" :disabled="busy || !name.trim() || !slug">{{ t("entries.create") }}</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </div>
</template>
