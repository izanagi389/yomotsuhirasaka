<script setup lang="ts">
// 組織のSSO必須の切り替え（13-security.md「SSO必須」、INV-ORG-15）。
// 有効にできるのは、その組織の入口でログインした管理者だけ。無効には、サーバー管理者もできる。どちらもパスキーでの確認が要る。
// 有効にする前に、使えなくなるものの数を読み直して見せる。
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import type { SsoRequirement } from "~/utils/organization";

const props = defineProps<{ organization: { id: string; name: string } }>();
const emit = defineEmits<{ loaded: [required: boolean] }>();
const { t, locale } = useI18n();
const api = useApi();
const toast = useToast();
const { viaEntrance, canManage } = useSsoManager();
const path = `/organizations/${props.organization.id}/sso-required`;
const { data, error } = useFreshAsyncData(`sso-required:${props.organization.id}`, () => api.get<SsoRequirement>(path));
watch(data, (d) => d && emit("loaded", d.required), { immediate: true });

const open = ref(false);
/** ダイアログで切り替えた後の値（閉じるまで変えない）。 */
const turningOn = ref(false);
const busy = ref(false);
const actionError = ref<unknown>(null);
const impact = computed(() => {
  const i = data.value?.impact;
  return i ? (["sessions", "personalTokens", "unlinkedMembers", "apiKeys"] as const).map((key) => ({ key, count: i[key] })) : [];
});

async function ask() {
  busy.value = true;
  actionError.value = null;
  try {
    const latest = await api.get<SsoRequirement>(path);
    data.value = latest;
    turningOn.value = !latest.required;
    open.value = true;
  } catch (e) {
    actionError.value = e;
  } finally {
    busy.value = false;
  }
}

async function change() {
  busy.value = true;
  actionError.value = null;
  try {
    data.value = await api.put<SsoRequirement>(path, { required: turningOn.value });
    open.value = false;
    toast.show(t(turningOn.value ? "organization.ssoRequired.enabled" : "organization.ssoRequired.disabled"));
  } catch (e) {
    actionError.value = e;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <section class="grid gap-3" data-testid="sso-required">
    <div class="grid gap-1">
      <h2 class="flex items-center gap-2 text-base font-semibold">
        {{ t("organization.ssoRequired.title") }}
        <Badge v-if="data" :variant="data.required ? 'default' : 'outline'" data-testid="sso-required-state">
          {{ t(data.required ? "organization.ssoRequired.on" : "organization.ssoRequired.off") }}
        </Badge>
      </h2>
      <p class="text-muted-foreground">{{ t("organization.ssoRequired.help") }}</p>
    </div>
    <FormError :error="error ?? (open ? null : actionError)" />
    <template v-if="data">
      <p v-if="data.since">{{ t("organization.ssoRequired.since", { at: formatDateTime(data.since, locale) }) }}</p>
      <template v-if="data.required">
        <Button v-if="canManage" type="button" variant="outline" class="w-fit text-destructive hover:text-destructive" :disabled="busy" @click="ask">
          {{ t("organization.ssoRequired.disable") }}
        </Button>
        <p v-else class="text-muted-foreground">{{ t("organization.ssoRequired.signInToDisable") }}</p>
      </template>
      <Button v-else-if="viaEntrance" type="button" class="w-fit" :disabled="busy" @click="ask">{{ t("organization.ssoRequired.enable") }}</Button>
      <p v-else class="text-muted-foreground" data-testid="sso-required-sign-in">{{ t("organization.ssoRequired.signInToEnable") }}</p>
    </template>
    <ConfirmDialog
      :open="open"
      :title="t(turningOn ? 'organization.ssoRequired.enableTitle' : 'organization.ssoRequired.disableTitle')"
      :description="t(turningOn ? 'organization.ssoRequired.enableDescription' : 'organization.ssoRequired.disableDescription')"
      :confirm-label="t(turningOn ? 'organization.ssoRequired.enable' : 'organization.ssoRequired.disable')"
      destructive
      :busy="busy"
      :error="actionError"
      @update:open="(v) => !v && !busy && (open = false)"
      @confirm="change"
    >
      <div v-if="turningOn" class="grid gap-3 text-sm">
        <dl class="grid gap-1 rounded-md border p-3" data-testid="sso-required-impact">
          <div v-for="i in impact" :key="i.key" class="flex justify-between gap-4">
            <dt>{{ t(`organization.ssoRequired.impact.${i.key}`) }}</dt>
            <dd class="font-medium tabular-nums">{{ i.count }}</dd>
          </div>
        </dl>
        <p v-if="data && data.impact.apiKeys > 0">{{ t("organization.ssoRequired.rotateKeys") }}</p>
      </div>
    </ConfirmDialog>
  </section>
</template>
