<script setup lang="ts">
// 組織が、LLM の接続先・APIキー・モデルを自分で決めてよいか（10-llm-and-budget.md「組織」の「許可」。既定は不許可）。
// 取り消すと、組織の設定をキーごと消すので、先に確認する。
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import type { OrganizationInfo } from "~/utils/organization";

const props = defineProps<{ organization: OrganizationInfo }>();
const emit = defineEmits<{ updated: [organization: OrganizationInfo] }>();
const { t } = useI18n();
const { confirm } = useConfirm();
const { busy, error, update } = useOrganizationUpdate(props.organization.id);

async function set(allowed: boolean) {
  if (!allowed) {
    const ok = await confirm({
      title: t("organization.llm.revokeTitle", { name: props.organization.name }),
      description: t("organization.llm.revokeDescription"),
      confirmLabel: t("organization.llm.revoke"),
      destructive: true,
    });
    if (!ok) return;
  }
  const updated = await update({ llmOverride: allowed });
  if (updated) emit("updated", updated);
}
</script>

<template>
  <section class="grid gap-3" data-testid="organization-llm-permission">
    <div class="grid gap-1">
      <h2 class="text-base font-semibold">{{ t("organization.llm.title") }}</h2>
      <p class="text-muted-foreground">{{ t("organization.llm.help") }}</p>
    </div>
    <div class="flex items-center gap-2">
      <Switch id="organization-llm-allow" :model-value="organization.llmOverride" :disabled="busy" @update:model-value="(v: boolean) => set(v)" />
      <Label for="organization-llm-allow">{{ t("organization.llm.allow") }}</Label>
    </div>
    <FormError :error="error" />
  </section>
</template>
