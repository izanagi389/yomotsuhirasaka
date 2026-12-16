<script setup lang="ts">
// LLM の接続設定の上書きのフォーム（10-llm-and-budget.md「接続設定の単位」、Q26）。組織とワークスペースで同じものを使う。
// - 接続先は、サーバー管理者が許可した名前から選ぶ。選ばなければ、モデル名だけの上書きになる（上の段の接続先とキーで呼ぶ）
// - APIキーは入力だけ（読み出せない。「設定済み」と日時だけを出す）。空のまま保存すれば、保存してあるキーを使い続ける
// - 埋め込みのモデルは、変えたときだけ送る。保存しただけでは切り替わらない
// 保存は親が行う（送る先が違うため）。値と権限の検査はサーバーが行う。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { LlmInherited, LlmSettings } from "~/utils/content";

const props = defineProps<{
  settings: LlmSettings | null;
  endpoints: string[];
  embeddingModels: string[];
  inherited: LlmInherited;
  busy: boolean;
}>();
const emit = defineEmits<{ save: [body: Record<string, unknown>]; remove: [] }>();
const { t, locale } = useI18n();
const { confirm } = useConfirm();

/** 接続先を選ばない（上の段の接続先とキーを使う）ときの値。 */
const INHERIT = "";
const endpoint = ref(INHERIT);
const apiKey = ref("");
const chatModel = ref("");
const visionModel = ref("");
const inputPrice = ref("");
const outputPrice = ref("");
const embeddingModel = ref(INHERIT);
// 取り直しただけで値が変わっていなければ、入力の途中の値を消さない（キーを保存し直すと日時が変わる）
watch(
  () => JSON.stringify(props.settings),
  () => {
    const s = props.settings;
    endpoint.value = s ? (s.endpoint ?? INHERIT) : (props.endpoints[0] ?? INHERIT);
    apiKey.value = "";
    chatModel.value = s?.chatModel ?? "";
    visionModel.value = s?.visionModel ?? "";
    inputPrice.value = s?.chatInputPrice == null ? "" : String(s.chatInputPrice);
    outputPrice.value = s?.chatOutputPrice == null ? "" : String(s.chatOutputPrice);
    embeddingModel.value = s?.embeddingModel ?? INHERIT;
  },
  { immediate: true },
);

/** 選ばなかった項目が引き継ぐもの（「組織の設定（名前）」か「サーバーの設定」）。 */
function inheritedLabel(key: "endpoint" | "chatModel" | "visionModel" | "embeddingModel"): string {
  const name = props.inherited.source === "organization" ? props.inherited[key] : null;
  return name ? t("llmOverride.fromOrganization", { name }) : t("llmOverride.fromServer");
}
/** 許可の一覧から消えた名前も、今の値なら選択肢に残す（空欄に見せない）。 */
const withCurrent = (names: string[], current: string | null | undefined) => (current && !names.includes(current) ? [...names, current] : names);
const endpointOptions = computed(() => withCurrent(props.endpoints, props.settings?.endpoint));
const embeddingOptions = computed(() => withCurrent(props.embeddingModels, props.settings?.embeddingModel));

const text = (v: string) => (v.trim() === "" ? undefined : v.trim());
const price = (v: string) => (v.trim() === "" ? undefined : Number(v));
const priceProblem = computed(() => {
  const given = [inputPrice.value, outputPrice.value].filter((v) => v.trim() !== "");
  if (given.some((v) => !(Number(v) >= 0 && Number.isFinite(Number(v))))) return t("llmOverride.priceInvalid");
  return given.length > 0 && endpoint.value === INHERIT && !text(chatModel.value) ? t("llmOverride.priceNeedsModel") : null;
});
const endpointChanged = computed(() => (props.settings?.endpoint ?? INHERIT) !== endpoint.value);
// 初めてのときと、接続先を変えるときは、キーを入れ直す
const keyRequired = computed(() => endpoint.value !== INHERIT && apiKey.value.trim() === "" && endpointChanged.value);

async function save() {
  if (priceProblem.value || keyRequired.value) return;
  if (props.settings && endpointChanged.value) {
    const ok = await confirm({
      title: t("llmOverride.endpointChangeTitle"),
      description: t("llmOverride.endpointChangeDescription"),
      confirmLabel: t("llmOverride.endpointChange"),
    });
    if (!ok) return;
  }
  const embedding = embeddingModel.value === INHERIT ? null : embeddingModel.value;
  emit("save", {
    endpoint: endpoint.value === INHERIT ? undefined : endpoint.value,
    apiKey: endpoint.value !== INHERIT && apiKey.value.trim() !== "" ? apiKey.value : undefined,
    chatModel: text(chatModel.value),
    visionModel: text(visionModel.value),
    chatInputPrice: price(inputPrice.value),
    chatOutputPrice: price(outputPrice.value),
    embeddingModel: embedding === (props.settings?.embeddingModel ?? null) ? undefined : embedding,
  });
}
</script>

