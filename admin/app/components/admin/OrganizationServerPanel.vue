<script setup lang="ts">
// 組織の設定のうち、サーバー管理者だけが変えられるもの: 名前・上限・ドメインの割り当て・LLM の設定の許可・削除
// （11-permissions-and-audit.md「組織」）。権限と再認証の判断はサーバーが行う。
import OrganizationCapsForm from "~/components/admin/OrganizationCapsForm.vue";
import OrganizationDeletePanel from "~/components/admin/OrganizationDeletePanel.vue";
import OrganizationDomainsPanel from "~/components/admin/OrganizationDomainsPanel.vue";
import OrganizationLlmPermission from "~/components/admin/OrganizationLlmPermission.vue";
import OrganizationNameForm from "~/components/admin/OrganizationNameForm.vue";
import type { OrganizationInfo } from "~/utils/organization";

defineProps<{ organization: OrganizationInfo }>();
const emit = defineEmits<{ updated: [organization: OrganizationInfo] }>();
const { t } = useI18n();
</script>

<template>
  <div class="grid max-w-3xl gap-8" data-testid="organization-server">
    <p class="text-muted-foreground">{{ t("organization.server.help") }}</p>
    <OrganizationNameForm :organization="organization" @updated="(o) => emit('updated', o)" />
    <OrganizationCapsForm :organization="organization" @updated="(o) => emit('updated', o)" />
    <OrganizationDomainsPanel :organization-id="organization.id" />
    <OrganizationLlmPermission :organization="organization" @updated="(o) => emit('updated', o)" />
    <OrganizationDeletePanel v-if="!organization.isDefault" :organization="organization" />
  </div>
</template>
