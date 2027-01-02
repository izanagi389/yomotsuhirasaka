<!-- source-sha256: 584c1250ed7487972756ea135b9987be1efbbfb6df9de9831a8010492eb2ea83 -->
# Integrating with the API only

With frameworks other than Nuxt (Next.js, Astro, Vue or React sites built with Vite, and so on), you connect to the CMS using only its HTTP API, without an integration package. This chapter describes the exchange in terms of HTTP, and gives short examples for each framework. If you use Nuxt, the [Nuxt module](nuxt-module.md) handles everything in this chapter.

**Only your site's server (or build) calls the delivery API and the answer API. Do not let browsers call them directly.** That would hand the keys to the browser, and would let visitors use up the CMS's rate limits and budgets directly. Turn the data you want to show in the browser into HTML or JSON at build time, or relay it through your own server.

The example code uses the content type `post` of the bundled sample template `blog` (with the title `title`, the slug `slug`, the body `body` and so on).

## Overview

| When | Where | What to do | Key to use |
|---|---|---|---|
| On build | The build in CI | Register queries | For registering (`register`) |
| On build, or on a visit | The build, your site's server | Run the registered queries | For reading (`read`) |
| When an editor opens a preview | Your site's server | Verify the preview token and get the draft | For reading |
| When an entry changes | Your site's server | Receive the webhook and clear your site's cache | The signing secret of the webhook |
| When a visitor asks a question | Your site's server | Relay the answer with SSE | For answers (`answer`) |

