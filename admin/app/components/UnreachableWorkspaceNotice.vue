<script setup lang="ts">
// メールのリンクなどから、使えないワークスペースを開いたとき。どの組織のものかはわからないので、
// SSO必須のために届かない組織があれば、その案内を出す（なければ何も出さない）。
const props = defineProps<{ workspaceId: string }>();
const { data: workspaces } = useWorkspaces();
const unreachable = computed(() => !!workspaces.value && !workspaces.value.some((w) => w.id === props.workspaceId));
</script>

<template>
  <SsoRequiredNotice v-if="unreachable" class="mb-6" />
</template>
