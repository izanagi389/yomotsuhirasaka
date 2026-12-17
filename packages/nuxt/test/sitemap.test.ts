import { describe, expect, it } from "vitest";

import { QueryError } from "../src/runtime/server/fetch-query.ts";
import { isModuleOnlyQuery } from "../src/runtime/server/names.ts";
import { SitemapConfigError, type YomiSitemapEntry, checkSitemapConfig, isSitemapPath, sitemapBody, sitemapOutputs, toSitemapFiles } from "../src/runtime/server/sitemap.ts";
import { loadSitemapEntries } from "../src/runtime/server/sitemap-load.ts";

const SITE = "https://example.com";
const config = checkSitemapConfig({}, SITE);
const entry = (path: string, over: Partial<YomiSitemapEntry> = {}): YomiSitemapEntry => ({
  entryId: `id-${path}`,
  locale: "ja",
  url: `${SITE}${path}`,
  lastModified: "2026-12-01T02:03:04Z",
  alternates: [],
  ...over,
});
const locs = (xml: string) => [...xml.matchAll(/<loc>(.*?)<\/loc>/g)].map((m) => m[1]);

describe("checkSitemapConfig", () => {
  it("パスと、サイトのURLを、絶対URLにそろえる", () => {
    expect(checkSitemapConfig({ urls: ["/", "/about", "https://example.com/会社"] }, `${SITE}/x`).urls).toEqual([
      "https://example.com/",
      "https://example.com/about",
      "https://example.com/%E4%BC%9A%E7%A4%BE",
    ]);
  });

  it("サイトのURLがない・サイトの外・# 付き・パスでない値は、ビルドで止める", () => {
    expect(() => checkSitemapConfig({}, "")).toThrow(SitemapConfigError);
    expect(() => checkSitemapConfig({ urls: "/about" }, SITE)).toThrow(SitemapConfigError);
    for (const bad of ["about", "//other.example/a", "https://other.example/", "javascript:alert(1)", "/a#b", "", 1, null]) {
      expect(() => checkSitemapConfig({ urls: [bad] }, SITE), String(bad)).toThrow(SitemapConfigError);
    }
  });
});

describe("toSitemapFiles", () => {
  it("URLと最終更新日を並べ、文字はエスケープし、日本語は符号化する", () => {
    const [xml, ...rest] = toSitemapFiles(config, [entry("/a?x=1&y='2'"), entry("/記事")]);
    expect(rest).toEqual([]);
    expect(xml).toContain("<url><loc>https://example.com/a?x=1&amp;y=%272%27</loc><lastmod>2026-12-01T02:03:04Z</lastmod></url>");
    expect(xml).toContain("<loc>https://example.com/%E8%A8%98%E4%BA%8B</loc>");
    expect(xml!.startsWith('<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"')).toBe(true);
  });

  it("他のロケールがあれば、自身も含めて hreflang を並べる（別のドメインの翻訳も）", () => {
    const [xml] = toSitemapFiles(config, [
      entry("/ja/a", { alternates: [{ locale: "en", url: "https://en.example.org/a" }, { locale: "fr", url: "javascript:alert(1)" }] }),
      entry("/ja/b"),
    ]);
    expect(xml).toContain(
      '<xhtml:link rel="alternate" hreflang="ja" href="https://example.com/ja/a"/><xhtml:link rel="alternate" hreflang="en" href="https://en.example.org/a"/></url>',
    );
    expect(xml).not.toContain("javascript:");
    expect(xml!.match(/hreflang="ja"/g)).toHaveLength(1);
  });

  it("別のオリジンの記事は載せない。読めない日時は書かない", () => {
    const [xml] = toSitemapFiles(config, [entry("", { url: "https://other.example/a" }), entry("/ok", { lastModified: "x" })]);
    expect(locs(xml!)).toEqual([`${SITE}/ok`]);
    expect(xml).not.toContain("<lastmod>");
  });

  it("設定のURLを足す。CMSの記事と同じURLは1回だけ（最終更新日のあるほう）", () => {
    const [xml] = toSitemapFiles(checkSitemapConfig({ urls: ["/", "/a"] }, SITE), [entry("/a"), entry("/b")]);
    expect(locs(xml!)).toEqual([`${SITE}/`, `${SITE}/a`, `${SITE}/b`]);
    expect(xml!.match(/<lastmod>/g)).toHaveLength(2);
  });

  it("件数か大きさの上限を超えたら分ける。抜けも重なりもない", () => {
    const entries = Array.from({ length: 5 }, (_, i) => entry(`/${i}`));
    const all = entries.map((e) => e.url);
    const byCount = toSitemapFiles(config, entries, { urls: 2, bytes: 1e6 });
    expect(byCount.map((f) => locs(f).length)).toEqual([2, 2, 1]);
    expect(byCount.flatMap(locs)).toEqual(all);
    const max = new TextEncoder().encode(toSitemapFiles(config, entries.slice(0, 2))[0]).length;
    const bySize = toSitemapFiles(config, entries, { urls: 100, bytes: max });
    expect(bySize.map((f) => locs(f).length)).toEqual([2, 2, 1]);
    expect(Math.max(...bySize.map((f) => new TextEncoder().encode(f).length))).toBeLessThanOrEqual(max);
    expect(toSitemapFiles(config, entries, { urls: 5, bytes: 1e6 })).toHaveLength(1);
  });
});

