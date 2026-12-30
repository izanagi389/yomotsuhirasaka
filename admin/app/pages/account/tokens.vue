<script setup lang="ts">
// CLI 用の個人トークン（Q91, Q119）。有効な権限は、トークンの範囲と、その時点の本人のロールの重なりだけ。
// 使えるワークスペースを選んで発行する。秘密の値は発行の応答でだけ受け取り、一度だけ表示する。発行には再認証が要る。
// デプロイのトークンは組織を1つ選んで発行し、その組織にだけデプロイできる（13-security.md「デプロイ」）。
// MCP で下書きを書くトークンは AI エージェントに渡すので、ほかの権限と混ぜられず、有効期間は最長90日（13-security.md「MCP」）。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

interface TokenSummary {
  id: string;
  name: string;
  displayPrefix: string;
  scopes: string[];
  workspaceIds: string[];
  organizationId?: string;
  createdAt: string;
  expiresAt: string;
  lastUsedAt: string | null;
}

const { t, locale } = useI18n();
const api = useApi();
const { me } = useAuth();
const { data: tokens, error, refresh } = await useAsyncData("me:tokens", () => api.get<TokenSummary[]>("/me/tokens"));
const { data: workspaces } = await useWorkspaces();
// 選べるのは所属しているワークスペースだけ（トークンでは、サーバー管理者としての全体の権限は使えない）
const memberOf = computed(() => (workspaces.value ?? []).filter((w) => w.role !== null));
const workspaceName = (id: string) => workspaces.value?.find((w) => w.id === id)?.name ?? id;

// デプロイ先に選べる組織（サーバー管理者はすべて、ほかの人は自分が管理者の組織）
const { data: organizations, error: organizationsError } = await useManagedOrganizations();
const organizationName = (id: string) => organizations.value?.find((o) => o.id === id)?.name ?? id;
const organizationId = ref("");
// 一覧は後から変わることがある（SSO必須の例外の人が、この画面でパスキーで確かめたときなど）ので、選んだ組織がなければ先頭にする
watch(
  organizations,
  (list) => {
    if (!list?.some((o) => o.id === organizationId.value)) organizationId.value = list?.[0]?.id ?? "";
  },
  { immediate: true },
);

// 範囲ごとの有効な日数の上限と、選んだときに縮める日数（サーバーも確かめる。auth/personal_tokens.rs の Lifetime）
const MCP_DRAFT = "mcp-draft";
const EXCLUSIVE: Record<string, { max: number; initial: number }> = { deploy: { max: 30, initial: 30 }, [MCP_DRAFT]: { max: 90, initial: 30 } };
// デプロイの権限は、サーバー管理者と、多要素認証を設定した組織の管理者だけ（サーバーも確かめる）
const canDeploy = computed(() => !!me.value?.isServerAdmin || (!!me.value?.mfaEnabled && (organizations.value ?? []).length > 0));
const scopeOptions = computed(() => (canDeploy.value ? ["read", "write", "deploy", MCP_DRAFT] : ["read", "write", MCP_DRAFT]));
const name = ref("");
const scopes = ref<string[]>(["read"]);
const chosen = ref<string[]>([]);
const deploying = computed(() => scopes.value.includes("deploy"));
const maxDays = computed(() => scopes.value.reduce((m, s) => Math.min(m, EXCLUSIVE[s]?.max ?? m), 365));
const days = ref(90);
const busy = ref(false);
const actionError = ref<unknown>(null);
const created = ref<{ token: string; name: string } | null>(null);
const toggled = (list: string[], v: string, on: boolean) => (on ? [...new Set([...list, v])] : list.filter((x) => x !== v));
const toggleScope = (v: string, on: boolean) => {
  // デプロイと MCP の権限は、ほかの権限と混ぜられない（サーバーも確かめる）
  const exclusive = EXCLUSIVE[v];
  if (on && exclusive) {
    scopes.value = [v];
    days.value = Math.min(days.value, exclusive.initial);
  } else {
    scopes.value = toggled(on ? scopes.value.filter((s) => !EXCLUSIVE[s]) : scopes.value, v, on);
  }
};
const toggleWorkspace = (v: string, on: boolean) => (chosen.value = toggled(chosen.value, v, on));
async function create() {
  busy.value = true;
  actionError.value = null;
  created.value = null;
  try {
    created.value = await api.post<{ token: string; name: string }>("/me/tokens", {
      name: name.value.trim() || undefined,
      scopes: scopes.value,
      workspaceIds: chosen.value,
      organizationId: deploying.value && organizationId.value ? organizationId.value : undefined,
      expiresAt: rfc3339InDays(days.value),
    });
    name.value = "";
    await refresh();
  } catch (e) {
    actionError.value = e;
  } finally {
    busy.value = false;
  }
}

