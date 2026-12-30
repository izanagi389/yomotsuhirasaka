<script setup lang="ts">
// 組織の管理者の付与と取り上げ（サーバー管理者と、その組織の管理者）。管理者にできるのは、組織の所属者だけ。
// 最後の1人は外せない（サーバーが last_organization_admin を返す）。
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import SsoExemptionReview from "~/components/admin/SsoExemptionReview.vue";

const props = defineProps<{ organization: { id: string; name: string } }>();
const { t } = useI18n();
const api = useApi();
const { me } = useAuth();
const { confirm } = useConfirm();
const { data: members, error, refresh } = useOrganizationMembers(props.organization.id);
const admins = computed(() => (members.value ?? []).filter((m) => m.admin));
const candidates = computed(() => (members.value ?? []).filter((m) => !m.admin));

const chosen = ref("");
const busy = ref(false);
const actionError = ref<unknown>(null);

async function run(action: () => Promise<unknown>): Promise<boolean> {
  busy.value = true;
  actionError.value = null;
  try {
    await action();
    return true;
  } catch (e) {
    actionError.value = e;
    return false;
  } finally {
    busy.value = false;
  }
}

async function grant() {
  const user = candidates.value.find((m) => m.userId === chosen.value);
  if (!user) return;
  const ok = await confirm({
    title: t("organization.admins.grantTitle", { email: user.email }),
    description: t("organization.admins.grantDescription", { name: props.organization.name }),
    confirmLabel: t("organization.admins.grant"),
  });
  if (!ok) return;
  if (await run(() => api.put(`/organizations/${props.organization.id}/admins/${user.userId}`, {}))) {
    chosen.value = "";
    await refresh();
  }
}

// 外す人が決めたSSO必須の例外を見せ、一緒に取り消せるようにする（2026-12-29、持ち主の判断）
const { reviewed, chosen: exemptionsToRevoke, removed, canManage, review, removeAndRevoke } = useSsoExemptionReview(props.organization.id);
const removing = ref<{ userId: string; email: string } | null>(null);
const removeError = ref<unknown>(null);
const removingSelf = computed(() => removing.value?.userId === me.value?.id);

async function askRevoke(user: { userId: string; email: string }) {
  removeError.value = null;
  if (await run(() => review(user.userId))) removing.value = user;
}

async function revoke() {
  const user = removing.value;
  if (!user) return;
  const self = removingSelf.value;
  busy.value = true;
  removeError.value = null;
  try {
    await removeAndRevoke(() => api.del(`/organizations/${props.organization.id}/admins/${user.userId}`), self);
    removing.value = null;
    // 自分を外すと、この画面はもう開けない
    if (self && !me.value?.isServerAdmin) await navigateTo("/");
    else await refresh();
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
    <p class="text-muted-foreground">{{ t("organization.admins.help") }}</p>
    <FormError :error="error ?? actionError" />
    <ul class="grid gap-2">
      <li v-for="a in admins" :key="a.userId" class="flex flex-wrap items-center gap-2 rounded-md border p-3" data-testid="organization-admin">
        <span class="font-medium">{{ a.email }}</span>
        <span v-if="a.displayName" class="text-muted-foreground">{{ a.displayName }}</span>
        <Button size="sm" variant="outline" class="ml-auto" :disabled="busy || admins.length === 1" @click="askRevoke(a)">{{ t("organization.admins.revoke") }}</Button>
      </li>
    </ul>
    <p v-if="admins.length === 1" class="text-xs text-muted-foreground">{{ t("errors.last_organization_admin") }}</p>
    <form class="grid gap-3 rounded-md border p-4 sm:grid-cols-[1fr_auto] sm:items-end" @submit.prevent="grant">
      <div class="grid gap-2">
        <Label for="organization-admin">{{ t("organization.admins.choose") }}</Label>
        <select id="organization-admin" v-model="chosen" class="h-9 rounded-md border bg-background px-3" :disabled="candidates.length === 0">
          <option value="" disabled>{{ t(candidates.length === 0 ? "organization.admins.noCandidates" : "organization.admins.choosePlaceholder") }}</option>
          <option v-for="m in candidates" :key="m.userId" :value="m.userId">{{ m.email }}</option>
        </select>
      </div>
      <Button type="submit" :disabled="busy || !chosen">{{ t("organization.admins.grant") }}</Button>
    </form>
    <ConfirmDialog
      :open="removing !== null"
      :title="t('organization.admins.revokeTitle', { email: removing?.email ?? '' })"
      :description="t(removingSelf ? 'organization.admins.revokeSelfDescription' : 'organization.admins.revokeDescription')"
      :confirm-label="t('organization.admins.revoke')"
      destructive
      :busy="busy"
      :error="removeError"
      @update:open="(v) => !v && !busy && (removing = null)"
      @confirm="revoke"
    >
      <SsoExemptionReview v-model="exemptionsToRevoke" :exemptions="reviewed" :can-manage="canManage" :removed="removed" />
    </ConfirmDialog>
  </div>
</template>
