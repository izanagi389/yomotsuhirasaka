<script setup lang="ts">
// ワークスペースの中のサイドバー。上でワークスペースを切り替え、真ん中に画面の一覧、下に本人のメニューを置く。
// 管理は管理者・サーバー管理者・その組織の管理者だけ、予算とチャットボットは重い権限 manageLlm を持つ人とサーバー管理者だけ、
// 質問ログは viewQuestionLog を持つ人だけに出す（権限の判断はサーバー）。
// 自分のロールのない組織の管理者には、記事を扱う画面を出さない（管理の画面だけ）。
// 切り替えの一覧には、今のワークスペースと同じ組織のものだけを出す。ほかの組織へは、ワークスペースの一覧の画面で移る。
// 「やること」には、その人が対応できる項目の件数を出す（0件なら出さない）。
import {
  Bot,
  ChartColumn,
  ChevronsUpDown,
  CircleCheckBig,
  FilePen,
  FileText,
  Image,
  KeyRound,
  LayoutGrid,
  LayoutTemplate,
  LockKeyhole,
  Mail,
  MessagesSquare,
  ScrollText,
  Settings,
  Users,
  Webhook,
} from "@lucide/vue";

import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { WorkspaceInfo } from "~/utils/content";

const props = defineProps<{ workspaceId: string; compact?: boolean }>();
const { t } = useI18n();
const route = useRoute();
const api = useApi();

const { data: workspace } = useAsyncData(`ws-nav:${props.workspaceId}`, () => api.get<WorkspaceInfo>(`/workspaces/${props.workspaceId}`));
const { me } = useAuth();
const { administers, administersByRole } = useWorkspaceAccess(workspace);
const organizationAdminOnly = computed(() => isOrganizationAdminOnly(workspace.value, me.value));
const { data: allWorkspaces } = useWorkspaces();
const workspaces = computed(() => allWorkspaces.value?.filter((w) => !workspace.value || w.organizationId === workspace.value.organizationId));
// 一覧の画面に戻ったときに、今いたワークスペースの組織が選ばれているようにする
const { prefer } = usePreferredOrganization();
watch(
  () => workspace.value?.organizationId,
  (id) => {
    if (id) prefer(id);
  },
  { immediate: true },
);
const { data: todo, refresh: refreshTodo } = useTodo(props.workspaceId);
// サイドバーは画面を移っても残るので、「やること」の件数は画面を移るたびに取り直す（記事の公開やレビューで変わる）。
// 「やること」の画面は自分で取り直すので、ここでは取らない
watch(
  () => route.path,
  (path) => {
    if (path !== base.value && !organizationAdminOnly.value) void refreshTodo();
  },
);

const base = computed(() => `/w/${props.workspaceId}`);
const main = computed(() => [
  ...(organizationAdminOnly.value
    ? []
    : [
        { to: base.value, label: t("nav.todo"), icon: CircleCheckBig, count: todo.value?.length ?? 0, exact: true },
        { to: `${base.value}/entries`, label: t("nav.entries"), icon: FileText },
        { to: `${base.value}/media`, label: t("nav.media"), icon: Image },
      ]),
  ...(hasPermission(workspace.value, "manageLlm")
    ? [
        { to: `${base.value}/chatbot`, label: t("nav.chatbot"), icon: Bot },
        { to: `${base.value}/budget`, label: t("nav.budget"), icon: ChartColumn },
      ]
    : []),
  ...(hasPermission(workspace.value, "viewQuestionLog") ? [{ to: `${base.value}/questions`, label: t("nav.questions"), icon: MessagesSquare }] : []),
]);
const canSwitchTemplate = computed(
  () => isWorkspaceAdmin(workspace.value) && (!!me.value?.isServerAdmin || hasPermission(workspace.value, "switchTemplate")),
);
// 切り替え先（今のテンプレート以外のデプロイ済みのもの）がなければ、切り替えの画面ではできることがないので出さない。
// 取得に失敗したときは出す（画面で理由がわかる）。サイドバーが外れるとキャッシュも消えるので、
// サーバーの管理でテンプレートをデプロイして戻ってくれば取り直す。
// 権限が分かるまでは取らない。キーに権限を含めて、取らなかった結果（空）が取った結果を上書きしないようにする
const { data: templateOptions, error: templateOptionsError } = useAsyncData(
  () => `template-options-nav:${props.workspaceId}:${canSwitchTemplate.value}`,
  () => (canSwitchTemplate.value ? api.get<unknown[]>(`/workspaces/${props.workspaceId}/template-options`) : Promise.resolve([])),
);
const showTemplate = computed(() => canSwitchTemplate.value && ((templateOptions.value?.length ?? 0) > 0 || !!templateOptionsError.value));
// 管理の各画面。フックの秘密は、管理者のロールを持つ人とサーバー管理者だけ。テンプレートの切り替えは、サーバー管理者と switchTemplate を持つ人だけ
const admin = computed(() => {
  if (!administers.value) return [];
  const a = `${base.value}/admin`;
  return [
    { to: `${a}/members`, label: t("adminTabs.members"), icon: Users },
    { to: `${a}/invitations`, label: t("adminTabs.invitations"), icon: Mail },
    { to: `${a}/api-keys`, label: t("adminTabs.apiKeys"), icon: KeyRound },
    { to: `${a}/webhooks`, label: t("adminTabs.webhooks"), icon: Webhook },
    ...(administersByRole.value ? [{ to: `${a}/hook-secrets`, label: t("adminTabs.hookSecrets"), icon: LockKeyhole }] : []),
    { to: `${a}/correction-templates`, label: t("adminTabs.correctionTemplates"), icon: FilePen },
    ...(showTemplate.value
      ? [{ to: `${a}/template`, label: t("adminTabs.template"), icon: LayoutTemplate }]
      : []),
    { to: `${a}/audit`, label: t("adminTabs.audit"), icon: ScrollText },
    { to: `${a}/settings`, label: t("adminTabs.settings"), icon: Settings },
  ];
});

