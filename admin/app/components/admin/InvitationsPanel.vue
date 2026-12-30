<script setup lang="ts">
// 招待（Q104, Q121, Q193, Q194）。所属者を加えるのは、招待の承諾だけ。
// ワークスペースへの招待（ロールを選ぶ）と、組織への招待（所属だけ。ロールは付けない）で使う。
// SMTP を設定していればメールで送る。設定していなければ、リンクをこの画面で一度だけ表示する（その場合はサーバー管理者だけが招待できる）。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import SsoExemptionDays from "~/components/admin/SsoExemptionDays.vue";
import { type InvitationSummary, type Issued, ROLES, type Role } from "~/utils/admin";

/**
 * `basePath` は `/workspaces/{ws}` か `/organizations/{org}`。
 * `ssoExemption` があれば、承諾した人をSSO必須の例外にする招待を出せる（組織への招待だけ。値は期限の日数）。
 */
const props = defineProps<{ basePath: string; withRole?: boolean; ssoExemption?: { defaultDays: number; maxDays: number } }>();
const { t, locale } = useI18n();
const api = useApi();
const base = computed(() => `${props.basePath}/invitations`);
const { data: pending, error, refresh } = useAsyncData(`invitations:${props.basePath}`, () => api.get<InvitationSummary[]>(base.value));

const email = ref("");
const role = ref<Role>("author");
const exempt = ref(false);
const exemptDays = ref<number | null>(null);
const busy = ref(false);
const actionError = ref<unknown>(null);
const issued = ref<{ email: string; result: Issued } | null>(null);
async function invite() {
  busy.value = true;
  actionError.value = null;
  issued.value = null;
  try {
    const result = await api.post<Issued>(base.value, {
      email: email.value.trim(),
      role: props.withRole ? role.value : undefined,
      ssoExemptUntil: props.ssoExemption && exempt.value ? rfc3339InDays(exemptDays.value ?? props.ssoExemption.defaultDays) : undefined,
    });
    issued.value = { email: email.value.trim(), result };
    email.value = "";
    exempt.value = false;
    exemptDays.value = null;
    await refresh();
  } catch (e) {
    actionError.value = e;
  } finally {
    busy.value = false;
  }
}

const revoking = ref<InvitationSummary | null>(null);
const revokeError = ref<unknown>(null);
async function revoke() {
  if (!revoking.value) return;
  busy.value = true;
  revokeError.value = null;
  try {
    await api.del(`${base.value}/${revoking.value.id}`);
    revoking.value = null;
    await refresh();
  } catch (e) {
    revokeError.value = e;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-6 text-sm">
    <form class="grid gap-3 rounded-md border p-4 sm:items-end" :class="withRole ? 'sm:grid-cols-[1fr_auto_auto]' : 'sm:grid-cols-[1fr_auto]'" @submit.prevent="invite">
      <div class="grid gap-2">
        <Label for="invite-email">{{ t("auth.email") }}</Label>
        <Input id="invite-email" v-model="email" type="email" autocomplete="off" required />
      </div>
      <div v-if="withRole" class="grid gap-2">
        <Label for="invite-role">{{ t("members.role") }}</Label>
        <select id="invite-role" v-model="role" class="h-9 rounded-md border bg-background px-3">
          <option v-for="r in ROLES" :key="r" :value="r">{{ t(`roles.${r}`) }}</option>
        </select>
      </div>
      <Button type="submit" :disabled="busy || !email.trim()">{{ t("invitations.send") }}</Button>
      <div v-if="ssoExemption" class="grid gap-2 sm:col-span-full">
        <label class="flex items-center gap-2">
          <input v-model="exempt" type="checkbox" data-testid="invite-exempt" />
          {{ t("organization.ssoExemptions.invite") }}
        </label>
        <template v-if="exempt">
          <p class="text-xs text-muted-foreground">{{ t("organization.ssoExemptions.inviteHelp") }}</p>
          <SsoExemptionDays id="invite-exempt-days" v-model="exemptDays" :limits="ssoExemption" />
        </template>
      </div>
    </form>
    <FormError :error="error ?? actionError" />
    <template v-if="issued">
      <p v-if="issued.result.delivery === 'email'" class="rounded-md border p-3" role="status">{{ t("invitations.sent", { email: issued.email }) }}</p>
      <SecretOnce
        v-else-if="issued.result.inviteUrl"
        :value="issued.result.inviteUrl"
        :label="t('invitations.link', { email: issued.email })"
        @dismiss="issued = null"
      />
    </template>

    <section class="grid gap-2">
      <h2 class="font-medium">{{ t("invitations.pending") }}</h2>
      <p v-if="pending && pending.length === 0" class="text-muted-foreground">{{ t("invitations.none") }}</p>
      <ul class="grid gap-2">
        <li v-for="i in pending ?? []" :key="i.id" class="flex flex-wrap items-center gap-3 rounded-md border p-3">
          <span class="font-medium">{{ i.email }}</span>
          <span v-if="withRole">{{ t(`roles.${i.role}`) }}</span>
          <span class="text-muted-foreground">{{ t("invitations.expires", { at: formatDateTime(i.expiresAt, locale) }) }}</span>
          <span v-if="i.ssoExemptUntil" class="text-muted-foreground" data-testid="invitation-exempt">
            {{ t("organization.ssoExemptions.invited", { at: formatDateTime(i.ssoExemptUntil, locale) }) }}
          </span>
          <Button size="sm" variant="outline" class="ml-auto text-destructive hover:text-destructive" @click="revoking = i">{{ t("invitations.revoke") }}</Button>
        </li>
      </ul>
    </section>
    <ConfirmDialog
      :open="revoking !== null"
      :title="t('invitations.revokeTitle')"
      :description="t('invitations.revokeDescription', { email: revoking?.email ?? '' })"
      :confirm-label="t('invitations.revoke')"
      destructive
      :busy="busy"
      :error="revokeError"
      @update:open="(v) => !v && (revoking = null)"
      @confirm="revoke"
    />
  </div>
</template>
