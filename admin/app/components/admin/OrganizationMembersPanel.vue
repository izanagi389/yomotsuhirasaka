<script setup lang="ts">
// 組織の所属者（Q16）。リセットの発行と、組織から外す操作。加えるのは招待の承諾だけ（「招待」のタブ）。
// 外すと、組織のワークスペースの所属もすべて外れる。アカウントと、書いた記事は残る。
// リセットが本人に届くのは、この組織にだけ所属する人（INV-ORG-06）。届かない人でも、画面の応答は同じになる。
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import IssuedReset from "~/components/admin/IssuedReset.vue";
import SsoExemptionReview from "~/components/admin/SsoExemptionReview.vue";
import type { OrganizationMember } from "~/utils/organization";

const props = defineProps<{ organization: { id: string; name: string } }>();
const { t, locale } = useI18n();
const api = useApi();
const { me } = useAuth();
const base = `/organizations/${props.organization.id}/members`;
const { data: members, error, refresh } = useOrganizationMembers(props.organization.id);
const { issued, issueError, issueReset } = useIssuedReset(() => base);

const removing = ref<OrganizationMember | null>(null);
const removeError = ref<unknown>(null);
const busy = ref(false);
// 外す人が決めたSSO必須の例外を見せ、一緒に取り消せるようにする（管理者から外すときと同じ）
const { reviewed, chosen: exemptionsToRevoke, removed, canManage, review, removeAndRevoke } = useSsoExemptionReview(props.organization.id);
const reviewError = ref<unknown>(null);
async function askRemove(m: OrganizationMember) {
  removeError.value = null;
  reviewError.value = null;
  try {
    await review(m.userId);
    removing.value = m;
  } catch (e) {
    reviewError.value = e;
  }
}
async function remove() {
  const target = removing.value;
  if (!target) return;
  busy.value = true;
  removeError.value = null;
  try {
    // 自分はこの画面では外せないので、いつも先に外す
    await removeAndRevoke(() => api.del(`${base}/${target.userId}`), false);
    removing.value = null;
    await refresh();
  } catch (e) {
    removeError.value = e;
    if (removed.value) await refresh();
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-4">
    <p class="text-muted-foreground">{{ t("organization.members.help") }}</p>
    <FormError :error="error ?? issueError ?? reviewError" />
    <IssuedReset v-model="issued" />
    <div class="relative overflow-x-auto rounded-md border">
      <table class="w-full min-w-[480px]">
        <thead class="bg-muted/50 text-left">
          <tr>
            <th class="px-3 py-2 font-medium">{{ t("auth.email") }}</th>
            <th class="px-3 py-2 font-medium">{{ t("organization.members.name") }}</th>
            <th class="px-3 py-2 font-medium">{{ t("members.joinedAt") }}</th>
            <th class="w-12 px-3 py-2"><span class="sr-only">{{ t("workspaces.actionsColumn") }}</span></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="m in members ?? []" :key="m.userId" class="border-t" data-testid="organization-member">
            <td class="px-3 py-2">
              {{ m.email }}
              <Badge v-if="m.admin" variant="secondary" class="ml-1">{{ t("organization.admins.badge") }}</Badge>
            </td>
            <td class="px-3 py-2">{{ m.displayName }}</td>
            <td class="px-3 py-2 text-muted-foreground">{{ formatDateTime(m.joinedAt, locale) }}</td>
            <td class="px-3 py-2 text-right">
              <DropdownMenu v-if="m.userId !== me?.id">
                <DropdownMenuTrigger as-child>
                  <Button size="sm" variant="ghost" :aria-label="t('members.actionsFor', { email: m.email })">…</Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem @select="issueReset({ id: m.userId, email: m.email }, 'password')">{{ t("members.issuePasswordReset") }}</DropdownMenuItem>
                  <DropdownMenuItem @select="issueReset({ id: m.userId, email: m.email }, 'mfa')">{{ t("members.issueMfaReset") }}</DropdownMenuItem>
                  <DropdownMenuItem variant="destructive" @select="askRemove(m)">{{ t("organization.members.remove") }}</DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <p class="text-xs text-muted-foreground">{{ t("organization.members.resetHelp") }}</p>
    <ConfirmDialog
      :open="removing !== null"
      :title="t('organization.members.removeTitle')"
      :description="t('organization.members.removeDescription', { email: removing?.email ?? '', name: organization.name })"
      :confirm-label="t('organization.members.remove')"
      destructive
      :busy="busy"
      :error="removeError"
      @update:open="(v) => !v && !busy && (removing = null)"
      @confirm="remove"
    >
      <SsoExemptionReview v-model="exemptionsToRevoke" :exemptions="reviewed" :can-manage="canManage" :removed="removed" />
    </ConfirmDialog>
  </div>
</template>
