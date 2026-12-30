<script setup lang="ts">
// 組織の IdP の接続先の入力。初めてのときと、発行者かクライアントIDを変えるときは、秘密の値の入力が要る
// （別の IdP に古い秘密の値を送らないため。判断はサーバーが行う）。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { OrganizationOidc } from "~/utils/organization";

const props = defineProps<{ connection: OrganizationOidc["connection"]; busy: boolean; /** 秘密の値だけを変えられるか（SSO必須の間）。 */ locked?: boolean }>();
const emit = defineEmits<{
  /** `clientChanged` は、発行者かクライアントIDを変えるか（変えると、組織の入口のセッションとトークンが失効する）。 */
  save: [body: { issuer: string; clientId: string; clientSecret?: string }, clientChanged: boolean];
}>();
const { t } = useI18n();

const issuer = ref("");
const clientId = ref("");
const clientSecret = ref("");
// 保存できたら（更新の時刻が変わる）、保存された値に合わせ、秘密の値の入力を消す
watch(
  () => props.connection,
  (c) => {
    issuer.value = c?.issuer ?? "";
    clientId.value = c?.clientId ?? "";
    clientSecret.value = "";
  },
  { immediate: true },
);

/** サーバーが保存するときの形（前後の空白と、末尾の `/` を除く）。 */
const normalizedIssuer = computed(() => issuer.value.trim().replace(/\/+$/, ""));
const clientChanged = computed(() => normalizedIssuer.value !== (props.connection?.issuer ?? "") || clientId.value.trim() !== (props.connection?.clientId ?? ""));
const changed = computed(() => clientChanged.value || clientSecret.value !== "");

function submit() {
  emit("save", { issuer: normalizedIssuer.value, clientId: clientId.value.trim(), clientSecret: clientSecret.value || undefined }, clientChanged.value);
}
</script>

<template>
  <form class="grid gap-4" data-testid="organization-sso-form" @submit.prevent="submit">
    <div class="grid gap-2">
      <Label for="sso-issuer">{{ t("organization.sso.issuer") }}</Label>
      <Input id="sso-issuer" v-model="issuer" :readonly="locked" type="url" required maxlength="2048" autocomplete="off" placeholder="https://idp.example.com" class="max-w-xl" />
      <p class="text-xs text-muted-foreground">{{ t("organization.sso.issuerHelp") }}</p>
    </div>
    <div class="grid gap-2">
      <Label for="sso-client-id">{{ t("organization.sso.clientId") }}</Label>
      <Input id="sso-client-id" v-model="clientId" :readonly="locked" required maxlength="255" autocomplete="off" class="max-w-xl" />
    </div>
    <div class="grid gap-2">
      <Label for="sso-client-secret">{{ t("organization.sso.clientSecret") }}</Label>
      <Input id="sso-client-secret" v-model="clientSecret" type="password" :required="clientChanged" maxlength="1024" autocomplete="new-password" class="max-w-xl" />
      <p class="text-xs text-muted-foreground">
        {{ connection && !clientChanged ? t("organization.sso.clientSecretKeep") : connection ? t("organization.sso.clientSecretAgain") : t("organization.sso.clientSecretHelp") }}
      </p>
    </div>
    <Button type="submit" class="w-fit" :disabled="busy || !changed">{{ t("common.save") }}</Button>
  </form>
</template>
