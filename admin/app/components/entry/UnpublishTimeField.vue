<script setup lang="ts">
// 公開を終える日時の入力欄（03-content-and-editing.md「公開の終了の予約」）。公開・予約公開の確認画面と、公開の終了の予約の画面で使う。
// 値は datetime-local の入力欄の値（ブラウザの時刻）。空なら、終わりを決めない。範囲の検査はサーバーが行う。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { browserTimeZone } from "~/utils/fieldValues";

const when = defineModel<string>({ required: true });
/** 決めなくてもよいか（公開と予約公開の確認画面）。 */
defineProps<{ optional?: boolean }>();
const { t } = useI18n();
const zone = browserTimeZone();

const field = useTemplateRef<{ $el: HTMLInputElement }>("field");
/**
 * 日時の一部だけが入っていれば、入力欄のその場で知らせて false を返す。
 * 途中の入力は値が空になるので、確かめずに送ると「終わりを決めない」と区別できない。
 */
function confirmComplete(): boolean {
  const input = field.value?.$el;
  return !input?.validity.badInput || input.reportValidity();
}
function clear() {
  when.value = "";
  const input = field.value?.$el;
  if (!input) return;
  // 途中の入力は値がもともと空なので、欄の表示も直に消す
  input.value = "";
  input.focus();
}
defineExpose({ confirmComplete });
</script>

<template>
  <div class="grid gap-1.5 text-sm" data-testid="unpublish-time">
    <Label for="unpublish-at">{{ optional ? t("unpublishSchedule.atOptional") : t("unpublishSchedule.at") }}</Label>
    <div class="flex flex-wrap items-center gap-2">
      <Input id="unpublish-at" ref="field" v-model="when" type="datetime-local" class="w-fit" aria-describedby="unpublish-at-help" />
      <Button v-if="optional" type="button" size="sm" variant="ghost" data-testid="unpublish-time-clear" @click="clear">{{ t("unpublishSchedule.clear") }}</Button>
    </div>
    <p id="unpublish-at-help" class="text-muted-foreground">{{ t("unpublishSchedule.atHelp", { zone }) }}<template v-if="optional"><br />{{ t("unpublishSchedule.emptyHelp") }}</template></p>
  </div>
</template>
