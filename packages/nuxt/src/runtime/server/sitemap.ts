// `/sitemap.xml` を組み立てる（05-urls-and-redirects.md「サイトマップ」、https://www.sitemaps.org/protocol.html）。
// 載せる記事は配信APIの `sitemap` が返すもの（その時点で公開中の記事だけ。INV-PUB-08）と、サイトの設定に書いたURL。
// 1つのファイルの上限（5万件・50MB）を超えたら `/sitemap-1.xml` からに分け、`/sitemap.xml` はその一覧にする。
// ここは Nitro に依存しない（テストで直接呼ぶ）。

import { escapeXml } from "./feed.ts";

/** 配信APIの `sitemap` の1件。 */
export interface YomiSitemapEntry {
  entryId: string;
  locale: string;
  url: string;
  lastModified: string;
  alternates: { locale: string; url: string }[];
}

/** nuxt.config の `yomi.sitemap`。 */
export interface SitemapOptions {
  /** CMSにないページのURL（例: `/`、`/about`）。パスか、siteUrl と同じオリジンのURL。 */
  urls?: string[];
}

/** モジュールが使う形に確かめた設定（runtimeConfig.yomi.sitemap）。 */
export interface SitemapConfig {
  /** サイトのオリジン（例: https://example.com）。 */
  siteOrigin: string;
  /** CMSにないページのURL（絶対URL）。 */
  urls: string[];
}

/** 1つのファイルの上限（サイトマップの仕様）。 */
export interface SitemapLimits {
  urls: number;
  bytes: number;
}
export const SITEMAP_LIMITS: SitemapLimits = { urls: 50_000, bytes: 50 * 1024 * 1024 };

export class SitemapConfigError extends Error {}

/** nuxt.config の `yomi.sitemap` を確かめて、使う形にする（ビルドのときに止める）。 */
export function checkSitemapConfig(raw: { urls?: unknown }, siteUrl: string): SitemapConfig {
  if (!siteUrl) throw new SitemapConfigError("yomi.sitemap: set yomi.siteUrl (the site's URL) to publish a sitemap");
  const siteOrigin = new URL(siteUrl).origin;
  const list = raw.urls ?? [];
  if (!Array.isArray(list)) throw new SitemapConfigError("yomi.sitemap.urls: must be a list of paths or URLs");
  const urls = list.map((value: unknown) => {
    const href = typeof value === "string" && /^(\/|https?:\/\/)/i.test(value) ? siteHref(value, siteOrigin) : null;
    if (!href) throw new SitemapConfigError(`yomi.sitemap.urls: use a path that starts with / or a URL of ${siteOrigin}, without #: ${String(value)}`);
    return href;
  });
  return { siteOrigin, urls };
}

/** サイトのオリジンの絶対URL（日本語などは符号化した形）。サイトの外のURLや、ページの中の場所（#）なら null。 */
function siteHref(url: string, siteOrigin: string): string | null {
  const parsed = URL.parse(url, siteOrigin);
  return parsed && parsed.origin === siteOrigin && !parsed.hash ? parsed.href : null;
}

/** 他のロケールへのリンク。翻訳は別のドメインに置けるので、オリジンは問わない。 */
function alternateLink({ locale, url }: { locale: string; url: string }): string {
  const parsed = URL.parse(url);
  if (!parsed || !/^https?:$/.test(parsed.protocol)) return "";
  return `<xhtml:link rel="alternate" hreflang="${escapeXml(locale)}" href="${escapeXml(parsed.href)}"/>`;
}

/** 記事1件の `<url>`。他のロケールへのリンクには、仕様に従って自身も並べる。 */
function entryElement(entry: YomiSitemapEntry, href: string): string {
  const lastmod = Number.isNaN(Date.parse(entry.lastModified)) ? "" : `<lastmod>${escapeXml(entry.lastModified)}</lastmod>`;
  const links = entry.alternates.length > 0 ? [{ locale: entry.locale, url: href }, ...entry.alternates].map(alternateLink).join("") : "";
  return `<url><loc>${escapeXml(href)}</loc>${lastmod}${links}</url>`;
}

const XML = '<?xml version="1.0" encoding="UTF-8"?>';
const URLSET_OPEN = `${XML}\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">\n`;
const URLSET_CLOSE = "</urlset>\n";

/**
 * サイトマップのファイル（番号の順）。サイトと別のオリジンの記事は、そのサイトの担当なので載せない。
 * 1つに収まれば1件だけ。空でも1件は返す。
 */
export function toSitemapFiles(config: SitemapConfig, entries: YomiSitemapEntry[], limits: SitemapLimits = SITEMAP_LIMITS): string[] {
  const elements = new Map<string, string>();
  for (const url of config.urls) elements.set(url, `<url><loc>${escapeXml(url)}</loc></url>`);
  // 設定のURLがCMSの記事と同じなら、最終更新日のある記事のほうを使う
  for (const entry of entries) {
    const href = siteHref(entry.url, config.siteOrigin);
    if (href) elements.set(href, entryElement(entry, href));
  }
  const encoder = new TextEncoder();
  const frame = encoder.encode(URLSET_OPEN + URLSET_CLOSE).length;
  const files: string[][] = [[]];
  let bytes = frame;
  for (const element of elements.values()) {
    const size = encoder.encode(element).length + 1;
    const current = files[files.length - 1]!;
    if (current.length > 0 && (current.length >= limits.urls || bytes + size > limits.bytes)) {
      files.push([element]);
      bytes = frame + size;
    } else {
      current.push(element);
      bytes += size;
    }
  }
  return files.map((list) => `${URLSET_OPEN}${list.map((e) => `${e}\n`).join("")}${URLSET_CLOSE}`);
}

/** 分けたファイルのパス（1から数える）。 */
const sitemapPartPath = (number: number): string => `/sitemap-${number}.xml`;

/** 分けたファイルの一覧（`<sitemapindex>`）。`baseURL` はサイトの `app.baseURL`。 */
function toSitemapIndex(config: SitemapConfig, count: number, baseURL: string): string {
  const base = config.siteOrigin + baseURL.replace(/\/+$/, "");
  const parts = Array.from({ length: count }, (_, i) => `<sitemap><loc>${escapeXml(base + sitemapPartPath(i + 1))}</loc></sitemap>\n`);
  return `${XML}\n<sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${parts.join("")}</sitemapindex>\n`;
}

const SITEMAP_PATH = /^\/sitemap(?:-([1-9][0-9]{0,4}))?\.xml$/;

/** サイトマップのパスか（分けたファイルの番号は、あるかどうかをまだ確かめていない）。 */
export const isSitemapPath = (path: string): boolean => SITEMAP_PATH.test(path);

/** パスに返す中身。ない番号なら null。 */
export function sitemapBody(config: SitemapConfig, files: string[], path: string, baseURL = "/"): string | null {
  const match = SITEMAP_PATH.exec(path);
  if (!match) return null;
  if (match[1] === undefined) return files.length === 1 ? files[0]! : toSitemapIndex(config, files.length, baseURL);
  return files.length === 1 ? null : (files[Number(match[1]) - 1] ?? null);
}

/** 返すすべてのパスと中身（`nuxt generate` で書き出すもの）。 */
export function sitemapOutputs(config: SitemapConfig, files: string[], baseURL = "/"): Map<string, string> {
  const parts = files.length > 1 ? files.map((_, i) => sitemapPartPath(i + 1)) : [];
  return new Map(["/sitemap.xml", ...parts].map((path) => [path, sitemapBody(config, files, path, baseURL) ?? ""]));
}
