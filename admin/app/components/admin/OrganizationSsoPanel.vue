<script setup lang="ts">
// 組織のシングルサインオン（13-security.md「OIDC/SSO」の「組織の入口」、INV-ORG-08・12・13）。組織の管理者とサーバー管理者が使う。
// SSO必須の間は、秘密の値の入れ替えだけができる（INV-ORG-17）。
// 秘密の値は保存した後に読み出せないので、画面にも出さない。ドメインの割り当てはサーバー管理者だけ（「基本と上限」のタブ）。
import OrganizationSsoExemptions from "~/components/admin/OrganizationSsoExemptions.vue";
import OrganizationSsoForm from "~/components/admin/OrganizationSsoForm.vue";
import OrganizationSsoRequired from "~/components/admin/OrganizationSsoRequired.vue";
import { Button } from "@/components/ui/button";
import type { OrganizationInfo, OrganizationOidc } from "~/utils/organization";

const props = defineProps<{ organization: OrganizationInfo }>();
const { t, locale } = useI18n();
const api = useApi();
const toast = useToast();
const router = useRouter();
const { confirm } = useConfirm();
const { me, refresh: refreshMe } = useAuth();
const path = `/organizations/${props.organization.id}/oidc`;
const { data, error } = useAsyncData(`organization-oidc:${props.organization.id}`, () => api.get<OrganizationOidc>(path));

/** SSO必須か（読めるまでは null。接続先を変える操作は、必須でないとわかるまで出さない）。 */
const required = ref<boolean | null>(null);

const loginUrl = computed(() => new URL(router.resolve({ path: "/login", query: { org: props.organization.slug } }).href, window.location.origin).href);

const busy = ref(false);
const actionError = ref<unknown>(null);
async function run(done: string, action: () => Promise<OrganizationOidc>) {
  busy.value = true;
  actionError.value = null;
  try {
    data.value = await action();
    toast.show(done);
    // この組織の入口でログインしていると、接続先を変えたときに自分のセッションも終わる
    if (me.value?.sso && !(await refreshMe())) await navigateTo(loginLocation());
  } catch (e) {
    actionError.value = identityProviderError(e);
  } finally {
    busy.value = false;
  }
}

/**
 * 画面を開いた後に、ほかの管理者が接続先を変えていないか。変えていれば、今の値を出して止める
 * （古い発行者のまま保存すると、確認なしに接続先が戻り、全員がログアウトする）。
 */
async function unchanged(): Promise<boolean> {
  busy.value = true;
  actionError.value = null;
  try {
    const latest = await api.get<OrganizationOidc>(path);
    if (latest.connection?.updatedAt === data.value?.connection?.updatedAt) return true;
    data.value = latest;
    actionError.value = new Error("identity_provider_changed");
  } catch (e) {
    actionError.value = e;
  } finally {
    busy.value = false;
  }
  return false;
}

async function save(body: { issuer: string; clientId: string; clientSecret?: string }, clientChanged: boolean) {
  if (!(await unchanged())) return;
  if (data.value?.connection && clientChanged) {
    const ok = await confirm({
      title: t("organization.sso.changeTitle"),
      description: t("organization.sso.changeDescription"),
      confirmLabel: t("organization.sso.change"),
      destructive: true,
    });
    if (!ok) return;
  }
  await run(t("organization.sso.saved"), () => api.put<OrganizationOidc>(path, body));
}

async function remove() {
  const current = data.value;
  if (!current) return;
  const ok = await confirm({
    title: t("organization.sso.removeTitle"),
    description: t("organization.sso.removeDescription"),
    confirmLabel: t("organization.sso.remove"),
    destructive: true,
  });
  if (ok) await run(t("organization.sso.removed"), () => api.del(path).then(() => ({ ...current, connection: null })));
}
</script>

<template>
  <div class="grid max-w-3xl gap-8" data-testid="organization-sso">
    <FormError :error="error ?? actionError" />
    <template v-if="data">
      <section class="grid gap-4">
        <div class="grid gap-1">
          <h2 class="text-base font-semibold">{{ t("organization.sso.title") }}</h2>
          <p class="text-muted-foreground">{{ t("organization.sso.help") }}</p>
        </div>
        <div class="grid gap-2">
          <h3 class="font-medium">{{ t("organization.sso.redirectUri") }}</h3>
          <p class="text-muted-foreground">{{ t("organization.sso.redirectUriHelp") }}</p>
          <CopyValue :value="data.redirectUri" data-testid="sso-redirect-uri" />
        </div>
        <p class="text-muted-foreground" data-testid="sso-status">
          {{ data.connection ? t("organization.sso.configured", { at: formatDateTime(data.connection.updatedAt, locale) }) : t("organization.sso.notConfigured") }}
        </p>
        <OrganizationSsoForm :connection="data.connection" :busy="busy" :locked="!!data.connection && required !== false" @save="save" />
        <p v-if="data.connection && required" class="text-muted-foreground" data-testid="sso-locked">{{ t("organization.ssoRequired.locked") }}</p>
        <Button v-if="data.connection && required === false" type="button" variant="outline" class="w-fit text-destructive hover:text-destructive" :disabled="busy" @click="remove">
          {{ t("organization.sso.remove") }}
        </Button>
      </section>

      <section v-if="data.connection" class="grid gap-2">
        <h2 class="text-base font-semibold">{{ t("organization.sso.loginUrl") }}</h2>
        <p class="text-muted-foreground">{{ t("organization.sso.loginUrlHelp") }}</p>
        <CopyValue :value="loginUrl" data-testid="sso-login-url" />
      </section>

      <OrganizationSsoRequired v-if="data.connection" :key="data.connection.updatedAt" :organization="organization" @loaded="(v) => (required = v)" />
      <OrganizationSsoExemptions :organization="organization" :connected="!!data.connection" />

      <section class="grid gap-2">
        <h2 class="text-base font-semibold">{{ t("organization.sso.whoTitle") }}</h2>
        <p class="text-muted-foreground">{{ t("organization.sso.whoLinked") }}</p>
        <p class="text-muted-foreground">{{ t("organization.sso.whoDomains") }}</p>
        <p v-if="data.domains.length === 0">{{ t("organization.domains.none") }}</p>
        <ul v-else class="flex flex-wrap gap-2" data-testid="sso-domains">
          <li v-for="d in data.domains" :key="d" class="rounded-md border px-2 py-1 break-all">{{ d }}</li>
        </ul>
      </section>
    </template>
  </div>
</template>
