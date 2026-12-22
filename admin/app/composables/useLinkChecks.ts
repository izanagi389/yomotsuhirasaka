// リンクと引用元の見張り（GET /workspaces/{ws}/link-checks）。設定の画面と記事の「鮮度」の欄で同じデータを共有する。
import type { LinkCheckOverview, LinkCheckResult } from "~/utils/content";

export function useLinkChecks(workspaceId: string) {
  const api = useApi();
  const { data, error, refresh } = useFreshAsyncData(`link-checks:${workspaceId}`, () => api.get<LinkCheckOverview>(`/workspaces/${workspaceId}/link-checks`));
  // 取り直しに失敗すると data は空になる。確かめている間の一度の失敗で、表示や書きかけの設定が消えないよう、最後に取れた様子を使う
  const overview = ref<LinkCheckOverview | null>(null);
  watch(
    data,
    (d) => {
      if (d) overview.value = d;
    },
    { immediate: true },
  );
  return { overview, error, refresh };
}

/** 記事の公開中の版にあるリンクの結果（記事の上の知らせと「鮮度」の欄で共有する）。 */
export function useEntryLinkChecks(workspaceId: string, entryId: string) {
  const api = useApi();
  return useFreshAsyncData(`entry-link-checks:${entryId}`, () =>
    api.get<{ links: LinkCheckResult[] }>(`/workspaces/${workspaceId}/entries/${entryId}/link-checks`).then((r) => r.links),
  );
}
