<script setup lang="ts">
// 入り口: 所属しているワークスペースの一覧（サーバー管理者はすべて）。選ぶと記事の一覧へ。
// サーバー管理者は、ここでワークスペースを作る（テンプレートを選ぶか名前を入れる。再認証が要る）。
// テンプレートの選択肢は、デプロイ済みのものと、まだデプロイしていない同梱のもの（選べない形で出す）。
// まだデプロイしていないテンプレートの名前は「その他」で入れる（後からデプロイすると適用される）。
// デプロイ済みが1つだけのときは、その1つに固定して選ぶ欄を出さない（02-schema-and-delivery-api.md「選び方」）。
import { Plus } from "@lucide/vue";

import { Button } from "@/components/ui/button";
import { Card, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

const { t } = useI18n();
const api = useApi();
const { me } = useAuth();
const { data: workspaces, error } = await useWorkspaces();

interface TemplateOption {
  name: string;
  deployedAt: string | null;
  bundled: boolean;
}
const OTHER = "__other__";
const createOpen = ref(false);
const name = ref("");
const templates = ref<TemplateOption[]>([]);
const loadingTemplates = ref(false);
const choice = ref("");
const otherName = ref("");
const deployed = computed(() => templates.value.filter((o) => o.deployedAt !== null));
const onlyTemplate = computed(() => (deployed.value.length === 1 ? deployed.value[0] : undefined));
// デプロイ済みのテンプレートがなければ、サーバーは作成を断る（no_template）。先にデプロイするよう案内する
const templatesLoaded = ref(false);
const noTemplate = computed(() => templatesLoaded.value && deployed.value.length === 0);
const template = computed(() => {
  if (onlyTemplate.value) return onlyTemplate.value.name;
  return choice.value === OTHER ? otherName.value.trim() : choice.value;
});
const busy = ref(false);
const createError = ref<unknown>(null);
// 多要素認証を設定していないと作れない。そのときは、作成のボタンを押せなくし、設定の画面への道だけを示す
const blockedByMfa = computed(() => createError.value instanceof ApiError && (createError.value.code === "mfa_required" || createError.value.code === "mfa_setup_required"));
watch(createOpen, async (open) => {
  if (!open || !me.value?.isServerAdmin) return;
  createError.value = null;
  // 前回の一覧で固定の表示や既定の選択を決めないよう、取り直す間は空にして作成を止める
  templates.value = [];
  templatesLoaded.value = false;
  loadingTemplates.value = true;
  try {
    templates.value = await api.get<TemplateOption[]>("/templates");
    templatesLoaded.value = true;
  } catch (e) {
    createError.value = e;
  } finally {
    loadingTemplates.value = false;
  }
  if (!choice.value) choice.value = deployed.value[0]?.name ?? OTHER;
});
async function create() {
  busy.value = true;
  createError.value = null;
  try {
    const w = await api.post<{ id: string }>("/workspaces", { name: name.value.trim(), template: template.value || undefined });
    await navigateTo(`/w/${w.id}`);
  } catch (e) {
    createError.value = e;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-6">
    <PageHeader :title="t('workspaces.title')">
      <template v-if="me?.isServerAdmin && workspaces && workspaces.length > 0" #actions>
        <Button @click="createOpen = true"><Plus class="size-4" />{{ t("workspaces.new") }}</Button>
      </template>
    </PageHeader>
    <FormError :error="error" />
    <EmptyState v-if="workspaces && workspaces.length === 0" :title="t('workspaces.empty')" :description="me?.isServerAdmin ? t('workspaces.emptyHelp') : t('workspaces.emptyMember')">
      <Button v-if="me?.isServerAdmin" @click="createOpen = true"><Plus class="size-4" />{{ t("workspaces.new") }}</Button>
    </EmptyState>
    <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
      <Card v-for="w in workspaces ?? []" :key="w.id" class="relative h-full transition-colors hover:bg-muted/40" data-testid="workspace-card">
        <CardHeader class="flex flex-row items-start gap-3">
          <Kamon :id="w.id" :crest="w.crest" :size="40" />
          <div class="grid min-w-0 flex-1 gap-1">
            <CardTitle class="truncate text-base">
              <NuxtLink :to="`/w/${w.id}`" class="rounded-sm outline-none after:absolute after:inset-0 after:rounded-xl focus-visible:ring-2 focus-visible:ring-ring">{{ w.name }}</NuxtLink>
            </CardTitle>
            <CardDescription class="text-xs">
              {{ t("workspaces.templateLabel", { name: w.template }) }} ·
              {{ w.role ? t(`roles.${w.role}`) : t("roles.serverAdmin") }}
            </CardDescription>
            <span class="text-xs" :class="w.schemaState === 'ok' ? 'text-muted-foreground' : 'text-warning-text'">{{ t(`workspaces.schema.${w.schemaState}`) }}</span>
          </div>
          <div class="relative z-10 -mt-1 -mr-2">
            <WorkspaceActions :workspace="w" />
          </div>
        </CardHeader>
      </Card>
    </div>

    <Dialog v-model:open="createOpen">
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{{ t("workspaces.new") }}</DialogTitle>
          <DialogDescription>{{ t(onlyTemplate || noTemplate ? "workspaces.newDescriptionFixed" : "workspaces.newDescription") }}</DialogDescription>
        </DialogHeader>
        <form class="grid gap-4" @submit.prevent="create">
          <div class="grid gap-2">
            <Label for="ws-name">{{ t("workspaces.name") }}</Label>
            <Input id="ws-name" v-model="name" required autocomplete="off" />
          </div>
          <div v-if="onlyTemplate" class="grid gap-2" data-testid="ws-template-fixed">
            <span class="text-sm font-medium">{{ t("workspaces.template") }}</span>
            <p class="text-sm">{{ onlyTemplate.name }}</p>
            <p class="text-xs text-muted-foreground">{{ t("workspaces.templateFixedHelp") }}</p>
          </div>
          <div v-else-if="noTemplate" class="grid gap-2 rounded-md border border-warning/50 bg-warning/10 p-3 text-sm" data-testid="ws-no-template">
            <p>{{ t("workspaces.noTemplate") }}</p>
            <NuxtLink to="/server?tab=templates" class="w-fit underline underline-offset-4" @click="createOpen = false">{{ t("workspaces.noTemplateLink") }}</NuxtLink>
          </div>
          <div v-else-if="!loadingTemplates" class="grid gap-2">
            <Label for="ws-template">{{ t("workspaces.template") }}</Label>
            <select id="ws-template" v-model="choice" class="h-9 rounded-md border bg-background px-2" aria-describedby="ws-template-help" data-testid="ws-template">
              <option v-for="o in templates" :key="o.name" :value="o.name" :disabled="o.deployedAt === null">
                {{ o.deployedAt === null ? t("workspaces.templateNotDeployed", { name: o.name }) : o.name }}
              </option>
              <option :value="OTHER">{{ t("workspaces.templateOther") }}</option>
            </select>
            <Input v-if="choice === OTHER" v-model="otherName" autocomplete="off" placeholder="default" :aria-label="t('workspaces.templateOtherName')" />
            <p id="ws-template-help" class="text-xs text-muted-foreground">{{ t("workspaces.templateHelp") }}</p>
          </div>
          <FormError :error="createError" />
          <DialogFooter>
            <Button type="button" variant="outline" @click="createOpen = false">{{ t("common.cancel") }}</Button>
            <Button type="submit" :disabled="busy || loadingTemplates || !name.trim() || blockedByMfa || noTemplate">{{ t("entries.create") }}</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </div>
</template>
