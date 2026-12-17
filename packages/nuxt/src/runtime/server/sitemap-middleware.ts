// サイトのサーバーのミドルウェア: `/sitemap.xml` と、分けたときの `/sitemap-<番号>.xml` を返す（05-urls-and-redirects.md「サイトマップ」）。
// 分けたファイルがいくつになるかは記事の数で変わるので、決まったルートではなくミドルウェアで受ける。ない番号はサイトの処理に任せる。
// CMSに届かないときは古いもの（なければ 502）を返す。

import { createError, defineEventHandler, setResponseHeader } from "h3";
import { useRuntimeConfig } from "nitropack/runtime";
import queries from "#yomi/queries";

import { QueryError, type QueryTarget } from "./fetch-query.ts";
import { SITEMAP_QUERY } from "./names.ts";
import { type SitemapConfig, isSitemapPath, sitemapBody } from "./sitemap.ts";
import { loadSitemapFiles } from "./sitemap-load.ts";

export default defineEventHandler(async (event) => {
  if (event.method !== "GET" && event.method !== "HEAD") return;
  // `app.baseURL` を除いたパス
  const path = event.path.split("?")[0] ?? "";
  if (!isSitemapPath(path)) return;
  const config = useRuntimeConfig(event) as unknown as { app: { baseURL: string }; yomi: QueryTarget & { sitemap: SitemapConfig | null } };
  const id = Object.hasOwn(queries, SITEMAP_QUERY) ? queries[SITEMAP_QUERY] : undefined;
  if (!config.yomi.sitemap || !id) return;
  if (!config.yomi.readKey) throw createError({ statusCode: 500, statusMessage: "The CMS read key is not configured" });
  let files: string[];
  try {
    files = await loadSitemapFiles(config.yomi, id, config.yomi.sitemap);
  } catch (e) {
    if (e instanceof QueryError) throw createError({ statusCode: e.status, statusMessage: e.message });
    throw e;
  }
  const body = sitemapBody(config.yomi.sitemap, files, path, config.app.baseURL);
  if (body === null) return;
  setResponseHeader(event, "Content-Type", "application/xml; charset=utf-8");
  return body;
});
