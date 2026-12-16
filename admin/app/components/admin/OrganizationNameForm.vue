<script setup lang="ts">
// 組織の名前と短い名前。短い名前は、組織のログインの入口の URL（`/login?org=<短い名前>`）に使う。
// 変えると、前の URL と、すでに送った招待のリンクからの、組織の IdP でのログインができなくなる（Q12）。
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { MAX_ORGANIZATION_NAME_CHARS, ORGANIZATION_SLUG_PATTERN, type OrganizationInfo } from "~/utils/organization";

const props = defineProps<{ organization: OrganizationInfo }>();
const emit = defineEmits<{ updated: [organization: OrganizationInfo] }>();
const { t } = useI18n();
const { confirm } = useConfirm();
const { busy, error, update } = useOrganizationUpdate(props.organization.id);

const name = ref(props.organization.name);
const slug = ref(props.organization.slug);
// 比べる相手は、入力を始めたときの値。ほかの人の変更が props に入っても、触っていない欄を古い値で送らない
const original = ref({ name: props.organization.name, slug: props.organization.slug });
const nameChanged = computed(() => name.value.trim() !== original.value.name);
const slugChanged = computed(() => slug.value !== original.value.slug);

async function save() {
  if (slugChanged.value) {
    const ok = await confirm({
      title: t("organization.server.slugChangeTitle", { slug: slug.value }),
      description: t("organization.server.slugChangeDescription", { slug: props.organization.slug }),
      confirmLabel: t("organization.server.slugChange"),
    });
    if (!ok) return;
  }
  const updated = await update({
    name: nameChanged.value ? name.value.trim() : undefined,
    slug: slugChanged.value ? slug.value : undefined,
  });
  if (!updated) return;
  original.value = { name: updated.name, slug: updated.slug };
  name.value = updated.name;
  slug.value = updated.slug;
  emit("updated", updated);
}
</script>

<template>
  <form class="grid gap-4" @submit.prevent="save">
    <h2 class="text-base font-semibold">{{ t("organization.server.basics") }}</h2>
    <div class="grid gap-2">
      <Label for="organization-name">{{ t("organization.server.name") }}</Label>
      <Input id="organization-name" v-model="name" required :maxlength="MAX_ORGANIZATION_NAME_CHARS" autocomplete="off" class="max-w-md" />
    </div>
    <div class="grid gap-2">
      <Label for="organization-slug">{{ t("organization.server.slug") }}</Label>
      <Input id="organization-slug" v-model="slug" required :pattern="ORGANIZATION_SLUG_PATTERN" :title="t('organization.server.slugHelp')" autocomplete="off" class="max-w-md" />
      <p class="text-xs text-muted-foreground">{{ t("organization.server.slugHelp") }}</p>
    </div>
    <FormError :error="error" />
    <Button type="submit" class="w-fit" :disabled="busy || !name.trim() || !slug || (!nameChanged && !slugChanged)">{{ t("common.save") }}</Button>
  </form>
</template>