For how to issue keys, see [Building your first site](getting-started.md#4-issue-delivery-api-keys). The example code reads the following environment variables.

| Environment variable | Where to put it | Description |
|---|---|---|
| `YOMI_URL` | The build, your site's server | The URL of the CMS (for example, `https://yomi.example.com`) |
| `YOMI_WORKSPACE_ID` | The build, your site's server | The workspace ID |
| `YOMI_REGISTER_KEY` | Only the build | The key for registering |
| `YOMI_READ_KEY` | The build (SSG), your site's server | The key for reading |
| `YOMI_WEBHOOK_SECRET` | Your site's server | The signing secret of the webhook. During a rotation, write both the old and new secrets, separated by a comma |
| `YOMI_ANSWER_KEY` | Your site's server | The key for answers (only if you use answers) |

Do not put any of these values in settings that go into the browser bundle (such as names that start with `NEXT_PUBLIC_`, `PUBLIC_` or `VITE_`).

## Registering queries

In production, the delivery API runs only registered queries. Put each query in its own file, `yomi/queries/<name>.graphql`, and register them before the build.

```graphql
# yomi/queries/postBySlug.graphql
query ($slug: String!, $locale: String!) {
  postBySlug(slug: $slug, locale: $locale) {
    id slug title summary url publishedAt bodyHtml
    thumbnail { url width height alt decorative }
  }
}
```

```graphql
# yomi/queries/postList.graphql
query ($locale: String!, $offset: Int) {
  postList(locale: $locale, limit: 50, offset: $offset) { slug title url publishedAt }
}
```

To register a query, send `{ "query": "…" }` to `POST /ws/{workspace ID}/graphql/queries`. The `id` in the response is the ID you use to run it. The ID is the SHA-256 of the query text, so the same text always gets the same ID, no matter how many times you register it.

```js
// scripts/yomi-register.mjs (run it before the build, for example: "prebuild": "node scripts/yomi-register.mjs")
import { readFileSync, readdirSync, writeFileSync } from "node:fs";

const dir = "yomi/queries";
const ids = {};
for (const file of readdirSync(dir).filter((f) => f.endsWith(".graphql"))) {
  const res = await fetch(`${process.env.YOMI_URL}/ws/${process.env.YOMI_WORKSPACE_ID}/graphql/queries`, {
    method: "POST",
    headers: { Authorization: `Bearer ${process.env.YOMI_REGISTER_KEY}`, "Content-Type": "application/json" },
    body: JSON.stringify({ query: readFileSync(`${dir}/${file}`, "utf8") }),
    redirect: "error",
  });
  if (!res.ok) throw new Error(`cannot register ${file}: HTTP ${res.status}`);
  ids[file.replace(/\.graphql$/, "")] = (await res.json()).id;
}
writeFileSync("yomi/queries.json", `${JSON.stringify(ids, null, 2)}\n`);
```

- Queries that exceed the depth or complexity limits, and queries that use fields that are not in the template, are refused when registering ([Limits of the delivery API](delivery-api.md#limits)).
- For SSR sites too, register queries when you build or deploy, not on every visit.

## Running queries

Run a registered query with `GET /ws/{workspace ID}/graphql?id=…&variables=…` (`variables` is a JSON string). The response is GraphQL's `{ "data": …, "errors": [ … ] }`. Use the following function only on your site's server and in the build.

```js
// yomi.mjs (use it only on your site's server and in the build. Do not put it in the browser bundle)
import ids from "./yomi/queries.json" with { type: "json" };

/** Runs a registered query and returns its data. Pass previewToken only for previews. */
export async function yomiQuery(name, variables = {}, { previewToken } = {}) {
  const url = new URL(`${process.env.YOMI_URL}/ws/${process.env.YOMI_WORKSPACE_ID}/graphql`);
  url.searchParams.set("id", ids[name]);
  url.searchParams.set("variables", JSON.stringify(variables));
  const res = await fetch(url, {
    headers: {
      Authorization: `Bearer ${process.env.YOMI_READ_KEY}`,
      ...(previewToken ? { "X-Yomi-Preview-Token": previewToken } : {}),
    },
    ...(previewToken ? { cache: "no-store" } : {}),
    redirect: "error",
    signal: AbortSignal.timeout(15_000),
  });
  const body = await res.json().catch(() => null);
  if (!res.ok || body?.errors?.length) throw new Error(`the CMS refused the query ${name} (HTTP ${res.status})`);
  return body.data;
}
```

- Send the key only in the `Authorization` header. A request with a key in the URL is refused (`credential_in_url`).
- Entries that are unpublished or deleted are not returned (`null` for a single entry). Return 404 on your site.
- A list does not return more entries at once than `listLimit` of the content type. If you need all of them, move `offset` forward. Keep `limit` in the query no larger than `listLimit` (the example code treats a result with fewer entries than `limit` as the end).
- Beyond a rate limit, 429 and `Retry-After` are returned. **With SSR, always cache on your site** ([About caching](getting-started.md#about-caching)).

If you want types, you can create types for the results of your queries from the SDL written out with [`yomi schema sdl`](templates-and-cli.md#writing-out-the-delivery-apis-sdl) and a tool of your choice (such as GraphQL Code Generator). In production, the delivery API does not answer introspection, so use this command to create the SDL.

## Rendering bodies

You can get a body (`richtext`) field in three forms. If the field is named `body`, they are as follows.

| Field | Form | Good for |
|---|---|---|
| `bodyHtml` | HTML with structure only | Rendering as it is |
| `body` | Tiptap JSON | Rendering each part yourself |
| `bodyMarkdown` | Markdown | Passing to other services, turning the full text into another form |

`bodyHtml` is the HTML that the CMS created at the time of publication.

- The elements are `p`, `h2` to `h6`, `ul`, `ol`, `li`, `blockquote`, `pre`, `code`, `strong`, `em`, `a`, `img`, `hr`, `br` and so on. **They have no classes or styles** (except `class="language-…"` on code blocks, and anything added by the conversion functions of custom nodes). Decide the look with your site's CSS.
- All text is already escaped, and the URLs of links have been checked against the rules of the CMS (http, https and so on). Links have `rel="noopener noreferrer"`.
- Image URLs are the media URLs at the time of delivery. Images other than GIFs also have `srcset` (smaller WebP versions) and `sizes`. If the media file was deleted, `src` is empty.
- Headings have the fixed anchor ID given by the CMS in `id`. Names that start with `_` and the name `teleports` are used by Nuxt and other frameworks, so they are never used as an `id`. If you render the JSON yourself, do not use these names as an `id` either.
- Embeds (videos and so on) become links to the original URL (`<p><a href="…">…</a></p>`). If you want an iframe, use the JSON and render it yourself.
- A custom node in the template becomes the result of its function for converting to HTML (`toHtml`) if there is one. Otherwise, it becomes `<div data-node="name of the node">` (`<span>` for inline nodes) with the text of the Markdown version inside. You can find it by the `data-node` mark and replace it.

Insert `bodyHtml` with the feature of your framework for inserting HTML as it is (`dangerouslySetInnerHTML`, `set:html`, `v-html` and so on). **You may do this only with the `bodyHtml` that you received from the delivery API.** Do not mix in visitors' input or other strings. If you render from the JSON yourself, escape every string and check the URLs of links.

## Preview

When an editor presses "Preview" in the admin UI, the browser opens `<origin of the site><preview path>?token=<preview token>`. A workspace admin sets the origin and the path in "Sites allowed to show previews" and "Preview path on the site" under "Administration" → "Settings" (for example, `https://example.com` and `/preview`).

Your site's server handles it as follows.

1. Send a request to `GET /ws/{workspace ID}/preview` with the key for reading and `X-Yomi-Preview-Token: <token>`, and verify the token. If it is valid, 200 is returned with `{ "entryId": "…", "url": "…" | null, "expiresAt": "…" }`.
2. Put the token in an HttpOnly cookie, and redirect to the path of the entry's URL. **Do not leave the token in the URL.**
3. While the cookie is there, add `X-Yomi-Preview-Token` when you get entries. Only the entry for that token is returned as a draft (only for queries that get one entry).
4. **Do not put preview responses in your site's cache or in a CDN** (`Cache-Control: private, no-store`).

```js
// preview.mjs: GET /preview?token=… (standard Web Request and Response. Call it from a route of your framework)
export async function startPreview(request) {
  const token = new URL(request.url).searchParams.get("token") ?? "";
  const res = await fetch(`${process.env.YOMI_URL}/ws/${process.env.YOMI_WORKSPACE_ID}/preview`, {
    headers: { Authorization: `Bearer ${process.env.YOMI_READ_KEY}`, "X-Yomi-Preview-Token": token },
    redirect: "error",
  });
  if (!res.ok) return new Response("This preview link is not valid.", { status: 401, headers: { "Cache-Control": "no-store" } });
  const { url, expiresAt } = await res.json();
  const maxAge = Math.min(600, Math.max(0, Math.floor((Date.parse(expiresAt) - Date.now()) / 1000)));
  const target = url ? new URL(url) : null;
  const path = target ? `${target.pathname}${target.search}` : "/";
  return new Response(null, {
    status: 302,
    headers: {
      Location: path.startsWith("//") ? "/" : path, // Never redirect to another host
      "Set-Cookie": `yomi_preview=${token}; Max-Age=${maxAge}; Path=/; HttpOnly; Secure; SameSite=None; Partitioned`,
      "Cache-Control": "no-store",
      "Referrer-Policy": "no-referrer",
    },
  });
}
```

- Only a token that has been verified with the CMS goes into the cookie.
- The live preview in the admin UI opens your site in an iframe. This is why the cookie has `SameSite=None` and `Partitioned`. In browsers that do not support this, ask editors to open the preview in a separate tab.
- Also provide a route for leaving the preview (which deletes the cookie).
- Only the Nuxt module can reload the iframe automatically on each edit. With other frameworks, the editor reloads the page.

## Clearing the cache with a webhook

You are told by webhook when an entry is published, updated, unpublished, deleted and so on. For how to verify the signature, and for the function `verifyWebhook` that you can use as it is, see [Receiving webhooks and the signature format](webhooks.md). After verifying it, clear your site's cache and return 2xx right away.

| Type of site | What to do when you receive it |
|---|---|
| SSG | Call the build hook of your hosting service (a deploy hook or similar) to rebuild the site |
| ISR | Have the affected pages regenerated (`revalidatePath` in Next.js) |
| SSR with a server cache | Clear the server's cache and the CDN's cache |

The webhook does not include the contents of the body. If you need them, fetch them from the delivery API after receiving it.

## Relaying answers

Your site's server receives chatbot answers and relays them with SSE. The rules are in ["Relaying it yourself" in Answer API](answer-api.md#relaying-it-yourself). In particular, follow these.

- Do not select `cached` in the query (do not pass it to visitors).
- Do not pass on the CMS's error messages. Pass only the code.
- Pass an identifier for each visitor (a hash of the IP address) in `visitorId`, and limit the number of requests on your site too.
- Refuse requests that are not JSON, and requests from pages on other origins.
- Do not cache the response.

Register the `answerStream` query of the answer API (`AskStream` in [Answer API](answer-api.md#how-to-call-it)) as `yomi/queries/askStream.graphql`. Send `{ "id": "…", "variables": { … } }` to `POST /ws/{workspace ID}/graphql` of the CMS with `Accept: text/event-stream`. In the SSE that is returned, the `data` of each `event: next` is a GraphQL response, and `event: complete` comes last.

```js
// POST /api/answer (the body is { "question": "…", "locale": "en" }). Limit the requests of each visitor yourself before calling this
import { createHmac } from "node:crypto";
import ids from "./yomi/queries.json" with { type: "json" };

export async function relayAnswer(request, visitorIp) {
  // Refuse calls from pages on other sites
  const site = request.headers.get("sec-fetch-site");
  const isJson = request.headers.get("content-type")?.split(";")[0].trim().toLowerCase() === "application/json";
  if (!isJson || (site !== null && site !== "same-origin")) {
    return Response.json({ code: "ANSWER_FAILED" }, { status: isJson ? 403 : 415, headers: { "Cache-Control": "no-store" } });
  }
  const { question, locale } = await request.json();
  const visitor = createHmac("sha256", process.env.YOMI_ANSWER_KEY).update(visitorIp).digest("hex");
  const res = await fetch(`${process.env.YOMI_URL}/ws/${process.env.YOMI_WORKSPACE_ID}/graphql`, {
    method: "POST",
    headers: { Authorization: `Bearer ${process.env.YOMI_ANSWER_KEY}`, Accept: "text/event-stream", "Content-Type": "application/json" },
    body: JSON.stringify({ id: ids.askStream, variables: { q: String(question), locale: String(locale), visitor } }),
    redirect: "error",
    signal: request.signal,
  });
  if (!res.ok || !res.headers.get("content-type")?.startsWith("text/event-stream")) {
    const status = res.status === 429 ? 429 : 502;
    return Response.json({ code: status === 429 ? "RATE_LIMITED" : "ANSWER_FAILED" }, { status, headers: { "Cache-Control": "no-store" } });
  }
  let rest = "";
  const events = new TransformStream({
    transform(chunk, out) {
      const blocks = (rest + chunk).split("\n\n");
      rest = blocks.pop();
      for (const block of blocks) {
        const lines = block.split("\n");
        if (!lines.includes("event: next")) continue;
        const { data, errors } = JSON.parse(lines.filter((l) => l.startsWith("data:")).map((l) => l.slice(5)).join("\n"));
        // For errors, pass only the code. Otherwise, pass the contents of answerStream as they are (tell them apart with __typename)
        const event = errors?.length ? { error: errors[0].extensions?.code ?? "ANSWER_FAILED" } : data?.answerStream;
        if (event) out.enqueue(`data: ${JSON.stringify(event)}\n\n`);
      }
    },
  });
  const body = res.body.pipeThrough(new TextDecoderStream()).pipeThrough(events).pipeThrough(new TextEncoderStream());
  return new Response(body, { headers: { "Content-Type": "text/event-stream; charset=utf-8", "Cache-Control": "no-store" } });
}
```

The browser calls `/api/answer` on your own site with `fetch` (with `Content-Type: application/json`), and reads the stream. The text of the answer is Markdown, so **always escape it before displaying it.** When `YomiAnswerFinal` arrives, replace the text so far with its text.

## Building a sitemap

To build `sitemap.xml`, get the published entries with [`sitemap`](delivery-api.md#sitemap) of the delivery API, and create the file on your site.

```graphql
# yomi/queries/sitemap.graphql
query ($after: ID) {
  sitemap(after: $after) { entryId locale url lastModified alternates { locale url } }
}
```

```js
// sitemap.mjs (use it only on your site's server and in the build)
import { yomiQuery } from "./yomi.mjs";

const escapeXml = (s) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const href = (url) => escapeXml(new URL(url).href); // Encodes non-ASCII characters

/** The contents of sitemap.xml. pages has the URLs of pages that are not in the CMS, such as the home page. */
export async function sitemapXml(pages = []) {
  const entries = [];
  for (let after = null; ; after = entries.at(-1).entryId) {
    const { sitemap } = await yomiQuery("sitemap", { after });
    if (sitemap.length === 0) break;
    entries.push(...sitemap);
  }
  const urls = pages.map((url) => `<url><loc>${href(url)}</loc></url>`);
  for (const entry of entries) {
    // The hreflang links include the entry itself
    const links = entry.alternates.length > 0 ? [entry, ...entry.alternates] : [];
    const hreflang = links.map((l) => `<xhtml:link rel="alternate" hreflang="${escapeXml(l.locale)}" href="${href(l.url)}"/>`);
    urls.push(`<url><loc>${href(entry.url)}</loc><lastmod>${entry.lastModified}</lastmod>${hreflang.join("")}</url>`);
  }
  return `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">
${urls.join("\n")}
</urlset>
`;
}
```

- **Do not build it on every visit. Cache it, or write it out at build time.** When an entry changes, rebuild it after receiving the webhook. Until you rebuild it, entries that are no longer published stay in it.
- One file can have up to 50,000 URLs and be up to 50 MB. For a larger site, split it into several files and list them with `<sitemapindex>` ([the sitemap specification](https://www.sitemaps.org/protocol.html)).
- If the URLs of your entries are on several domains, build one sitemap for each domain, with only the entries on that domain.

For where to put it in each framework, see the examples for [Next.js](#nextjs-app-router) and [Astro](#astro). With other frameworks, write it to the folder for static files (usually `public/`) before the build, for example with `writeFileSync("public/sitemap.xml", await sitemapXml([…]))`.

## Examples for each framework

The examples below use `yomi.mjs` (`yomiQuery`) and `startPreview` from above. Read the environment variables in the way your framework requires.

### Next.js (App Router)

Get the data in server components. Use ISR for pages, and have them regenerated by the webhook.

```tsx
// app/[locale]/blog/[slug]/page.tsx
import { cookies, draftMode } from "next/headers";
import { notFound } from "next/navigation";
import { yomiQuery } from "@/yomi.mjs";

export const revalidate = 300; // Regenerate every 5 minutes (the webhook also regenerates it)

// Needed even if empty. Without it there is no ISR, and the page is rendered on every visit. Pages are created when first opened
export function generateStaticParams() {
  return [];
}

export default async function Page({ params }: { params: Promise<{ locale: string; slug: string }> }) {
  const { locale, slug } = await params;
  const previewToken = (await draftMode()).isEnabled ? (await cookies()).get("yomi_preview")?.value : undefined;
  const { postBySlug: post } = await yomiQuery("postBySlug", { slug, locale }, { previewToken });
  if (!post) notFound();
  return (
    <article>
      <h1>{post.title}</h1>
      <div dangerouslySetInnerHTML={{ __html: post.bodyHtml }} />
    </article>
  );
}
```

```ts
// app/preview/route.ts (preview. Turns on Draft Mode in Next.js, then goes to the entry)
import { draftMode } from "next/headers";
import { startPreview } from "@/preview.mjs";

export async function GET(request: Request) {
  const res = await startPreview(request);
  if (res.status === 302) (await draftMode()).enable();
  return res;
}
```

```ts
// app/api/yomi-webhook/route.ts
import { revalidatePath } from "next/cache";
import { verifyWebhook } from "@/verify-webhook.mjs"; // The function in "Receiving webhooks"

export async function POST(request: Request) {
  const raw = Buffer.from(await request.arrayBuffer());
  const id = verifyWebhook(request.headers.get("webhook-signature") ?? "", raw, (process.env.YOMI_WEBHOOK_SECRET ?? "").split(",").filter(Boolean));
  if (!id) return new Response(null, { status: 401 });
  revalidatePath("/", "layout"); // Have all pages regenerated
  return new Response(null, { status: 204 });
}
```

```ts
// app/sitemap.xml/route.ts
import { sitemapXml } from "@/sitemap.mjs";

export const revalidate = 300; // Regenerate every 5 minutes

export async function GET() {
  return new Response(await sitemapXml(["https://example.com/"]), { headers: { "Content-Type": "application/xml" } });
}
```

- If your site has Cache Components turned on in Next.js, it is an error for `generateStaticParams` to return an empty array. Return at least one real entry.
- If you add `import "server-only"` at the top of `yomi.mjs` and similar files, the build stops when they are imported from a client component by mistake.
- Before using `verifyWebhook`, add a step that refuses a repeat of the same event (the same `id`). Regenerating pages has the same result no matter how often you do it, so it is left out of this example.

### Astro

Get the data at build time, for a static site (SSG).

```astro
---
// src/pages/[locale]/blog/[slug].astro
import { yomiQuery } from "../../../../yomi.mjs";

export async function getStaticPaths() {
  const paths = [];
  for (const locale of ["ja", "en"]) {
    for (let offset = 0; ; offset += 50) {
      const { postList } = await yomiQuery("postList", { locale, offset });
      paths.push(...postList.map((p) => ({ params: { locale, slug: p.slug } })));
      if (postList.length < 50) break;
    }
  }
  return paths;
}

const { locale, slug } = Astro.params;
const { postBySlug: post } = await yomiQuery("postBySlug", { slug, locale });
---
<article>
  <h1>{post.title}</h1>
  <Fragment set:html={post.bodyHtml} />
</article>
```

```ts
// src/pages/sitemap.xml.ts (writes /sitemap.xml at build time)
import { sitemapXml } from "../../sitemap.mjs";

export async function GET() {
  return new Response(await sitemapXml(["https://example.com/"]), { headers: { "Content-Type": "application/xml" } });
}
```

- When an entry changes, call the build hook from the server that receives the webhook (or from a feature of your hosting service) to rebuild the site.
- Preview needs a server for your site. Add an adapter, and render only the preview page and route on each visit (`export const prerender = false`).
- If you add more pages that are rendered on each visit, cache them in a CDN or on the server.

### Nuxt

Use the [official Nuxt module](nuxt-module.md). It handles registering and running queries, rendering bodies, preview, the endpoint for webhooks, and relaying answers. You do not need to build these yourself.

```ts
// nuxt.config.ts
export default defineNuxtConfig({
  modules: ["@yomotsuhirasaka/nuxt"],
  yomi: { url: "https://yomi.example.com", workspaceId: "<workspace ID>" },
});
```

### Vue and React (Vite)

Do not call the delivery API directly from an app that runs in the browser (SPA). Use one of the following two ways.

#### Getting the data at build time

Before the build, get the entries and write them to JSON, and have the app load that JSON. You do not need a server for your site. When an entry changes, call the build hook from the webhook to rebuild the site.

```js
// scripts/fetch-posts.mjs
// "build": "node scripts/yomi-register.mjs && node scripts/fetch-posts.mjs && vite build"
import { mkdirSync, writeFileSync } from "node:fs";
import { yomiQuery } from "../yomi.mjs";

const posts = [];
for (let offset = 0; ; offset += 50) {
  const { postList } = await yomiQuery("postList", { locale: "ja", offset });
  for (const { slug } of postList) {
    const { postBySlug: post } = await yomiQuery("postBySlug", { slug, locale: "ja" });
    if (post) posts.push(post);
  }
  if (postList.length < 50) break;
}
mkdirSync("src/content", { recursive: true });
writeFileSync("src/content/posts.ja.json", JSON.stringify(posts));
```

```vue
<!-- Vue: src/components/PostPage.vue -->
<script setup lang="ts">
import posts from "../content/posts.ja.json";

const props = defineProps<{ slug: string }>();
const post = posts.find((p) => p.slug === props.slug);
</script>

<template>
  <article v-if="post">
    <h1>{{ post.title }}</h1>
    <div v-html="post.bodyHtml" />
  </article>
</template>
```

```tsx
// React: src/PostPage.tsx
import posts from "./content/posts.ja.json";

export function PostPage({ slug }: { slug: string }) {
  const post = posts.find((p) => p.slug === slug);
  if (!post) return null;
  return (
    <article>
      <h1>{post.title}</h1>
      <div dangerouslySetInnerHTML={{ __html: post.bodyHtml }} />
    </article>
  );
}
```

#### Relaying through your own server

The app calls only your own server, and that server calls the delivery API.

```js
// server.mjs (your site's server. node server.mjs)
import { createServer } from "node:http";
import { yomiQuery } from "./yomi.mjs";

const cache = new Map(); // slug → { at, post }. Kept for only 5 minutes

createServer(async (req, res) => {
  const slug = /^\/api\/posts\/([a-z0-9-]{1,200})$/.exec(new URL(req.url, "http://localhost").pathname)?.[1];
  if (req.method !== "GET" || !slug) return res.writeHead(404).end();
  try {
    let hit = cache.get(slug);
    if (!hit || Date.now() - hit.at > 300_000) {
      hit = { at: Date.now(), post: (await yomiQuery("postBySlug", { slug, locale: "ja" })).postBySlug };
      if (hit.post) cache.set(slug, hit);
    }
    if (!hit.post) return res.writeHead(404).end();
    res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify(hit.post));
  } catch {
    res.writeHead(502).end();
  }
}).listen(3000);
```

```vue
<!-- Vue -->
<script setup lang="ts">
import { ref, watchEffect } from "vue";

const props = defineProps<{ slug: string }>();
const post = ref<{ title: string; bodyHtml: string } | null>(null);
watchEffect(async () => {
  const res = await fetch(`/api/posts/${encodeURIComponent(props.slug)}`);
  post.value = res.ok ? await res.json() : null;
});
</script>

<template>
  <article v-if="post">
    <h1>{{ post.title }}</h1>
    <div v-html="post.bodyHtml" />
  </article>
</template>
```

```tsx
// React
import { useEffect, useState } from "react";

export function PostPage({ slug }: { slug: string }) {
  const [post, setPost] = useState<{ title: string; bodyHtml: string } | null>(null);
  useEffect(() => {
    fetch(`/api/posts/${encodeURIComponent(slug)}`).then(async (res) => setPost(res.ok ? await res.json() : null));
  }, [slug]);
  if (!post) return null;
  return (
    <article>
      <h1>{post.title}</h1>
      <div dangerouslySetInnerHTML={{ __html: post.bodyHtml }} />
    </article>
  );
}
```

- The relay route must only **run a fixed query with variables in a fixed form**. Do not build a route that takes any query ID and variables from the browser and passes them to the delivery API (a relay that lets anything through).
- The cache in this example is only in the memory of the process. In production, use the cache of your server framework or a CDN, and clear it when you receive the webhook.
- The same server also handles preview (with `startPreview` above, and code that passes the token in the cookie to `yomiQuery`).
- The contents of the entry are not in the initial HTML. If you want search engines and social media cards (OGP) to show your entries, get the data at build time, or use a framework that renders on the server, such as Next.js, Astro or Nuxt.