describe("sitemapBody", () => {
  it("1つに収まれば /sitemap.xml だけ。分けたら /sitemap.xml を一覧にする", () => {
    expect(sitemapBody(config, ["A"], "/sitemap.xml")).toBe("A");
    expect(sitemapBody(config, ["A"], "/sitemap-1.xml")).toBeNull();
    const files = ["A", "B"];
    expect(sitemapBody(config, files, "/sitemap-1.xml")).toBe("A");
    expect(sitemapBody(config, files, "/sitemap-2.xml")).toBe("B");
    expect(sitemapBody(config, files, "/sitemap-3.xml")).toBeNull();
    expect(locs(sitemapBody(config, files, "/sitemap.xml")!)).toEqual([`${SITE}/sitemap-1.xml`, `${SITE}/sitemap-2.xml`]);
    expect(locs(sitemapBody(config, files, "/sitemap.xml", "/blog/")!)[0]).toBe(`${SITE}/blog/sitemap-1.xml`);
  });

  it("書き出すファイルは、一覧に並ぶものと過不足がない", () => {
    expect([...sitemapOutputs(config, ["one"])]).toEqual([["/sitemap.xml", "one"]]);
    const outputs = sitemapOutputs(config, ["one", "two"], "/blog/");
    expect([...outputs.keys()]).toEqual(["/sitemap.xml", "/sitemap-1.xml", "/sitemap-2.xml"]);
    expect(locs(outputs.get("/sitemap.xml")!)).toEqual([`${SITE}/blog/sitemap-1.xml`, `${SITE}/blog/sitemap-2.xml`]);
    expect([outputs.get("/sitemap-1.xml"), outputs.get("/sitemap-2.xml")]).toEqual(["one", "two"]);
  });

  it("サイトマップのほかのパスは扱わない", () => {
    for (const path of ["/sitemap-0.xml", "/sitemap-01.xml", "/sitemap-x.xml", "/a/sitemap.xml", "/sitemap.xml/", "/sitemapxxml"]) expect(isSitemapPath(path), path).toBe(false);
  });
});

describe("loadSitemapEntries", () => {
  const target = { url: "https://yomi.example.com", workspaceId: "w", readKey: "k" };
  /** `reply(変数)` を返す配信API。 */
  const api = (reply: (v: { limit: number; after: string | null }) => [number, unknown]) => {
    const calls: { limit: number; after: string | null }[] = [];
    const fetchImpl = (async (u: URL) => {
      const v = JSON.parse(u.searchParams.get("variables")!) as { limit: number; after: string | null };
      calls.push(v);
      const [status, body] = reply(v);
      return new Response(JSON.stringify(body), { status });
    }) as unknown as typeof fetch;
    return { calls, fetchImpl };
  };
  const all = ["a", "b", "c", "d", "e"].map((id) => entry(`/${id}`, { entryId: id }));
  const after = (id: string | null, limit: number) => all.filter((e) => id === null || e.entryId > id).slice(0, limit);

  it("空の一覧が返るまで、最後の記事の ID を渡して続きを取る", async () => {
    const { calls, fetchImpl } = api((v) => [200, { data: { sitemap: after(v.after, 2) } }]);
    expect(await loadSitemapEntries(target, "q", fetchImpl)).toEqual(all);
    expect(calls.map((c) => c.after)).toEqual([null, "b", "d", "e"]);
  });

  it("応答が大きすぎれば、件数を減らして取り直す", async () => {
    const { calls, fetchImpl } = api((v) => (v.limit > 300 ? [422, { error: "response_too_large" }] : [200, { data: { sitemap: after(v.after, 3) } }]));
    expect(await loadSitemapEntries(target, "q", fetchImpl)).toEqual(all);
    expect(calls.map((c) => c.limit)).toEqual([1000, 500, 250, 250, 250]);
  });

  it("途中で失敗したら、欠けた一覧を返さずに失敗する。進まない一覧でも止まる", async () => {
    const broken = api((v) => (v.after ? [500, {}] : [200, { data: { sitemap: after(null, 2) } }]));
    await expect(loadSitemapEntries(target, "q", broken.fetchImpl)).rejects.toThrow(QueryError);
    const stuck = api(() => [200, { data: { sitemap: after(null, 2) } }]);
    await expect(loadSitemapEntries(target, "q", stuck.fetchImpl)).rejects.toThrow(QueryError);
  });

  it("汎用のルートからは呼べない", () => {
    expect(isModuleOnlyQuery("yomiSitemap")).toBe(true);
  });
});
