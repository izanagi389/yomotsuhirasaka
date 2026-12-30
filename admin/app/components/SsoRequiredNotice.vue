<script setup lang="ts">
// 今のログインでは届かない、SSO必須の組織の案内（13-security.md「SSO必須」）。組織の名前と、使えるようにする方法だけを出す。
// - ふつうの所属者: 組織のSSOでログインし直す。まだアカウントをひも付けていなければ、先にひも付ける。
// - 期限内の例外の人: パスキーで確かめる。
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import type { OwnOrganization } from "~/utils/organization";

/** 1つの組織の画面なら、その組織のID（その組織の案内だけを出す）。 */
const props = defineProps<{ organizationId?: string }>();
const { t } = useI18n();
const api = useApi();
const sso = useSso();
const reauth = useReauth();
const { me, logout } = useAuth();
const route = useRoute();
const { data: organizations } = useOwnOrganizations();
const closed = computed(() => (organizations.value ?? []).filter((o) => o.ssoSignInRequired && (!props.organizationId || o.id === props.organizationId)));

const error = ref<unknown>(null);
const busy = ref(false);
// ひも付けを見るのは、組織のSSOでのログインが要る組織があるときだけ
const needed = computed(() => closed.value.some((o) => !o.ssoExempt));
const { data: linked, error: linkedError } = useAsyncData(
  "sso-notice:linked",
  async () => {
    if (!needed.value) return null;
    const identities = await api.get<{ organizationId: string | null }[]>("/me/identities");
    return identities.flatMap((i) => (i.organizationId ? [i.organizationId] : []));
  },
  { watch: [needed] },
);

/** `leaving` は、成功すると別の画面へ移る操作（移り終わるまで、もう一度押せないままにする）。 */
async function run(action: () => Promise<unknown>, leaving = false) {
  busy.value = true;
  error.value = null;
  try {
    await action();
    if (!leaving) busy.value = false;
  } catch (e) {
    error.value = e;
    busy.value = false;
  }
}

/** 今のセッションを終えてから、組織の入口へ移る（使わないセッションを残さない）。ログインの後は、今の画面に戻る。 */
const signIn = (o: OwnOrganization) =>
  run(async () => {
    const next = route.fullPath;
    rememberLoginEntrance(o.slug);
    try {
      await logout();
    } finally {
      await navigateTo(loginLocation(next));
    }
  }, true);

const link = (o: OwnOrganization) => run(() => sso.start("/me/identities/oidc/start", { organizationSlug: o.slug }, route.fullPath), true);

const confirmPasskey = () =>
  run(async () => {
    if (await reauth.request({ passkeyOnly: true })) await refreshNuxtData();
  });
</script>

<template>
  <div v-if="closed.length > 0" class="grid gap-3" data-testid="sso-required-notice">
    <FormError :error="error ?? linkedError" />
    <Alert v-for="o in closed" :key="o.id">
      <AlertTitle class="line-clamp-none">{{ t("ssoNotice.title", { name: o.name }) }}</AlertTitle>
      <AlertDescription class="grid justify-items-start gap-3">
        <template v-if="o.ssoExempt">
          <p>{{ t("ssoNotice.exempt") }}</p>
          <div class="flex flex-wrap items-center gap-3">
            <Button type="button" size="sm" :disabled="busy" data-testid="notice-passkey" @click="confirmPasskey">{{ t("auth.usePasskey") }}</Button>
            <NuxtLink to="/account/security" class="text-sm underline">{{ t("ssoNotice.registerPasskey") }}</NuxtLink>
          </div>
        </template>
        <template v-else-if="linked">
          <p>{{ t(linked.includes(o.id) ? "ssoNotice.signIn" : "ssoNotice.link") }}</p>
          <div class="flex flex-wrap items-center gap-3">
            <Button v-if="linked.includes(o.id)" type="button" size="sm" :disabled="busy" data-testid="notice-sign-in" @click="signIn(o)">{{ t("sso.organizationLogin") }}</Button>
            <Button v-else type="button" size="sm" :disabled="busy" data-testid="notice-link" @click="link(o)">{{ t("security.identityLinkOrganization") }}</Button>
            <!-- 組織の IdP が変わると、前のひも付けは残ったまま使えなくなる。ひも付け直しは、セキュリティの画面で行う -->
            <NuxtLink v-if="linked.includes(o.id)" to="/account/security" class="text-sm underline">{{ t("ssoNotice.linkAgain") }}</NuxtLink>
            <NuxtLink v-else-if="me?.passkeyRequired" to="/account/security" class="text-sm underline">{{ t("ssoNotice.registerPasskey") }}</NuxtLink>
          </div>
        </template>
      </AlertDescription>
    </Alert>
  </div>
</template>
