<script setup lang="ts">
// 組織の入口（`/login?org=<短い名前>`）のログイン。その組織のIdPでログインする（13-security.md「組織の入口」）。
// 組織がないときと、IdPが未設定のときは、サーバーが同じ応答を返す。ここでも同じ文言を出し、組織があるかを推測させない。
import { Button } from "@/components/ui/button";

const props = defineProps<{ slug: string; next: string }>();
const { t } = useI18n();
const sso = useSso();

const enabled = ref<boolean | null>(null);
const error = ref<unknown>(null);
const busy = ref(false);

onMounted(async () => {
  try {
    enabled.value = await sso.organizationEnabled(props.slug);
  } catch (e) {
    error.value = e;
  }
});

async function start() {
  busy.value = true;
  error.value = null;
  try {
    await sso.startLogin({ organizationSlug: props.slug }, props.next);
  } catch (e) {
    error.value = e;
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-4">
    <FormError :error="error" />
    <template v-if="enabled">
      <Button type="button" :disabled="busy" @click="start">{{ t("sso.organizationLogin") }}</Button>
      <p class="text-xs text-muted-foreground">{{ t("sso.organizationScope") }}</p>
    </template>
    <p v-else-if="enabled === false" role="alert" class="text-sm text-destructive">{{ t("sso.organizationUnavailable") }}</p>
    <NuxtLink :to="{ path: '/login', query: next !== '/' ? { next } : {} }" class="text-center text-sm text-muted-foreground hover:underline">
      {{ t("sso.otherWays") }}
    </NuxtLink>
  </div>
</template>