<template>
  <form class="grid gap-3" data-testid="llm-settings-form" @submit.prevent="save">
    <div class="grid gap-1.5">
      <Label for="llm-endpoint">{{ t("llmOverride.endpoint") }}</Label>
      <select id="llm-endpoint" v-model="endpoint" class="h-9 max-w-md rounded-md border bg-transparent px-2" :disabled="busy">
        <option :value="INHERIT">{{ inheritedLabel("endpoint") }}</option>
        <option v-for="e in endpointOptions" :key="e" :value="e">{{ e }}</option>
      </select>
      <p v-if="endpoints.length === 0" class="text-muted-foreground">{{ t("llmOverride.noEndpoints") }}</p>
      <p v-else-if="endpoint === INHERIT" class="text-muted-foreground">{{ t("llmOverride.modelOnlyHelp") }}</p>
    </div>
    <div v-if="endpoint !== INHERIT" class="grid gap-1.5">
      <Label for="llm-api-key">{{ t("llmOverride.apiKey") }}</Label>
      <Input id="llm-api-key" v-model="apiKey" type="password" autocomplete="off" class="max-w-md" :disabled="busy" />
      <p class="text-muted-foreground">
        {{
          !settings?.apiKeyUpdatedAt
            ? t("llmOverride.apiKeyRequired")
            : endpointChanged
              ? t("llmOverride.apiKeyForNewEndpoint")
              : t("llmOverride.apiKeySet", { at: formatDateTime(settings.apiKeyUpdatedAt, locale) })
        }}
      </p>
    </div>
    <div class="grid gap-1.5">
      <Label for="llm-chat-model">{{ t("llmOverride.chatModel") }}</Label>
      <Input id="llm-chat-model" v-model="chatModel" class="max-w-md" :disabled="busy" :placeholder="t('llmOverride.modelPlaceholder', { inherited: inheritedLabel('chatModel') })" />
    </div>
    <div class="grid gap-1.5">
      <Label for="llm-vision-model">{{ t("llmOverride.visionModel") }}</Label>
      <Input id="llm-vision-model" v-model="visionModel" class="max-w-md" :disabled="busy" :placeholder="t('llmOverride.modelPlaceholder', { inherited: inheritedLabel('visionModel') })" />
      <p class="text-xs text-muted-foreground">{{ t("llmOverride.visionModelHelp") }}</p>
    </div>
    <div class="flex flex-wrap gap-3">
      <div class="grid gap-1.5">
        <Label for="llm-input-price">{{ t("llmOverride.inputPrice") }}</Label>
        <Input id="llm-input-price" v-model="inputPrice" inputmode="decimal" class="max-w-40" :disabled="busy" />
      </div>
      <div class="grid gap-1.5">
        <Label for="llm-output-price">{{ t("llmOverride.outputPrice") }}</Label>
        <Input id="llm-output-price" v-model="outputPrice" inputmode="decimal" class="max-w-40" :disabled="busy" />
      </div>
    </div>
    <p v-if="priceProblem" class="text-destructive" role="alert">{{ priceProblem }}</p>
    <div class="grid gap-1.5">
      <Label for="llm-embedding-model">{{ t("llmOverride.embeddingModel") }}</Label>
      <select id="llm-embedding-model" v-model="embeddingModel" class="h-9 max-w-md rounded-md border bg-transparent px-2" :disabled="busy">
        <option :value="INHERIT">{{ inheritedLabel("embeddingModel") }}</option>
        <option v-for="m in embeddingOptions" :key="m" :value="m">{{ m }}</option>
      </select>
      <p class="text-muted-foreground">{{ t("llmOverride.embeddingHelp") }}</p>
    </div>
    <p class="text-muted-foreground">{{ t("llmOverride.egressNote") }}</p>
    <div class="flex flex-wrap items-center gap-3">
      <Button type="submit" size="sm" :disabled="busy || !!priceProblem || keyRequired">{{ t("common.save") }}</Button>
      <Button v-if="settings" type="button" variant="outline" size="sm" :disabled="busy" @click="emit('remove')">{{ t("llmOverride.remove") }}</Button>
    </div>
  </form>
</template>
