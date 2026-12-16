// リセット・招待のリンクの値（URLの # の後ろ。サーバーやログに送られないよう、クエリではなくフラグメントに置かれる）。
// 読んだら、アドレスバーからは消す。

/** 招待のリンクの値。`organizationSlug` は、組織の IdP が設定されているときだけ付く（どの組織の入口で承諾できるか）。 */
export function useInvitationLink() {
  const token = ref<string | null>(null);
  const organizationSlug = ref<string | null>(null);
  onMounted(() => {
    const { hash, pathname, search } = window.location;
    token.value = /(?:^#|&)token=([A-Za-z0-9_-]+)/.exec(hash)?.[1] ?? null;
    organizationSlug.value = /(?:^#|&)org=([a-z0-9-]+)/.exec(hash)?.[1] ?? null;
    if (hash) history.replaceState(history.state, "", pathname + search);
  });
  return { token, organizationSlug };
}

/** リセットのリンクのトークン。 */
export const useLinkToken = () => useInvitationLink().token;
