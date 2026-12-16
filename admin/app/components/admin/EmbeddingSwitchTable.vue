<script setup lang="ts">
// 埋め込みのモデルの切り替えの、ワークスペースごとの状態と見積もりの表（サーバー全体の切り替えと、組織の切り替えで使う）。
import { Badge } from "@/components/ui/badge";
import type { EmbeddingEstimate, EmbeddingSwitchRow, EmbeddingSwitchState } from "~/utils/content";

defineProps<{ workspaces: EmbeddingSwitchRow[]; total: EmbeddingEstimate; totalLabel: string }>();
const { t, locale } = useI18n();
const number = (n: number) => n.toLocaleString(locale.value);
const cost = (n: number | null) => (n === null ? "—" : n.toLocaleString(locale.value, { maximumFractionDigits: 4 }));
/** 組織からは始められず、サーバー管理者の開始を待っているか。 */
const waitsForServer = (w: EmbeddingSwitchRow) => w.willStart === false && (w.state === "notStarted" || w.state === "needsMigration");
const variant = (s: EmbeddingSwitchState) => (s === "needsMigration" || s === "paused" ? "destructive" : s === "switched" ? "secondary" : "outline");
</script>

<template>
  <div class="relative overflow-x-auto rounded-md border">
    <table class="w-full min-w-[560px]">
      <thead class="bg-muted/50 text-left">
        <tr>
          <th class="px-3 py-2 font-medium">{{ t("embeddingSwitch.workspace") }}</th>
          <th class="px-3 py-2 font-medium">{{ t("embeddingSwitch.state") }}</th>
          <th class="px-3 py-2 font-medium">{{ t("embeddingSwitch.activeModel") }}</th>
          <th class="px-3 py-2 text-right font-medium">{{ t("embeddingSwitch.chunks") }}</th>
          <th class="px-3 py-2 text-right font-medium">{{ t("embeddingSwitch.tokens") }}</th>
          <th class="px-3 py-2 text-right font-medium">{{ t("embeddingSwitch.cost") }}</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="w in workspaces" :key="w.workspaceId" class="border-t" :data-testid="`embedding-switch-${w.workspaceId}`">
          <td class="px-3 py-2">
            {{ w.name }}
            <p v-if="w.ownModel" class="text-xs text-muted-foreground">{{ t("embeddingSwitch.ownModel") }}</p>
            <p v-else-if="waitsForServer(w)" class="text-xs text-muted-foreground">{{ t("embeddingSwitch.startedByServer") }}</p>
            <p v-if="w.failedCode" class="text-xs text-destructive">{{ t("llmOverride.switchFailed", { code: w.failedCode }) }}</p>
          </td>
          <td class="px-3 py-2"><Badge :variant="variant(w.state)">{{ t(`embeddingSwitch.states.${w.state}`) }}</Badge></td>
          <td class="px-3 py-2">
            <code class="text-xs">{{ w.activeModel }}</code>
            <p v-if="w.desiredModel && w.desiredModel !== w.activeModel" class="text-xs text-muted-foreground">{{ t("embeddingSwitch.switchingTo", { model: w.desiredModel }) }}</p>
          </td>
          <td class="px-3 py-2 text-right tabular-nums">{{ number(w.chunksToEmbed) }}</td>
          <td class="px-3 py-2 text-right tabular-nums">{{ number(w.estimatedTokens) }}</td>
          <td class="px-3 py-2 text-right tabular-nums">{{ cost(w.estimatedCost) }}</td>
        </tr>
      </tbody>
      <tfoot v-if="workspaces.length > 0" class="border-t bg-muted/30">
        <tr>
          <th class="px-3 py-2 text-left font-medium" colspan="3">{{ totalLabel }}</th>
          <td class="px-3 py-2 text-right tabular-nums">{{ number(total.chunksToEmbed) }}</td>
          <td class="px-3 py-2 text-right tabular-nums">{{ number(total.estimatedTokens) }}</td>
          <td class="px-3 py-2 text-right tabular-nums">{{ cost(total.estimatedCost) }}</td>
        </tr>
      </tfoot>
    </table>
  </div>
</template>