const revoking = ref<TokenSummary | null>(null);
const revokeError = ref<unknown>(null);
async function revoke() {
  if (!revoking.value) return;
  busy.value = true;
  revokeError.value = null;
  try {
    await api.del(`/me/tokens/${revoking.value.id}`);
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
  <div class="grid max-w-3xl gap-6 text-sm">
    <PageHeader :title="t('account.title')" />
    <AccountNav />
    <p class="text-muted-foreground">{{ t("account.tokens.help") }}</p>
    <!-- 届かない組織のワークスペースは、下の一覧に出ない -->
    <SsoRequiredNotice />
    <form class="grid gap-3 rounded-md border p-4" @submit.prevent="create">
      <div class="grid gap-3 sm:grid-cols-2">
        <div class="grid gap-2">
          <Label for="token-name">{{ t("apiKeys.name") }}</Label>
          <Input id="token-name" v-model="name" autocomplete="off" />
        </div>
        <div class="grid gap-2">
          <Label for="token-days">{{ t("account.tokens.days", { max: maxDays }) }}</Label>
          <Input id="token-days" v-model.number="days" type="number" min="1" :max="maxDays" />
        </div>
      </div>
      <fieldset class="flex flex-wrap gap-4">
        <legend class="mb-1 font-medium">{{ t("apiKeys.scopes") }}</legend>
        <label v-for="s in scopeOptions" :key="s" class="flex items-center gap-2">
          <input type="checkbox" :checked="scopes.includes(s)" @change="toggleScope(s, ($event.target as HTMLInputElement).checked)" />
          {{ t(`account.tokens.scope.${s}`) }}
        </label>
      </fieldset>
      <p v-if="scopes.includes(MCP_DRAFT)" class="text-xs text-muted-foreground" data-testid="mcp-draft-help">{{ t("account.tokens.mcpDraftHelp") }}</p>
      <div v-if="deploying && (organizations ?? []).length === 1" class="grid gap-2">
        <span class="font-medium">{{ t("account.tokens.organization") }}</span>
        <p>{{ organizations?.[0]?.name }}</p>
        <p class="text-xs text-muted-foreground">{{ t("account.tokens.organizationHelp") }}</p>
      </div>
      <div v-else-if="deploying && (organizations ?? []).length > 1" class="grid gap-2">
        <Label for="token-organization">{{ t("account.tokens.organization") }}</Label>
        <select id="token-organization" v-model="organizationId" class="h-9 w-fit rounded-md border bg-background px-2" aria-describedby="token-organization-help">
          <option v-for="o in organizations ?? []" :key="o.id" :value="o.id">{{ o.name }}</option>
        </select>
        <p id="token-organization-help" class="text-xs text-muted-foreground">{{ t("account.tokens.organizationHelp") }}</p>
      </div>
      <fieldset class="grid gap-1">
        <legend class="mb-1 font-medium">{{ t("account.tokens.workspaces") }}</legend>
        <p v-if="memberOf.length === 0" class="text-muted-foreground">{{ t("account.tokens.noMemberships") }}</p>
        <label v-for="w in memberOf" :key="w.id" class="flex items-center gap-2">
          <input type="checkbox" :checked="chosen.includes(w.id)" @change="toggleWorkspace(w.id, ($event.target as HTMLInputElement).checked)" />
          {{ w.name }}
        </label>
      </fieldset>
      <Button type="submit" class="w-fit" :disabled="busy || scopes.length === 0 || days < 1 || days > maxDays">{{ t("account.tokens.create") }}</Button>
    </form>
    <FormError :error="error ?? organizationsError ?? actionError" />
    <SecretOnce v-if="created" :value="created.token" :label="t('account.tokens.created', { name: created.name })" @dismiss="created = null" />

    <p v-if="tokens && tokens.length === 0" class="text-muted-foreground">{{ t("account.tokens.none") }}</p>
    <ul class="grid gap-2">
      <li v-for="k in tokens ?? []" :key="k.id" class="flex flex-wrap items-center gap-x-4 gap-y-1 rounded-md border p-3">
        <span class="font-medium">{{ k.name }}</span>
        <code class="text-xs text-muted-foreground">{{ k.displayPrefix }}…</code>
        <span>{{ k.scopes.map((s) => t(`account.tokens.scope.${s}`)).join(", ") }}</span>
        <span v-if="k.organizationId" class="text-muted-foreground">{{ t("account.tokens.organizationOf", { name: organizationName(k.organizationId) }) }}</span>
        <span v-else class="text-muted-foreground">{{ k.workspaceIds.map(workspaceName).join(", ") || t("account.tokens.noWorkspaces") }}</span>
        <span class="text-muted-foreground">{{ t("apiKeys.expiresAt", { at: formatDateTime(k.expiresAt, locale) }) }}</span>
        <Button size="sm" variant="outline" class="ml-auto text-destructive hover:text-destructive" @click="revoking = k">{{ t("apiKeys.revoke") }}</Button>
      </li>
    </ul>
    <ConfirmDialog
      :open="revoking !== null"
      :title="t('account.tokens.revokeTitle')"
      :description="t('account.tokens.revokeDescription', { name: revoking?.name ?? '' })"
      :confirm-label="t('apiKeys.revoke')"
      destructive
      :busy="busy"
      :error="revokeError"
      @update:open="(v) => !v && (revoking = null)"
      @confirm="revoke"
    />
  </div>
</template>
