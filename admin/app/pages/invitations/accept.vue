<script setup lang="ts">
// 招待の承諾。ログインしていれば、その利用者として承諾する。していなければ、パスワードを決めて新しいアカウントを作る。
//
// SSO必須の組織への招待は、例外に指定された人への招待を除き、その組織のSSOでだけ承諾できる（INV-ORG-18）。
// 必須かどうかは、承諾を断られてはじめてわかる。断られたら、その人が承諾できる方法だけを出す。
// - アカウントのない人: 組織のSSOで承諾する。
// - ログインしている人: 組織のアカウントのひも付けと承諾を、一緒に行う。
// - 期限内の例外の人: パスキーで確かめてから承諾する。
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { OwnOrganization } from "~/utils/organization";

definePageMeta({ layout: "auth" });
const { t } = useI18n();
const api = useApi();
const { me } = useAuth();
const reauth = useReauth();
const { token, organizationSlug, forget } = useInvitationLink();
const password = ref("");
const done = ref(false);
const busy = ref(false);
const error = ref<unknown>(null);
const sso = useSso();
onMounted(() => sso.load());

/** 招待した組織の IdP でも承諾できるか。確かめられなければ、ボタンを出さない（必須なら接続先は必ずあるので、断られた後は見ない）。 */
const organizationSso = ref(false);
watch(
  organizationSlug,
  async (slug) => {
    organizationSso.value = !!slug && (await sso.organizationEnabled(slug).catch(() => false));
  },
  { immediate: true },
);

/** SSO必須のために断られたときの進み方（断られていなければ null）。 */
const blocked = ref<"sso" | "passkey" | null>(null);

// 同じタブで別の招待のリンクを開いたら、はじめからやり直す
watch(token, (value) => {
  if (!value) return;
  blocked.value = null;
  done.value = false;
  error.value = null;
});

/** ログインしたのとは別のタブで開いたか。CSRF トークンはログインしたタブにしかないので、このタブではログインし直してもらう。 */
const otherTab = computed(() => !!me.value && !csrfToken());
const accountExists = computed(() => error.value instanceof ApiError && error.value.code === "account_exists");
/** ログインの画面へ移り、済んだらこの画面に戻る（招待のリンクの情報は、メモリに残っている）。 */
const signIn = () => navigateTo({ path: "/login", query: { next: "/invitations/accept" } });

/** 断られた人が、期限内の例外に指定されているか（既に所属している人だけ。パスキーで確かめれば届く）。 */
async function isExempt(): Promise<boolean> {
  if (!me.value || !organizationSlug.value) return false;
  const own = await api.get<OwnOrganization[]>("/me/organizations");
  return own.some((o) => o.slug === organizationSlug.value && o.ssoSignInRequired && o.ssoExempt);
}

/** `leaving` は、成功すると IdP へ移る操作（移り終わるまで、もう一度押せないままにする）。 */
async function run(action: () => Promise<unknown>, leaving = false) {
  busy.value = true;
  error.value = null;
  try {
    await action();
    if (!leaving) busy.value = false;
  } catch (e) {
    if (e instanceof ApiError && e.code === "organization_sso_required") blocked.value = (await isExempt().catch(() => false)) ? "passkey" : "sso";
    else error.value = e;
    busy.value = false;
  }
}

// SSOで、新しい利用者として承諾する（IdPのメールアドレスが、招待の宛先と同じであること）。
// 組織の入口では、組織に割り当てられたドメインのときだけ（INV-ORG-13）。断られることもあるので、必須でなければパスワードの欄も残す
const acceptWithSso = (organization?: string) =>
  run(() => sso.startLogin({ invitationToken: token.value ?? undefined, organizationSlug: organization }, "/"), true);

const accept = () =>
  run(async () => {
    if (me.value) await api.post("/me/invitations/accept", { token: token.value });
    else await api.post("/invitations/accept", { token: token.value, newPassword: password.value }, { noReauth: true });
    done.value = true;
    forget();
  });

/** 組織のIdPのアカウントをひも付け、同時に承諾する。戻ったら、トップの案内から組織のSSOでログインする。 */
const linkAndAccept = () =>
  run(() => sso.start("/me/identities/oidc/start", { organizationSlug: organizationSlug.value, invitationToken: token.value }, "/"), true);

