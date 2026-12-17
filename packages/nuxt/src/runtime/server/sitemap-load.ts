// サイトマップに載せる記事を配信APIから取る（サイトのサーバーの中だけ）。作ったファイルはキャッシュし、CMSのWebhookで消す（cache.ts）。
// ここは Nitro に依存しない（ビルドのときにも呼ぶ）。

import { cached } from "./cache.ts";
import { QueryError, type QueryTarget, fetchQuery } from "./fetch-query.ts";
import { type SitemapConfig, type YomiSitemapEntry, toSitemapFiles } from "./sitemap.ts";

/** 配信APIが1回に返す件数の上限。 */
const PAGE = 1000;

/** 公開中の記事をすべて取る。空の一覧が返るまで、最後の記事の ID を渡して続きを取る。 */
export async function loadSitemapEntries(target: QueryTarget, id: string, fetchImpl: typeof fetch = fetch): Promise<YomiSitemapEntry[]> {
  const out: YomiSitemapEntry[] = [];
  let limit = PAGE;
  let after: string | null = null;
  for (;;) {
    let page: YomiSitemapEntry[];
    try {
      const data = (await fetchQuery(target, id, { limit, after }, fetchImpl)) as { sitemap?: YomiSitemapEntry[] } | null;
      page = data?.sitemap ?? [];
    } catch (e) {
      // ロケールが多いと1,000件で応答の上限を超えるので、件数を減らして取り直す
      if (!(e instanceof QueryError) || e.code !== "response_too_large" || limit === 1) throw e;
      limit = Math.floor(limit / 2);
      continue;
    }
    const last = page.at(-1)?.entryId;
    if (last === undefined) return out;
    if (last === after) throw new QueryError(502, "the CMS returned the same sitemap page twice");
    out.push(...page);
    after = last;
  }
}

/** サイトマップのファイル。 */
export function loadSitemapFiles(target: QueryTarget, id: string, config: SitemapConfig): Promise<string[]> {
  return cached("sitemap", async () => toSitemapFiles(config, await loadSitemapEntries(target, id)));
}