function active(to: string, exact?: boolean): boolean {
  return exact ? route.path === to : route.path === to || route.path.startsWith(`${to}/`);
}
</script>

<template>
  <div class="flex h-full flex-col gap-1 overflow-y-auto bg-sidebar py-4 text-sm text-sidebar-foreground" :class="compact ? 'px-2' : 'px-3'" data-testid="workspace-sidebar">
    <NuxtLink to="/" class="flex items-center gap-2.5 rounded-md pt-1 pb-3 text-sidebar-strong" :class="compact ? 'justify-center' : 'px-2'" :title="compact ? t('app.name') : undefined">
      <BrandMark :size="28" />
      <span :class="compact ? 'sr-only' : 'font-mincho text-base tracking-[0.18em]'">{{ t("app.name") }}</span>
    </NuxtLink>
    <Mizuhiki v-if="!compact" class="mb-3" />

    <DropdownMenu>
      <DropdownMenuTrigger
        class="mb-3 flex min-h-11 w-full items-center gap-2.5 rounded-[10px] text-left text-sidebar-strong outline-none hover:bg-sidebar-active focus-visible:ring-2 focus-visible:ring-ring"
        :class="compact ? 'justify-center p-1' : 'border border-sidebar-border bg-white/5 p-2'"
        :title="compact ? workspace?.name : undefined"
        :aria-label="t('workspaceSwitcher.open')"
        data-testid="workspace-switcher"
      >
        <Kamon :id="workspaceId" :crest="workspace?.crest" />
        <template v-if="!compact">
          <span class="min-w-0 flex-1 truncate font-medium">{{ workspace?.name }}</span>
          <ChevronsUpDown class="size-4 text-sidebar-muted" aria-hidden="true" />
        </template>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" class="w-60">
        <DropdownMenuLabel class="text-xs font-normal text-muted-foreground">{{ t("workspaceSwitcher.label") }}</DropdownMenuLabel>
        <DropdownMenuItem v-for="w in workspaces ?? []" :key="w.id" @select="navigateTo(`/w/${w.id}`)">
          <Kamon :id="w.id" :crest="w.crest" :size="20" />
          <span class="truncate" :class="w.id === workspaceId ? 'font-medium' : ''">{{ w.name }}</span>
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuItem @select="navigateTo('/')"><LayoutGrid aria-hidden="true" />{{ t("workspaceSwitcher.all") }}</DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>

    <nav :aria-label="workspace?.name ?? t('nav.label')" class="grid gap-0.5">
      <SidebarLink v-for="i in main" :key="i.to" :to="i.to" :label="i.label" :icon="i.icon" :count="'count' in i ? i.count : 0" :active="active(i.to, 'exact' in i && i.exact)" :compact="compact" />
      <template v-if="admin.length">
        <span v-if="!compact" class="px-2.5 pt-4 pb-1 text-[11px] tracking-[0.2em] text-sidebar-muted">{{ t("nav.adminSection") }}</span>
        <span v-else aria-hidden="true" class="mx-1 my-2 h-px bg-sidebar-border" />
        <SidebarLink v-for="i in admin" :key="i.to" :to="i.to" :label="i.label" :icon="i.icon" :active="active(i.to)" :compact="compact" />
      </template>
    </nav>

    <div class="mt-auto pt-4">
      <AccountMenu placement="sidebar" :compact="compact" />
    </div>
  </div>
</template>
