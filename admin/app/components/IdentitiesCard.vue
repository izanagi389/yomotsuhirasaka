<script setup lang="ts">
// 外部のアカウント（OIDC/SSO）のひも付け。ひも付けは入口（サーバー全体と、組織ごと）ごとに別のもの（13-security.md「組織の入口」）。
// 組織の入口でログインしているときは、ひも付けの変更はできない（INV-ORG-12）。
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

interface Identity {
  id: string;
  issuer: string;
  /** 組織の入口でひも付けたものなら、その組織（サーバー全体の入口なら null）。 */
  organizationId: string | null;
  linkedAt: string;
  lastLoginAt: string | null;
}

interface Entrance {
  key: string;
  /** 見出し。入口がサーバー全体のものだけなら null。 */
  heading: string | null;
  identities: Identity[];
  /** ひも付けを始めるボタンの文言（始められないなら null）。ひも付けもボタンもない入口は出さない。 */
  link: string | null;
  organizationSlug?: string;
}

const { t, locale } = useI18n();
const api = useApi();
const { confirm } = useConfirm();
const { me } = useAuth();
const sso = useSso();
onMounted(() => sso.load());
const { data: identities, error: listError, refresh } = useAsyncData("identities", () => api.get<Identity[]>("/me/identities"));
const { data: organizations, error: organizationsError } = useOwnOrganizations();

const error = ref<unknown>(null);
const busy = ref(false);
const restricted = computed(() => inOrganizationSession(me.value));

const entrances = computed<Entrance[]>(() => {
  if (!identities.value || !organizations.value) return [];
  const of = (organizationId: string | null) => (identities.value ?? []).filter((i) => i.organizationId === organizationId);
  const own = organizations.value
    .map((o) => ({ ...o, identities: of(o.id) }))
    .map((o) => ({ ...o, linkable: o.ssoEnabled && !restricted.value }))
    .filter((o) => o.linkable || o.identities.length > 0)
    .map((o) => ({
      key: o.id,
      heading: o.name,
      identities: o.identities,
      // 組織の IdP が変わると、前のひも付けは使えないまま残る。ひも付け直せるよう、ボタンはいつも出す
      link: !o.linkable ? null : o.identities.length > 0 ? t("security.identityLinkAgain") : t("security.identityLinkOrganization"),
      organizationSlug: o.slug,
    }));
  const ownIds = new Set(organizations.value.map((o) => o.id));
  const left = identities.value.filter((i) => i.organizationId !== null && !ownIds.has(i.organizationId));
  const server = of(null);
  const name = sso.info.value?.enabled && !restricted.value ? sso.info.value.displayName : null;
  const list: Entrance[] = [];
  if (name || server.length > 0) {
    list.push({
      key: "server",
      heading: own.length + left.length > 0 ? t("security.identityServer") : null,
      identities: server,
      link: name && server.length === 0 ? t("security.identityLink", { name }) : null,
    });
  }
  list.push(...own);
  if (left.length > 0) list.push({ key: "left", heading: t("security.identityLeft"), identities: left, link: null });
  return list;
});

async function link(e: Entrance) {
  busy.value = true;
  error.value = null;
  try {
    await sso.start("/me/identities/oidc/start", e.organizationSlug ? { organizationSlug: e.organizationSlug } : undefined, "/account/security");
  } catch (err) {
    error.value = err;
    busy.value = false;
  }
}

async function unlink(e: Entrance, identity: Identity) {
  const ok = await confirm({
    title: t("confirmations.identityUnlink.title"),
    description: e.heading
      ? t("confirmations.identityUnlink.descriptionOf", { issuer: identity.issuer, entrance: e.heading })
      : t("confirmations.identityUnlink.description", { issuer: identity.issuer }),
    confirmLabel: t("security.identityUnlink"),
    destructive: true,
  });
  if (!ok) return;
  busy.value = true;
  error.value = null;
  try {
    await api.del(`/me/identities/${encodeURIComponent(identity.id)}`);
    await refresh();
  } catch (err) {
    error.value = err;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <FormError :error="listError ?? organizationsError" />
  <Card v-if="entrances.length > 0" data-testid="identities">
    <CardHeader>
      <CardTitle>{{ t("security.identitiesTitle") }}</CardTitle>
      <CardDescription>{{ t("security.identitiesDescription") }}</CardDescription>
    </CardHeader>
    <CardContent class="grid gap-6">
      <FormError :error="error" />
      <p v-if="restricted" class="text-sm text-muted-foreground" data-testid="identities-restricted">{{ t("security.identityRestricted") }}</p>
      <section v-for="e in entrances" :key="e.key" class="grid gap-3 text-sm" data-testid="identity-entrance">
        <h3 v-if="e.heading" class="font-medium">{{ e.heading }}</h3>
        <ul v-if="e.identities.length > 0" class="grid gap-2">
          <li v-for="i in e.identities" :key="i.id" class="flex flex-wrap items-center justify-between gap-2">
            <span class="break-all">{{ i.issuer }}</span>
            <span class="text-muted-foreground">{{ t("security.identityLinkedAt", { at: formatDateTime(i.linkedAt, locale) }) }}</span>
            <Button v-if="!restricted" variant="outline" size="sm" class="text-destructive hover:text-destructive" :disabled="busy" @click="unlink(e, i)">{{ t("security.identityUnlink") }}</Button>
          </li>
        </ul>
        <template v-if="e.link">
          <Button variant="outline" class="justify-self-start" :disabled="busy" @click="link(e)">{{ e.link }}</Button>
          <p v-if="e.organizationSlug && e.identities.length > 0" class="text-xs text-muted-foreground">{{ t("security.identityLinkAgainHelp") }}</p>
        </template>
      </section>
    </CardContent>
  </Card>
</template>
