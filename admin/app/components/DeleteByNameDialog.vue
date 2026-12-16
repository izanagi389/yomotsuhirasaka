<script setup lang="ts">
// 元に戻せない削除の確認。名前を打ち込んでもらい、本人の確認（再認証）をしてから消す（ワークスペースと組織の削除で使う）。
// 名前の照合と再認証の判断はサーバーが行う。再認証のダイアログは useApi が出す。
import { TriangleAlert } from "@lucide/vue";

import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

const props = defineProps<{
  name: string;
  title: string;
  help: string;
  /** 名前の入力欄の見出し。 */
  label: string;
  confirmLabel: string;
  /** 入力欄の id（画面の中で一意）。 */
  inputId: string;
  /** data-testid の接頭辞。 */
  testId: string;
  /** 削除する。失敗したら投げる（エラーはこのダイアログに出す）。 */
  remove: (confirmName: string) => Promise<unknown>;
}>();
const open = defineModel<boolean>("open", { required: true });
const { t } = useI18n();

const typed = ref("");
const busy = ref(false);
const deleteError = ref<unknown>(null);
const matches = computed(() => typed.value.trim() === props.name);
watch(open, (v) => {
  if (v) {
    typed.value = "";
    deleteError.value = null;
  }
});

async function submit() {
  if (!matches.value) return;
  busy.value = true;
  deleteError.value = null;
  try {
    await props.remove(typed.value.trim());
  } catch (e) {
    deleteError.value = e;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="overflow-hidden border-t-4 border-t-destructive" :data-testid="`${testId}-dialog`">
      <form class="grid gap-4" @submit.prevent="submit">
        <DialogHeader>
          <DialogTitle class="flex items-center gap-2.5 font-mincho text-lg font-medium tracking-[0.06em]">
            <span class="flex size-9 shrink-0 items-center justify-center rounded-full bg-destructive/10 text-destructive"><TriangleAlert class="size-4.5" aria-hidden="true" /></span>
            {{ title }}
          </DialogTitle>
          <DialogDescription>{{ help }}</DialogDescription>
        </DialogHeader>
        <div class="grid gap-2">
          <Label :for="inputId">{{ label }}</Label>
          <Input :id="inputId" v-model="typed" autocomplete="off" :data-testid="`${testId}-name`" />
        </div>
        <p class="text-xs text-muted-foreground">{{ t("workspaceDelete.reauthNote") }}</p>
        <FormError :error="deleteError" />
        <DialogFooter>
          <Button type="button" variant="outline" @click="open = false">{{ t("common.cancel") }}</Button>
          <Button type="submit" variant="destructive" :disabled="!matches || busy" :data-testid="`${testId}-confirm`">{{ confirmLabel }}</Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
