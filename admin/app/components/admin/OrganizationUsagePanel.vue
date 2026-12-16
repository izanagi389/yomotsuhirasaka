<script setup lang="ts">
// 組織の使用量と上限（10-llm-and-budget.md「組織の上限」）。上限はサーバー管理者が「基本と上限」で決める。
// 組織の管理者は、ここから各ワークスペースの「予算」を開いて、天井を割り振る。割り振りの合計は、組織の上限を超えてもよい。
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import UsageBar from "~/components/admin/UsageBar.vue";
import type { OrganizationInfo, OrganizationUsage, OrganizationWorkspace } from "~/utils/organization";

const props = defineProps<{ organization: OrganizationInfo }>();
const { t, locale } = useI18n();
const api = useApi();
const base = `/organizations/${props.organization.id}`;
const { data: usage, error } = useAsyncData(`organization-usage:${props.organization.id}`, () => api.get<OrganizationUsage>(`${base}/usage`));
const { data: workspaces, error: workspacesError } = useFreshAsyncData(`organization-workspaces:${props.organization.id}`, () =>
  api.get<OrganizationWorkspace[]>(`${base}/workspaces`),
);

const tokens = (n: number) => n.toLocaleString(locale.value);
const BUDGETS = ["answer", "assist", "embedding", "visitorEmbedding"] as const;
const rows = computed(() => {
  const u = usage.value;
  if (!u) return [];
  return [
    ...BUDGETS.map((key) => ({ key, used: u[key].tokens, cap: u[key].cap, exhaustedAt: u[key].exhaustedAt, format: tokens })),
    { key: "media" as const, used: u.media.bytes, cap: u.media.cap, exhaustedAt: null, format: formatBytes },
  ];
});
const exhausted = computed(() => rows.value.filter((r) => r.exhaustedAt !== null));
</script>

<template>
  <div class="grid max-w-3xl gap-8" data-testid="organization-usage">
    <section class="grid gap-4">
      <p class="text-muted-foreground">{{ t("organization.usage.help") }}</p>
      <FormError :error="error" />
      <Alert v-for="row in exhausted" :key="row.key" variant="destructive">
        <AlertTitle>{{ t("organization.usage.exhaustedTitle", { name: t(`organization.usage.${row.key}`) }) }}</AlertTitle>
        <AlertDescription>{{ t("organization.usage.exhaustedHelp", { at: formatDateTime(row.exhaustedAt ?? "", locale) }) }}</AlertDescription>
      </Alert>
      <div v-for="row in rows" :key="row.key" class="grid gap-1.5">
        <div class="flex flex-wrap items-baseline gap-2">
          <span class="font-medium">{{ t(`organization.usage.${row.key}`) }}</span>
          <span class="ml-auto tabular-nums">
            {{
              row.cap === null
                ? t("organization.usage.withoutCap", { used: row.format(row.used) })
                : t("organization.usage.ofCap", { used: row.format(row.used), cap: row.format(row.cap) })
            }}
          </span>
        </div>
        <UsageBar v-if="row.cap !== null" :used="row.used" :limit="row.cap" :label="t(`organization.usage.${row.key}`)" />
      </div>
      <p v-if="usage" class="text-xs text-muted-foreground">{{ t("organization.usage.period", { from: usage.monthStart }) }}</p>
    </section>

    <section class="grid gap-3">
      <div class="grid gap-1">
        <h2 class="text-base font-semibold">{{ t("organization.usage.allocationTitle") }}</h2>
        <p class="text-muted-foreground">{{ t("organization.usage.allocationHelp") }}</p>
      </div>
      <FormError :error="workspacesError" />
      <p v-if="workspaces && workspaces.length === 0" class="text-muted-foreground">{{ t("workspaces.emptyInOrganization") }}</p>
      <ul v-else class="grid gap-2">
        <li v-for="w in workspaces ?? []" :key="w.id">
          <NuxtLink :to="`/w/${w.id}/budget`" class="text-primary hover:underline">{{ t("organization.usage.openBudget", { name: w.name }) }}</NuxtLink>
        </li>
      </ul>
    </section>
  </div>
</template>
