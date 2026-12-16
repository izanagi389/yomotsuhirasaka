<script setup lang="ts">
// 組織の上限（10-llm-and-budget.md「組織の上限」）。ワークスペースの数、3つの予算の月ごとのトークン数、メディアの容量の合計。
// 今の量より小さくしてもよい（今あるものは消さず、新しい作成・呼び出し・アップロードだけを断る）。変えた項目だけを送る。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { OrganizationCaps, OrganizationInfo } from "~/utils/organization";

const props = defineProps<{ organization: OrganizationInfo }>();
const emit = defineEmits<{ updated: [organization: OrganizationInfo] }>();
const { t } = useI18n();
const { busy, error, update } = useOrganizationUpdate(props.organization.id);

type CapKey = keyof OrganizationCaps;
const KEYS: CapKey[] = ["workspaces", "answerTokensPerMonth", "assistTokensPerMonth", "embeddingTokensPerMonth", "mediaBytes"];
const BYTES_PER_GB = 1024 ** 3;
/** サーバーの列の型の上限（ワークスペースの数は32ビット、ほかは JavaScript で正確に表せる範囲）。 */
const maximum = (key: CapKey) => (key === "workspaces" ? 2 ** 31 - 1 : Number.MAX_SAFE_INTEGER);

interface CapInput {
  unlimited: boolean;
  value: string;
}
/** メディアの容量は GB で入力する。 */
function toInput(key: CapKey, v: number | null): CapInput {
  if (v === null) return { unlimited: true, value: "" };
  return { unlimited: false, value: String(key === "mediaBytes" ? v / BYTES_PER_GB : v) };
}
function parse(key: CapKey, input: CapInput): number | null | "invalid" {
  if (input.unlimited) return null;
  if (input.value.trim() === "") return "invalid";
  const n = Number(input.value);
  const v = key === "mediaBytes" ? Math.round(n * BYTES_PER_GB) : n;
  return Number.isInteger(v) && v >= 0 && v <= maximum(key) ? v : "invalid";
}
const inputsOf = (caps: OrganizationCaps) => Object.fromEntries(KEYS.map((k) => [k, toInput(k, caps[k])])) as Record<CapKey, CapInput>;

// 比べる相手は、入力を始めたときの値。ほかの人の変更が props に入っても、触っていない欄を古い値で送らない
const original = ref(props.organization.caps);
const inputs = ref(inputsOf(props.organization.caps));
const rows = computed(() => KEYS.map((key) => ({ key, input: inputs.value[key], parsed: parse(key, inputs.value[key]) })));
const invalid = computed(() => rows.value.some((r) => r.parsed === "invalid"));
const changed = computed(() => rows.value.filter((r) => r.parsed !== original.value[r.key]));

async function save() {
  if (invalid.value || changed.value.length === 0) return;
  const updated = await update({ caps: Object.fromEntries(changed.value.map((r) => [r.key, r.parsed])) });
  if (!updated) return;
  original.value = updated.caps;
  inputs.value = inputsOf(updated.caps);
  emit("updated", updated);
}
</script>

<template>
  <form class="grid gap-4" data-testid="organization-caps" @submit.prevent="save">
    <div class="grid gap-1">
      <h2 class="text-base font-semibold">{{ t("organization.caps.title") }}</h2>
      <p class="text-muted-foreground">{{ t("organization.caps.help") }}</p>
    </div>
    <div v-for="row in rows" :key="row.key" class="grid gap-1.5">
      <Label :for="`organization-cap-${row.key}`">{{ t(`organization.caps.${row.key}`) }}</Label>
      <div class="flex flex-wrap items-center gap-3">
        <Input
          :id="`organization-cap-${row.key}`"
          v-model="row.input.value"
          :inputmode="row.key === 'mediaBytes' ? 'decimal' : 'numeric'"
          class="max-w-48"
          :disabled="row.input.unlimited || busy"
          :aria-invalid="row.parsed === 'invalid'"
        />
        <label class="flex items-center gap-2">
          <input v-model="row.input.unlimited" type="checkbox" :disabled="busy" :aria-label="t('organization.caps.unlimitedOf', { name: t(`organization.caps.${row.key}`) })" />
          {{ t("budget.unlimited") }}
        </label>
        <span v-if="row.key === 'workspaces'" class="text-muted-foreground">{{ t("organization.caps.workspacesNow", { n: organization.workspaceCount }) }}</span>
      </div>
      <p v-if="row.parsed === 'invalid'" class="text-destructive" role="alert">{{ t(row.key === "mediaBytes" ? "organization.caps.invalidSize" : "budget.invalidNumber") }}</p>
    </div>
    <FormError :error="error" />
    <Button type="submit" class="w-fit" :disabled="busy || invalid || changed.length === 0">{{ t("common.save") }}</Button>
  </form>
</template>
