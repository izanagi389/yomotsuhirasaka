// サイトのサーバーのルート `<routePrefix>/<クエリの名前>?v=<変数のJSON>`。
// ブラウザでの画面の移動のときも、ここを通して取る（ブラウザから配信APIを直接呼ばせない。原則1）。
// 呼べるのは、ビルドのときに登録したサイトのクエリと、訂正の一覧だけ（検索や回答などのモジュールのクエリは呼べない）。
// プレビュー中（プレビュー用のクッキーがあるとき）は、トークンを付けて取り、応答をキャッシュさせない。
// 訪問者ごとの回数を制限する（`queryRateLimit.ipHeader` を設定したとき。ブラウザからの呼び出しだけを数え、ページを描くときのサーバーの中からの呼び出しは数えない）。
// トークンが切れていたら、クッキーを消して公開中の内容を返す。

import { createError, defineEventHandler, getQuery, getRequestHeaders, getRouterParam, setResponseHeader } from "h3";
import { useRuntimeConfig } from "nitropack/runtime";
// ビルドのときに作る、クエリの名前 → 登録したID の対応（モジュールが Nitro の仮想モジュールとして渡す）
import queries from "#yomi/queries";

import { QueryError, fetchQuery, parseVariables } from "./fetch-query.ts";
import { isModuleOnlyQuery } from "./names.ts";
import { clearPreviewCookie, previewTokenOf } from "./preview-cookie.ts";
import { RateLimiter, queryVisitor } from "./search-core.ts";

let limiter: RateLimiter | null = null;

export default defineEventHandler(async (event) => {
  const name = getRouterParam(event, "name") ?? "";
  // 検索や回答などのモジュールのクエリは、専用のルートだけから呼ぶ（回数の制限を迂回させない）
  const id = Object.hasOwn(queries, name) && !isModuleOnlyQuery(name) ? queries[name] : undefined;
  if (!id) throw createError({ statusCode: 404, statusMessage: "Unknown query" });
  const config = useRuntimeConfig(event) as unknown as {
    yomi: { url: string; workspaceId: string; readKey: string; query: { perMinute: number; ipHeader: string } };
  };
  if (!config.yomi.readKey) throw createError({ statusCode: 500, statusMessage: "The CMS read key is not configured" });
  // `getRequestIP` は、ページを描くときの呼び出しにも引き継がれた値を返しうるので、接続そのもののアドレスを見る
  const visitor = queryVisitor(getRequestHeaders(event), event.node.req.socket?.remoteAddress, config.yomi.query.ipHeader);
  limiter ??= new RateLimiter(config.yomi.query.perMinute);
  if (visitor !== null && !limiter.take(visitor)) {
    setResponseHeader(event, "Cache-Control", "no-store");
    throw createError({ statusCode: 429, statusMessage: "Too Many Requests" });
  }
  try {
    const variables = parseVariables(getQuery(event)["v"]);
    const previewToken = previewTokenOf(event);
    if (!previewToken) return await fetchQuery(config.yomi, id, variables);
    setResponseHeader(event, "Cache-Control", "private, no-store");
    try {
      return await fetchQuery({ ...config.yomi, previewToken }, id, variables);
    } catch (e) {
      if (!(e instanceof QueryError) || e.code !== "invalid_preview_token") throw e;
      clearPreviewCookie(event);
      return await fetchQuery(config.yomi, id, variables);
    }
  } catch (e) {
    if (e instanceof QueryError) throw createError({ statusCode: e.status, statusMessage: e.message });
    throw e;
  }
});
