<script setup lang="ts">
// 一度だけ表示する秘密の値（APIキー・Webhook の署名の秘密・招待やリセットのリンクなど）。
// サーバーは秘密の値を保存しない（ハッシュか暗号化）ので、この表示を閉じると二度と見られない。
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";

defineProps<{ value: string; label: string }>();
const emit = defineEmits<{ dismiss: [] }>();
const { t } = useI18n();
</script>

<template>
  <Alert role="status" data-testid="secret-once">
    <AlertTitle>{{ label }}</AlertTitle>
    <AlertDescription class="grid gap-2">
      <p>{{ t("secretOnce.warning") }}</p>
      <CopyValue :value="value" data-testid="secret-value" />
      <Button type="button" size="sm" variant="ghost" class="w-fit" @click="emit('dismiss')">{{ t("secretOnce.dismiss") }}</Button>
    </AlertDescription>
  </Alert>
</template>
