<script setup lang="ts">
// 組織のテンプレート（11-permissions-and-audit.md「組織のテンプレート」）。組織の管理者とサーバー管理者が使う。
// 同梱のテンプレートはここからデプロイし、自分で作ったものは CLI でデプロイする（ここでは一覧だけ）。
// テンプレートは組織の持ち物で、反映されるのはこの組織のワークスペースだけ（INV-ORG-10）。
import BundledTemplatesPanel from "~/components/admin/BundledTemplatesPanel.vue";
import type { TemplateOption } from "~/utils/organization";

const props = defineProps<{
  organization: { id: string };
  /** ワークスペースのID → 名前。 */
  workspaces: Record<string, string>;
}>();
const { t, locale } = useI18n();
const api = useApi();
const basePath = `/organizations/${props.organization.id}`;
const { data: templates, error } = useFreshAsyncData(`organization-templates:${props.organization.id}`, () => api.get<TemplateOption[]>(`${basePath}/templates`));
// 同梱と同じ名前のものは、CLI でデプロイしたものでも「同梱のテンプレート」の一覧に出る（サーバーは名前で区別する）
const own = computed(() => templates.value?.filter((o) => !o.bundled));
</script>

<template>
  <div class="grid gap-8">
    <section class="grid gap-4">
      <h2 class="text-base font-semibold">{{ t("organization.templates.bundledTitle") }}</h2>
      <BundledTemplatesPanel :base-path="basePath" :workspaces="workspaces" />
    </section>
    <section class="grid gap-4" data-testid="organization-own-templates">
      <h2 class="text-base font-semibold">{{ t("organization.templates.ownTitle") }}</h2>
      <p class="text-muted-foreground">
        {{ t("organization.templates.ownHelp") }}
        <NuxtLink to="/account/tokens" class="underline underline-offset-4">{{ t("organization.templates.tokensLink") }}</NuxtLink>
      </p>
      <FormError :error="error" />
      <p v-if="own && own.length === 0" class="text-muted-foreground">{{ t("organization.templates.ownNone") }}</p>
      <ul v-else class="grid gap-2">
        <li v-for="o in own ?? []" :key="o.name" class="flex flex-wrap items-center gap-2 rounded-md border p-3">
          <span class="font-medium">{{ o.name }}</span>
          <span v-if="o.deployedAt" class="text-muted-foreground">{{ t("bundledTemplates.deployedAt", { at: formatDateTime(o.deployedAt, locale) }) }}</span>
        </li>
      </ul>
    </section>
  </div>
</template>