async function confirmAndAccept() {
  if (await reauth.request({ passkeyOnly: true })) await accept();
}

const description = computed(() => {
  if (done.value) return t("invite.done");
  if (otherTab.value) return t("invite.otherTab");
  if (blocked.value) return t("invite.ssoRequired");
  return me.value ? t("invite.asMember", { email: me.value.email }) : t("invite.asNew");
});
</script>

<template>
  <Card>
    <CardHeader>
      <CardTitle>{{ t("invite.title") }}</CardTitle>
      <CardDescription>{{ description }}</CardDescription>
    </CardHeader>
    <CardContent class="grid gap-4">
      <p v-if="!token && !done" class="text-sm text-destructive">{{ t("invite.reopen") }}</p>
      <Button v-else-if="!done && otherTab" type="button" data-testid="invite-sign-in" @click="signIn">{{ t("invite.signIn") }}</Button>
      <div v-else-if="!done && blocked" class="grid gap-4" data-testid="invite-sso-required">
        <FormError :error="error" />
        <template v-if="blocked === 'passkey'">
          <p class="text-sm">{{ t("invite.exempt") }}</p>
          <Button type="button" :disabled="busy" data-testid="accept-with-passkey" @click="confirmAndAccept">{{ t("invite.acceptWithPasskey") }}</Button>
          <NuxtLink to="/account/security" class="text-sm underline">{{ t("ssoNotice.registerPasskey") }}</NuxtLink>
        </template>
        <p v-else-if="!organizationSlug" class="text-sm">{{ t("invite.ssoUnavailable") }}</p>
        <template v-else-if="me">
          <p class="text-sm">{{ t("invite.linkHelp", { email: me.email }) }}</p>
          <Button type="button" :disabled="busy" data-testid="link-and-accept" @click="linkAndAccept">{{ t("invite.linkAndAccept") }}</Button>
          <NuxtLink v-if="me.passkeyRequired" to="/account/security" class="text-sm underline">{{ t("ssoNotice.registerPasskey") }}</NuxtLink>
        </template>
        <template v-else>
          <p class="text-sm">{{ t("invite.newWithSso") }}</p>
          <Button type="button" :disabled="busy" data-testid="accept-with-organization" @click="acceptWithSso(organizationSlug)">{{ t("sso.organizationAccept") }}</Button>
          <p class="text-xs text-muted-foreground">{{ t("invite.existingAccount") }}</p>
          <Button type="button" variant="outline" :disabled="busy" data-testid="invite-sign-in" @click="signIn">{{ t("invite.signIn") }}</Button>
        </template>
      </div>
      <form v-else-if="!done" class="grid gap-4" @submit.prevent="accept">
        <FormError :error="error" />
        <Button v-if="accountExists" type="button" variant="outline" data-testid="invite-sign-in" @click="signIn">{{ t("invite.signIn") }}</Button>
        <div v-if="!me" class="grid gap-2">
          <Label for="password">{{ t("auth.newPassword") }}</Label>
          <Input id="password" v-model="password" type="password" autocomplete="new-password" minlength="12" required />
          <p class="text-xs text-muted-foreground">{{ t("auth.passwordRules") }}</p>
        </div>
        <Button type="submit" :disabled="busy">{{ t("invite.accept") }}</Button>
        <Button v-if="!me && sso.info.value?.enabled" type="button" variant="outline" :disabled="busy" @click="acceptWithSso()">
          {{ t("sso.acceptWith", { name: sso.info.value.displayName }) }}
        </Button>
        <template v-if="!me && organizationSso && organizationSlug">
          <Button type="button" variant="outline" :disabled="busy" data-testid="accept-with-organization" @click="acceptWithSso(organizationSlug)">{{ t("sso.organizationAccept") }}</Button>
          <p class="text-xs text-muted-foreground">{{ t("sso.organizationAcceptHelp") }}</p>
        </template>
      </form>
      <NuxtLink :to="me ? '/' : '/login'" class="block text-center text-sm text-muted-foreground hover:underline">
        {{ me ? t("common.home") : t("auth.backToLogin") }}
      </NuxtLink>
    </CardContent>
  </Card>
  <!-- このレイアウトには、再認証のダイアログがない（ひも付けとパスキーでの確認で使う） -->
  <ReauthDialog />
</template>
