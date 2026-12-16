<script setup lang="ts">
// 組織のすべてのワークスペース（自分のロールのないものも出す）。作成・設定・削除と、自分へのロールの付与。
// 組織の管理者は、自分にロールを付けない限り記事を読み書きできない。付けたことは監査ログに残り、
// ワークスペースの管理者に知らせる（INV-ORG-05、Q8）。サーバー管理者は、組織の管理者でなければ自分にロールを付けられない。
import { Plus } from "@lucide/vue";

import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Label } from "@/components/ui/label";
import { ROLES, type Role } from "~/utils/admin";
import type { OrganizationInfo, OrganizationWorkspace } from "~/utils/organization";

const props = defineProps<{ organization: OrganizationInfo }>();
const emit = defineEmits<{
  /** ワークスペースを作ったか消した（組織のワークスペースの数が変わった）。 */
  changed: [];
}>();
const { t, te, locale } = useI18n();
const api = useApi();
const toast = useToast();
const { me } = useAuth();
const { data: workspaces, error, refresh } = useFreshAsyncData(`organization-workspaces:${props.organization.id}`, () =>
  api.get<OrganizationWorkspace[]>(`/organizations/${props.organization.id}/workspaces`),
);
// 自分のロールは、自分が使えるワークスペースの一覧から引く
const { data: usable, error: usableError, refresh: refreshUsable } = useWorkspaces();
const { data: own } = useOwnOrganizations();
const canAssignRole = computed(() => !!own.value?.some((o) => o.id === props.organization.id && o.isAdmin));
const roleOf = (id: string) => usable.value?.find((w) => w.id === id)?.role ?? null;
const roleLabel = (role: string | null) => (role && te(`roles.${role}`) ? t(`roles.${role}`) : t("organization.workspaces.noRole"));
/** 記事の画面を開けるか（ロールのある人とサーバー管理者）。 */
const canOpen = (id: string) => !!me.value?.isServerAdmin || roleOf(id) !== null;

const creating = ref(false);
async function reload() {
  emit("changed");
  await Promise.all([refresh(), refreshUsable()]);
}
async function created(w: { name: string }) {
  toast.show(t("organization.workspaces.created", { name: w.name }));
  await reload();
}

// 削除の後の知らせ（deleted）を受け取れるよう、閉じた後もダイアログの部品は残す
const deleteTarget = ref<OrganizationWorkspace | null>(null);
const deleteOpen = ref(false);
function askDelete(w: OrganizationWorkspace) {
  deleteTarget.value = w;
  deleteOpen.value = true;
}

const assigning = ref<OrganizationWorkspace | null>(null);
const role = ref<Role>("admin");
const busy = ref(false);
const assignError = ref<unknown>(null);
function askAssign(w: OrganizationWorkspace) {
  assignError.value = null;
  role.value = ROLES.find((r) => r === roleOf(w.id)) ?? "admin";
  assigning.value = w;
}
async function assign() {
  const target = assigning.value;
  if (!target) return;
  busy.value = true;
  assignError.value = null;
  try {
    await api.put(`/organizations/${props.organization.id}/workspaces/${target.id}/members/me`, { role: role.value });
    assigning.value = null;
    toast.show(t("organization.workspaces.roleAssigned", { name: target.name, role: t(`roles.${role.value}`) }));
    await refreshUsable();
  } catch (e) {
    assignError.value = e;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-4">
    <div class="flex flex-wrap items-start justify-between gap-3">
      <p class="max-w-2xl text-muted-foreground">{{ t("organization.workspaces.help") }}</p>
      <Button @click="creating = true"><Plus class="size-4" />{{ t("workspaces.new") }}</Button>
    </div>
    <FormError :error="error ?? usableError" />
    <EmptyState v-if="workspaces && workspaces.length === 0" :title="t('workspaces.emptyInOrganization')" />
    <div v-else class="relative overflow-x-auto rounded-lg border bg-card">
      <table class="w-full min-w-[560px]">
        <thead class="bg-muted/50 text-left text-xs text-muted-foreground">
          <tr>
            <th class="px-4 py-2.5 font-medium">{{ t("workspaces.name") }}</th>
            <th class="px-3 py-2.5 font-medium">{{ t("workspaces.template") }}</th>
            <th class="px-3 py-2.5 font-medium">{{ t("organization.workspaces.createdAt") }}</th>
            <th class="px-3 py-2.5 font-medium">{{ t("workspaces.yourRole") }}</th>
            <th class="w-12 px-3 py-2.5"><span class="sr-only">{{ t("workspaces.actionsColumn") }}</span></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="w in workspaces ?? []" :key="w.id" class="border-t" data-testid="organization-workspace">
            <td class="px-4 py-2.5 font-medium">
              <NuxtLink :to="canOpen(w.id) ? `/w/${w.id}` : `/w/${w.id}/admin/settings`" class="hover:underline">{{ w.name }}</NuxtLink>
            </td>
            <td class="px-3 py-2.5">{{ w.template }}</td>
            <td class="px-3 py-2.5 text-muted-foreground">{{ formatDateTime(w.createdAt, locale) }}</td>
            <td class="px-3 py-2.5 text-muted-foreground">{{ roleLabel(roleOf(w.id)) }}</td>
            <td class="px-3 py-1.5 text-right">
              <DropdownMenu>
                <DropdownMenuTrigger as-child>
                  <Button size="sm" variant="ghost" :aria-label="t('workspaces.actions', { name: w.name })">…</Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem v-if="canOpen(w.id)" @select="navigateTo(`/w/${w.id}`)">{{ t("workspaces.open") }}</DropdownMenuItem>
                  <DropdownMenuItem @select="navigateTo(`/w/${w.id}/admin/settings`)">{{ t("organization.workspaces.openSettings") }}</DropdownMenuItem>
                  <DropdownMenuItem v-if="canAssignRole" data-testid="assign-own-role" @select="askAssign(w)">
                    {{ t(roleOf(w.id) ? "organization.workspaces.changeRole" : "organization.workspaces.assignRole") }}
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem variant="destructive" @select="askDelete(w)">{{ t("workspaceDelete.openDialog") }}</DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <WorkspaceCreateDialog v-model:open="creating" :organization="organization" @created="created" />
    <WorkspaceDeleteDialog
      v-if="deleteTarget"
      :key="deleteTarget.id"
      v-model:open="deleteOpen"
      :workspace-id="deleteTarget.id"
      :name="deleteTarget.name"
      @deleted="reload"
    />
    <Dialog :open="assigning !== null" @update:open="(v) => !v && (assigning = null)">
      <DialogContent>
        <form class="grid gap-4" @submit.prevent="assign">
          <DialogHeader>
            <DialogTitle>{{ t("organization.workspaces.assignTitle", { name: assigning?.name ?? "" }) }}</DialogTitle>
            <DialogDescription>{{ t("organization.workspaces.assignDescription") }}</DialogDescription>
          </DialogHeader>
          <div class="grid gap-2">
            <Label for="own-role">{{ t("members.role") }}</Label>
            <select id="own-role" v-model="role" class="h-9 rounded-md border bg-background px-3">
              <option v-for="r in ROLES" :key="r" :value="r">{{ t(`roles.${r}`) }}</option>
            </select>
          </div>
          <FormError :error="assignError" />
          <DialogFooter>
            <Button type="button" variant="outline" @click="assigning = null">{{ t("common.cancel") }}</Button>
            <Button type="submit" :disabled="busy">{{ t("organization.workspaces.assign") }}</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </div>
</template>
