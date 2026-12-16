<script setup lang="ts">
// ワークスペースの作成（サーバー管理者と、その組織の管理者。再認証が要る。INV-TEN-06・INV-ORG-03）。
// `organization` があればその組織に、なければ既定の組織に作る。選べるテンプレートは、その組織のものだけ（INV-ORG-10）。
// テンプレートの選択肢は、デプロイ済みのものと、まだデプロイしていない同梱のもの（選べない形で出す）。
// まだデプロイしていないテンプレートの名前は「その他」で入れる（後からデプロイすると適用される）。
// デプロイ済みが1つだけのときは、その1つに固定して選ぶ欄を出さない（02-schema-and-delivery-api.md「選び方」）。
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { WorkspaceSummary } from "~/composables/useWorkspaces";

const props = defineProps<{
  organization?: { id: string; name: string; isDefault?: boolean } | null;
  /** 作る先の組織の名前を出すか（組織が1つだけのときは出さない）。 */
  showOrganization?: boolean;
}>();
const open = defineModel<boolean>("open", { required: true });
const emit = defineEmits<{ created: [workspace: WorkspaceSummary] }>();
const { t } = useI18n();
const api = useApi();
const { me } = useAuth();
// 「サーバーの管理」からデプロイできるのは、サーバー管理者が既定の組織にだけ
const canDeployBundled = computed(() => !!me.value?.isServerAdmin && (!props.organization || !!props.organization.isDefault));

interface TemplateOption {
  name: string;
  deployedAt: string | null;
  bundled: boolean;
}
const OTHER = "__other__";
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
watch(open, async (opened) => {
  if (!opened) return;
  createError.value = null;
  // 前回の一覧で固定の表示や既定の選択を決めないよう、取り直す間は空にして作成を止める
  templates.value = [];
  templatesLoaded.value = false;
  loadingTemplates.value = true;
  try {
    templates.value = await api.get<TemplateOption[]>(props.organization ? `/organizations/${props.organization.id}/templates` : "/templates");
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
    const w = await api.post<WorkspaceSummary>("/workspaces", {
      name: name.value.trim(),
      template: template.value || undefined,
      organizationId: props.organization?.id,
    });
    open.value = false;
    name.value = "";
    emit("created", w);
  } catch (e) {
    createError.value = e;
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent>
      <DialogHeader>
        <DialogTitle>{{ t("workspaces.new") }}</DialogTitle>
        <DialogDescription>
          {{ t(onlyTemplate || noTemplate ? "workspaces.newDescriptionFixed" : "workspaces.newDescription") }}
          <span v-if="showOrganization && organization" class="block" data-testid="ws-organization">{{ t("workspaces.newIn", { name: organization.name }) }}</span>
        </DialogDescription>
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
          <NuxtLink v-if="canDeployBundled" to="/server?tab=templates" class="w-fit underline underline-offset-4" @click="open = false">{{ t("workspaces.noTemplateLink") }}</NuxtLink>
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
          <p id="ws-template-help" class="text-xs text-muted-foreground">{{ t(canDeployBundled ? "workspaces.templateHelp" : "workspaces.templateHelpOrganization") }}</p>
        </div>
        <FormError :error="createError" />
        <DialogFooter>
          <Button type="button" variant="outline" @click="open = false">{{ t("common.cancel") }}</Button>
          <Button type="submit" :disabled="busy || loadingTemplates || !name.trim() || blockedByMfa || noTemplate">{{ t("entries.create") }}</Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
