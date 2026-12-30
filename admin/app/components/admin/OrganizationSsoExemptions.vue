<script setup lang="ts">
// SSO必須の例外の一覧と、指定・期限の変更・取り消し（13-security.md「SSO必須」、INV-ORG-16）。
// 必須にする前にも指定できる（外部の人を締め出さないため）。自分自身は指定できない。
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import SsoExemptionDays from "~/components/admin/SsoExemptionDays.vue";
import type { SsoExemption } from "~/utils/organization";

/** `connected` は、組織の接続先があるか。なければ、残っている例外があるときだけ出す。 */
const props = defineProps<{ organization: { id: string; name: string }; connected: boolean }>();
const { t, locale } = useI18n();
const { me } = useAuth();
const { data, error, refresh, canManage, set, revoke } = useSsoExemptions(props.organization.id);
const { data: members, error: membersError } = useOrganizationMembers(props.organization.id);
const exemptions = computed(() => data.value?.exemptions ?? []);
const candidates = computed(() => {
  const exempt = new Set(exemptions.value.map((e) => e.userId));
  return (members.value ?? []).filter((m) => m.userId !== me.value?.id && !exempt.has(m.userId));
});

/** 決めた人の表示。所属者でなければ、アドレスを出さない（サーバー管理者のことがある。サーバーもIDだけを返す）。 */
function designator(e: SsoExemption): string {
  if (!e.designatedBy) return t("organization.ssoExemptions.byUnknown");
  // 所属者の一覧を読めないときは、所属者ではない人と取り違えないよう、わからないことにする
  if (!members.value) return t("organization.ssoExemptions.byUnavailable");
  const member = members.value.find((m) => m.userId === e.designatedBy);
  return member ? t("organization.ssoExemptions.by", { email: member.email }) : t("organization.ssoExemptions.byOutsider");
}

const chosen = ref("");
const days = ref<number | null>(null);
const busy = ref(false);
const actionError = ref<unknown>(null);
const dialogError = ref<unknown>(null);

/** 成功したら一覧を読み直して true。 */
async function run(action: () => Promise<unknown>, failure: Ref<unknown>): Promise<boolean> {
  busy.value = true;
  failure.value = null;
  try {
    await action();
    await refresh();
    return true;
  } catch (e) {
    failure.value = e;
    return false;
  } finally {
    busy.value = false;
  }
}

async function designate() {
  const limits = data.value;
  if (!limits || !chosen.value) return;
  if (await run(() => set(chosen.value, days.value ?? limits.defaultDays), actionError)) {
    chosen.value = "";
    days.value = null;
  }
}

/** 開いているダイアログ（期限の変更か、取り消し）。 */
const dialog = ref<{ kind: "extend" | "revoke"; target: SsoExemption } | null>(null);
const newDays = ref<number | null>(null);
function ask(kind: "extend" | "revoke", target: SsoExemption) {
  dialogError.value = null;
  newDays.value = null;
  dialog.value = { kind, target };
}
const validDays = (value: number | null) => value === null || (Number.isInteger(value) && value >= 1 && value <= (data.value?.maxDays ?? 0));

async function confirmDialog() {
  const current = dialog.value;
  const limits = data.value;
  if (!current || !limits) return;
  const { userId } = current.target;
  const action = current.kind === "revoke" ? () => revoke(userId) : () => set(userId, newDays.value ?? limits.defaultDays);
  if (await run(action, dialogError)) dialog.value = null;
}
</script>

<template>
  <section v-if="connected || error || exemptions.length > 0" class="grid gap-3" data-testid="sso-exemptions">
    <div class="grid gap-1">
      <h2 class="text-base font-semibold">{{ t("organization.ssoExemptions.title") }}</h2>
      <p class="text-muted-foreground">{{ t("organization.ssoExemptions.help") }}</p>
    </div>
    <FormError :error="error ?? membersError ?? actionError" />
    <template v-if="data">
      <p v-if="exemptions.length === 0" class="text-muted-foreground">{{ t("organization.ssoExemptions.none") }}</p>
      <ul v-else class="grid gap-2">
        <li v-for="e in exemptions" :key="e.userId" class="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-md border p-3" data-testid="sso-exemption">
          <div class="grid gap-1">
            <span class="font-medium break-all">
              {{ e.email }}
              <Badge v-if="!e.hasPasskey" variant="outline" class="ml-1">{{ t("organization.ssoExemptions.noPasskey") }}</Badge>
            </span>
            <span class="text-xs text-muted-foreground">
              {{ t("organization.ssoExemptions.until", { at: formatDateTime(e.expiresAt, locale) }) }} ・ {{ designator(e) }}
            </span>
          </div>
          <div v-if="canManage" class="ml-auto flex gap-2">
            <Button v-if="e.userId !== me?.id" size="sm" variant="outline" :disabled="busy" @click="ask('extend', e)">{{ t("organization.ssoExemptions.extend") }}</Button>
            <Button size="sm" variant="outline" class="text-destructive hover:text-destructive" :disabled="busy" @click="ask('revoke', e)">
              {{ t("organization.ssoExemptions.revoke") }}
            </Button>
          </div>
        </li>
      </ul>
      <form v-if="canManage" class="flex flex-wrap items-end gap-3 rounded-md border p-4" @submit.prevent="designate">
        <div class="grid min-w-56 flex-1 gap-2">
          <Label for="sso-exempt-member">{{ t("organization.ssoExemptions.choose") }}</Label>
          <select id="sso-exempt-member" v-model="chosen" class="h-9 rounded-md border bg-background px-3" :disabled="candidates.length === 0">
            <option value="" disabled>{{ t(candidates.length === 0 ? "organization.ssoExemptions.noCandidates" : "organization.admins.choosePlaceholder") }}</option>
            <option v-for="m in candidates" :key="m.userId" :value="m.userId">{{ m.email }}</option>
          </select>
        </div>
        <SsoExemptionDays id="sso-exempt-days" v-model="days" :limits="data" />
        <Button type="submit" :disabled="busy || !chosen || !validDays(days)">{{ t("organization.ssoExemptions.designate") }}</Button>
      </form>
      <p v-else class="text-muted-foreground">{{ t("organization.ssoExemptions.signInToManage") }}</p>
    </template>
    <ConfirmDialog
      :open="dialog !== null"
      :title="t(dialog?.kind === 'extend' ? 'organization.ssoExemptions.extendTitle' : 'organization.ssoExemptions.revokeTitle')"
      :description="
        t(dialog?.kind === 'extend' ? 'organization.ssoExemptions.extendDescription' : 'organization.ssoExemptions.revokeDescription', {
          email: dialog?.target.email ?? '',
        })
      "
      :confirm-label="t(dialog?.kind === 'extend' ? 'organization.ssoExemptions.extend' : 'organization.ssoExemptions.revoke')"
      :destructive="dialog?.kind === 'revoke'"
      :busy="busy || !validDays(newDays)"
      :error="dialogError"
      @update:open="(v) => !v && !busy && (dialog = null)"
      @confirm="confirmDialog"
    >
      <SsoExemptionDays v-if="dialog?.kind === 'extend' && data" id="sso-extend-days" v-model="newDays" :limits="data" />
    </ConfirmDialog>
  </section>
</template>
