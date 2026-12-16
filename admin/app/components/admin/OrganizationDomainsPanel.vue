<script setup lang="ts">
// 組織に割り当てるメールアドレスのドメイン（13-security.md「OIDC/SSO」の「組織の入口」、INV-ORG-13）。
// 組織の IdP でのログインのときに、アカウントを自動で作ってよいドメイン。ほかの企業のドメインを横取りされないよう、
// 割り当てるのはサーバー管理者だけ。1つのドメインは1つの組織にだけ割り当てられる。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

const props = defineProps<{ organizationId: string }>();
const { t } = useI18n();
const api = useApi();
const { confirm } = useConfirm();
const base = `/organizations/${props.organizationId}`;
const { data: domains, error, refresh } = useAsyncData(`organization-domains:${props.organizationId}`, () => api.get<{ domains: string[] }>(`${base}/oidc`).then((r) => r.domains));

const domain = ref("");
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
    await refresh();
  }
}
async function assign() {
  if (await run(() => api.post(`${base}/jit-domains`, { domain: domain.value.trim() }))) domain.value = "";
}
async function unassign(d: string) {
  const ok = await confirm({
    title: t("organization.domains.removeTitle", { domain: d }),
    description: t("organization.domains.removeDescription"),
    confirmLabel: t("organization.domains.remove"),
    destructive: true,
  });
  if (ok) await run(() => api.del(`${base}/jit-domains/${encodeURIComponent(d)}`));
}
</script>

<template>
  <section class="grid gap-4" data-testid="organization-domains">
    <div class="grid gap-1">
      <h2 class="text-base font-semibold">{{ t("organization.domains.title") }}</h2>
      <p class="text-muted-foreground">{{ t("organization.domains.help") }}</p>
    </div>
    <FormError :error="error ?? actionError" />
    <p v-if="domains && domains.length === 0" class="text-muted-foreground">{{ t("organization.domains.none") }}</p>
    <ul v-else class="grid gap-2">
      <li v-for="d in domains ?? []" :key="d" class="flex items-center gap-3 rounded-md border px-3 py-2">
        <span class="font-medium break-all">{{ d }}</span>
        <Button size="sm" variant="outline" class="ml-auto" :disabled="busy" :aria-label="t('organization.domains.removeOf', { domain: d })" @click="unassign(d)">{{ t("organization.domains.remove") }}</Button>
      </li>
    </ul>
    <form class="flex flex-wrap items-end gap-3" @submit.prevent="assign">
      <div class="grid gap-2">
        <Label for="organization-domain">{{ t("organization.domains.domain") }}</Label>
        <Input id="organization-domain" v-model="domain" required autocomplete="off" placeholder="example.com" class="w-64" />
      </div>
      <Button type="submit" :disabled="busy || !domain.trim()">{{ t("organization.domains.assign") }}</Button>
    </form>
  </section>
</template>
