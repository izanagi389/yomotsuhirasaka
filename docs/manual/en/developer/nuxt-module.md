<!-- source-sha256: 85b37712936b971e9673a7f0226a5079435c32f3f0c4403ed9058e4a039985df -->
# Nuxt module

This is the official Nuxt module (`@yomotsuhirasaka/nuxt`). It handles fetching from the delivery API, rendering bodies, redirects, the webhook endpoint, the list and feeds of corrections, notices about deleted anchors, materials for AI, the sitemap, previews, site search, and relaying chatbot answers.

## Installation

It is not published on npm. Install the two files that you [built from source](getting-started.md#1-build-the-cli-and-the-modules-from-source) into your site. You need Nuxt 4.7.1 or later.

```bash
npm install ../yomi-packages/yomotsuhirasaka-preview-1.0.0.tgz ../yomi-packages/yomotsuhirasaka-nuxt-1.0.0.tgz
```

If you keep the files in your site's repository, CI builds can use the same ones. **When you update, replace them with the same version as the server.**

## Configuration

```ts
// nuxt.config.ts
export default defineNuxtConfig({
  modules: ["@yomotsuhirasaka/nuxt"],
  yomi: {
    url: "https://yomi.example.com",
    workspaceId: "<workspace ID>",
    // queriesDir: "yomi/queries", routePrefix: "/_yomi/q"
    siteUrl: "https://example.com", // For redirects, materials for AI and the sitemap
    // webhookRoute: "/_yomi/webhook"
    // For the list and feeds of corrections (the keys are locales)
    corrections: { feeds: { en: { path: "/corrections", title: "Corrections", link: "https://example.com/" } } },
    // To publish materials for AI (needs siteUrl)
    ai: { locales: { en: { title: "Example blog", description: "Technical articles" } }, robotsTxt: {} },
    // To publish a sitemap (needs siteUrl). urls are pages that are not in the CMS
    sitemap: { urls: ["/", "/about"] },
  },
});
```

| Environment variable | When | Description |
|---|---|---|
| `YOMI_REGISTER_KEY` | At build time and during development (`nuxt dev`) | API key for registering queries (the `register` scope) |
| `NUXT_YOMI_READ_KEY` | When your site's server runs (at build time for SSG) | API key for reading (the `read` scope). It goes into the private configuration |
| `NUXT_YOMI_WEBHOOK_SECRET` | When your site's server runs | The signing secret of the CMS webhook. During a rotation, write both the old and new ones, separated by a comma. It goes into the private configuration |
| `NUXT_YOMI_ANSWER_KEY` | When your site's server runs | API key for answers (the `answer` scope, when `answer` is configured). Answers cost money, so keep this key only on your site's server. It goes into the private configuration |

### Queries

Write one query per file in `yomi/queries/<name>.graphql`. They are registered with the delivery API on every build (in production, the delivery API accepts only registered queries), and you call them by name.

```vue
<script setup lang="ts">
const { data } = await useYomiQuery<{ postBySlug: Post | null }>("postBySlug", { slug: route.params.slug, locale: "en" });
</script>
```

- A route on your site's server (`/_yomi/q/<name>`) does the fetching, and calls the delivery API from there. **The API key is never passed to the browser** (this is so that browsers never call the delivery API directly).
- The module uses the following names, so you cannot use them for your site's queries, whatever your settings (the build stops): `yomiRedirects`, `yomiCorrections`, `yomiAiCatalog`, `yomiAiMarkdown`, `yomiAiOptOuts`, `yomiSitemap`, `yomiSearch`, `yomiAnswer`.
- This route limits the number of requests of each visitor (`queryRateLimit` below). **It works only when you set `ipHeader`, so always set it in production.** If it is empty, the build log shows a warning.
- Only registered queries can be called. Variables are a JSON object, with a size limit.
- With SSG, the result from build time (the payload) is used. With SSR, your site's server fetches on every request. Your site is responsible for caching ([About caching](getting-started.md#about-caching)).
- If a value that looks like a key or token is in the public configuration (`runtimeConfig.public`), the build stops.

```ts
// nuxt.config.ts
yomi: { queryRateLimit: { perMinute: 300, ipHeader: "cf-connecting-ip" } }
```

| Setting | Description |
|---|---|
| `queryRateLimit.ipHeader` | The header to read the visitor's IP address from. Write only a header that is added by the CDN or reverse proxy directly in front of your site (for `x-forwarded-for`, the rightmost value is used). It is empty by default, and there is no limit |
| `queryRateLimit.perMinute` | Requests per minute for each visitor IP address (a /64 for IPv6. 300 by default). Beyond it, the response is 429 |

- Only requests that come to this route from browsers count (such as fetching when moving between pages). Queries made while a page is rendered on the server do not count, so limit the number of page requests at the CDN or reverse proxy in front.
- If the value of the header is not the visitor's (for example, there are two proxies and it is the address of the first one), or the header does not arrive (for example, its name is misspelled), many visitors share one limit, and moving between pages may fail with 429. Check the value after you set it.
- The count is kept only in the memory of your site's server (per process). It does not work in serverless or edge environments where the source address of the connection is not available, so use the rate limiting of that environment.

### Rendering bodies

```vue
<YomiBody :doc="post.body" :components="{ embed: MyEmbed, image: MyImage, 'mark:link': MyLink }" />
```

- It renders the body (Tiptap JSON) as plain semantic HTML (`p`, `h2`, `ul`, `strong`, `a`, `img` and so on). It adds no classes or styles. Your site decides the look.
- It does not use `v-html`, and all text is rendered as text. The URLs of links and images are also checked before rendering.
- Headings get the fixed anchor ID assigned by the CMS as their `id`. Names that start with `_` and the name `teleports` are used by Nuxt and other frameworks, so they are never used as an `id`. If you replace headings with `components`, do not use these names as an `id` either.
- An embed is a link to the original URL by default. Your site decides whether to use an iframe (depending on its CSP and so on). To use one, replace the component through `components`.
- A replacement component receives `node` (`mark` for marks), and the children go into the default slot.

### Redirects (when `siteUrl` is set)

The CMS keeps a change history whenever the URL of an entry changes, and the delivery API returns a list of redirects (chains are already resolved, and URLs of deleted entries are 410). This module redirects the URLs in that list that have the same origin as `siteUrl`.

- At build time (if `NUXT_YOMI_READ_KEY` is set), it adds the 301s to `routeRules`. It does not overwrite `routeRules` that your site has written itself.
- A middleware on your site's server returns the 301s and 410s. This also covers changes made after the build. The list is cached on the server (5 minutes) and cleared when a CMS webhook arrives.
- CMS redirects are not applied to your site's own fixed pages (those in `pages/` without parameters, such as `/contact`) or to this module's routes (the webhook, preview, search, answers, feeds, `/llms.txt`, `/sitemap.xml` and so on). This is so that a page your site already has is not taken over by a 301 to an entry, for example through an old URL from an import. Pages with parameters (such as `/blog/[slug]`) and server routes (those in `server/`) are not protected, so make sure they do not overlap with the URLs of CMS entries.
- Static hosting (without a server) cannot return 410. Redirect settings for hosting services are not written out at present.
- The module registers the query for the list of redirects.

### Endpoint for webhooks from the CMS

Register `https://<site>/_yomi/webhook` as a destination for CMS webhooks (an entry being published, updated, unpublished or deleted, a URL changing and so on), and set the secret you are shown in `NUXT_YOMI_WEBHOOK_SECRET`.

- It verifies the [signature](webhooks.md#signature-format), and does not accept messages whose time is more than 5 minutes off or replays of the same event.
- When a message is verified, the module clears the caches it keeps on your site's server (the list of redirects and so on). It does not use the contents of the message.
- If you do not set the secret, the endpoint returns 404.
- If your site's server runs as several processes, only the cache of the process that received the webhook is cleared. The others fetch again within 5 minutes.

### List and feeds of corrections (when `corrections` is set)

This shows the corrections of entries published with "Publish as correction", newest first (normal updates and records of verification are not included). The delivery API does not return the previous text or the diff either.

```vue
<!-- pages/corrections.vue (your site creates the page) -->
<script setup lang="ts">
const { data } = await useYomiCorrections({ locale: "en", limit: 20, offset: 0 });
</script>

<template>
  <YomiCorrections :items="data?.corrections" />
</template>
```

- `<YomiCorrections>` renders the date (`time`, YYYY-MM-DD in UTC), a link to the entry and the note (`p`) in an `ol`/`li` without classes or styles. You can replace how each item is rendered with the slot `#item="{ item }"` (`item.sections` has the anchor IDs of the affected sections).
- A correction without a note gets the workspace's fallback text ("Text when there is no note"). If there is no fallback text for that locale, it is `null`.
- With `corrections: {}` (no feeds), you can still use the composable and the component for the list. The module registers the query for the list of corrections.

For each locale in `feeds`, the feeds are returned at `<path>.xml` (RSS 2.0) and `<path>.json` (JSON Feed 1.1).

| Setting | Description |
|---|---|
| `path` | The path (without an extension. `/corrections` gives `/corrections.xml` and `/corrections.json`) |
| `title` | The name of the feed |
| `link` | The URL of your site |
| `description` | The description of the feed (`title` if omitted) |
| `limit` | How many items to include (1–100, 50 by default) |

- A route on your site's server returns them, and what it fetches from the delivery API is cached (5 minutes, cleared when a CMS webhook arrives).
- With `nuxt generate`, they are written out as files at build time (this needs `NUXT_YOMI_READ_KEY` at build time).
- The ID of an item is "entry ID@time of the correction". In the JSON Feed, the affected sections are in the extension `_corrections.sections`.

### Notices about deleted anchors

If the `#anchor` of an old link belongs to a section that has disappeared, through a correction for example, this tells the reader. Add `deletedAnchors` to the entry's query, and put the component on the entry's page.

```graphql
postBySlug(slug: $slug, locale: $locale) { title body deletedAnchors { anchor deletedAt description } }
```

```vue
<YomiDeletedAnchorNotice :anchors="post.deletedAnchors" />
<!-- Pass the text for when there is no note (for example, when a normal update removed the section) -->
<YomiDeletedAnchorNotice :anchors="post.deletedAnchors" v-slot="{ anchor }">{{ anchor.description ?? "This section has been deleted" }}</YomiDeletedAnchorNotice>
```

- The part after `#` never reaches the server, so the comparison is done in the browser (when the page is shown, and when the `#` changes). It uses the list that your site's server fetched with the entry, and the browser does not call the delivery API.
- Nothing is output when rendering on the server. When it is shown, it is an `<aside role="status">` without classes or styles.
- If there is neither a note nor a slot, nothing is shown.

### Materials for AI (when `ai` is set)

This puts the materials that the CMS creates (Markdown versions of entries, the catalog, and the entries opted out of AI training) on your site's domain. Which entries are included is decided by the CMS schema (`aiMarkdown` of the content type) and by "Include in materials for external AI" on the entry.

- `<entry URL>.md`: the Markdown version of the entry (for example, `/ja/blog/hello` → `/ja/blog/hello.md`. A trailing `/` is removed). Only entries with the same origin as `siteUrl` are covered. Paths that are not in the catalog are left to your site. Up to 20,000 entries of the catalog are read per locale. Entries beyond that have no `.md` and are not in `/llms.txt`.
- `/llms.txt`: links to the Markdown versions of entries, for each locale in `locales`. The name and description at the top are those of the first locale.
- `/robots.txt` (when `robotsTxt` is set): lists the entries opted out of AI training, and their Markdown versions, as `Disallow` for training crawlers. The module returns the whole robots.txt, so the build stops if there is a `public/robots.txt`. Write your site's own lines in `extra`.

| Setting | Description |
|---|---|
| `locales` | Locale → `{ title, description }` (written in llms.txt) |
| `markdown` | Whether to return `.md` (true by default) |
| `llmsTxt` | Whether to return `/llms.txt` (true by default). It consists of links to the `.md` files, so if you set `markdown` to false, set this to false too |
| `robotsTxt` | `{ addCrawlers, removeCrawlers, extra }`. The default crawlers are `DEFAULT_AI_TRAINING_CRAWLERS` (GPTBot, Google-Extended, CCBot, ClaudeBot, anthropic-ai, Applebot-Extended, meta-externalagent, Bytespider). Crawlers for search and citation are not included |

- Server routes return them, and what they fetch from the delivery API is cached (5 minutes, cleared when a CMS webhook arrives).
- With `nuxt generate`, `llms.txt`, `robots.txt` and the `.md` of entries are written out as files at build time (all of them need `NUXT_YOMI_READ_KEY` at build time).
- When `robots.txt` has a group for a training crawler, that crawler no longer reads the `User-agent: *` group. If you want the `*` rules in `extra` to apply to training crawlers too, also write a group for those crawlers in `extra`.

Add a meta tag to the pages of entries opted out of AI training. Add `aiTrainingOptOut` to the entry's query, and call `useYomiAiMeta` on the entry's page.

```vue
<script setup lang="ts">
const { data } = await useYomiQuery<{ postBySlug: Post | null }>("postBySlug", { slug, locale: "en" });
useYomiAiMeta(() => data.value?.postBySlug); // <meta name="robots" content="noai, noimageai">
</script>
```

These express your wishes to crawlers. They do not technically stop them.

### Sitemap (when `sitemap` is set)

This returns `/sitemap.xml`. It contains the entries published in the CMS (in all locales, from [`sitemap`](delivery-api.md#sitemap) in the delivery API) and the pages written in `urls`.

```ts
// nuxt.config.ts
yomi: { siteUrl: "https://example.com", sitemap: { urls: ["/", "/about"] } }
```

- In `urls`, write pages that are not in the CMS, such as the top page and fixed pages. Use a path starting with `/`, or a URL with the same origin as `siteUrl`. If your site uses `app.baseURL`, include it in the path. If there are no pages to add, use `sitemap: {}`.
- Entries have their last modification date (`lastmod`) and links to their translations in other locales (`hreflang`).
- **Only entries whose URL has the same origin as `siteUrl` are included.** If entries do not appear, check that the origin of the URLs in your template matches `siteUrl`.
- To leave out a content type, set `"sitemap": false` in the template.
- Beyond 50,000 URLs or 50 MB, it is split into `/sitemap-1.xml`, `/sitemap-2.xml` and so on, and `/sitemap.xml` becomes the list of them. You only need to register `/sitemap.xml` with search engines.
- Your site's server returns it, and what it builds is cached (5 minutes, cleared when a CMS webhook arrives).
- With `nuxt generate`, it is written out as files at build time (this needs `NUXT_YOMI_READ_KEY` at build time). **Entries that are no longer published stay in the files until you build again.** Trigger a new build from the CMS webhook.
- The build stops if there is a `public/sitemap.xml`. Do not use this together with another module that creates a sitemap.
- To give the location of the sitemap in `robots.txt`, add the line `Sitemap: https://example.com/sitemap.xml` (if the module creates your `robots.txt`, write it in `ai.robotsTxt.extra`).

### Site search (when `search` is set)

This uses the CMS search (a combination of vector search and keyword search) through a route on your site's server (`/_yomi/search` by default). The browser does not call the delivery API. It needs your site's server, so it cannot be used with `nuxt generate` (the build stops).

```ts
// nuxt.config.ts
yomi: { search: { rateLimit: { perMinute: 30, ipHeader: "cf-connecting-ip" } } }
```

```vue
<!-- Using the component (your site decides the look and passes all the text) -->
<YomiSearchBox label="Search this site" locale="en">
  <template #loading>Searching…</template>
  <template #empty>Nothing was found.</template>
  <template #rateLimited>Please wait a while and try again.</template>
</YomiSearchBox>
```

```vue
<!-- Rendering it yourself -->
<script setup lang="ts">
const { text, result, status } = useYomiSearch({ locale: "en", mode: "HYBRID", first: 10 });
</script>

<template>
  <input v-model="text" type="search" aria-label="Search this site" />
  <ol v-if="result">
    <li v-for="hit in result.hits" :key="hit.entryId">
      <a :href="hit.anchor ? `${hit.url}#${hit.anchor}` : hit.url">{{ hit.breadcrumb.join(" › ") || hit.url }}</a>
      <p><template v-for="(s, i) in yomiHighlight(hit.excerpt, hit.matches)" :key="i"><mark v-if="s.match">{{ s.text }}</mark><template v-else>{{ s.text }}</template></template></p>
    </li>
  </ol>
</template>
```

| Setting | Description |
|---|---|
| `route` | The route on your site's server (`/_yomi/search` by default). It is a `POST` with the JSON body `{ "q": "…", "locale": "ja", "mode": "KEYWORD", "first": 10 }` (`mode` and `first` are optional). It cannot be called with GET, so that search terms are not put in the URL (and left in proxies and access logs) |
| `rateLimit.perMinute` | Searches per minute for each visitor IP address (a /64 for IPv6. 30 by default). Beyond it, the response is 429 |
| `rateLimit.ipHeader` | The header to read the visitor's IP address from (for example, `cf-connecting-ip`, `x-forwarded-for`). It is empty by default, and the source address of the connection is used |

- The rate limit exists because the CMS is called as visitors type, and vector search also uses the workspace's budget (the part for embeddings of visitors' search terms). It is counted only in the memory of your site's server (per process).
- Behind a CDN or a reverse proxy, everyone has the same source address, so all visitors share one limit. Set `ipHeader` to the name of the header that the proxy in front adds (for `x-forwarded-for`, the rightmost value is used). Do not use a header that visitors can forge. If it is empty in a production build, there is a warning in the build log.
- The route refuses requests whose `Content-Type` is not `application/json` (415), and requests that the browser marks as sent from another origin (a `Sec-Fetch-Site` other than `same-origin`. 403). This is so that pages on other sites cannot use up a visitor's limit or the budget. `useYomiSearch` and `<YomiSearchBox>` work as they are.
- A search term can have up to 500 characters. With an empty search term, the CMS is not called and an empty result is returned. The result of the same search is remembered on the server for 60 seconds, and cleared when a CMS webhook arrives. Responses have `Cache-Control: private, no-store`.
- `locale` in `useYomiSearch` is required (each site decides its locale differently, so the module does not guess). The default is `HYBRID` with 10 results (50 at most). It searches after typing has stopped (300 milliseconds by default), and an older result never overwrites the result of a later search. `status` is `idle`, `loading`, `done`, `error` or `rateLimited`.
- `<YomiSearchBox>` renders a labeled search field and an `<ol>` of results inside `<search>`. It has no classes, styles or fixed text. States are rendered only through slots (`loading`, `empty`, `budgetExhausted`, `keywordDisabled`, `rateLimited`, `error`). You can replace each result with `#hit="{ hit, href, segments }"`. By default, a result is a link with the breadcrumb (or the URL if there is none) and an excerpt with the matches in `<mark>`.
- `breadcrumb` in a result contains the entry's title only when the title field is searchable. If `vectorSearch` is `BUDGET_EXHAUSTED`, the budget for visitors' embeddings has run out (only keyword search results are returned). If `keywordSearch` is `DISABLED`, the CMS does not have the extension for Japanese full-text search.
- The module registers the search query. Except for the list of corrections, the queries that the module registers cannot be called from the general route (`routePrefix`).

### Chatbot answers (when `answer` is set)

See [Answer API](answer-api.md#using-it-with-the-nuxt-module).

### Preview (when `preview` is set)

Editors can check a draft on the real site from the admin UI.

```ts
// nuxt.config.ts
yomi: { preview: {} } // The default route is /_yomi/preview
```

- `<route>?token=<preview token>` checks the token with the CMS, exchanges it for an HttpOnly cookie, and redirects to the entry's page. The token does not stay in the URL.
- After that, the query routes fetch with the token in the cookie, and **only the entry in question** is returned as a draft. `<route>/exit` clears the cookie and leaves the preview.
- Inside the iframe in the admin UI, the page fetches again when the CMS tells it to reload (live preview). Only messages from the origin of the CMS admin UI (`yomi.url`) are accepted.
- Even for an SSG site, previews need your site's server.
- In the admin UI, under "Administration" → "Settings", set "Sites allowed to show previews" and "Preview path on the site" to your site's origin and the route. Without these settings, previews cannot be opened.

### Related entries

To get related entries, just add `relatedEntries` to the entry's query (no module setting is needed). The CMS leaves out unpublished and deleted entries when it returns them.

```graphql
postBySlug(slug: $slug, locale: $locale) { title body relatedEntries(first: 5) { id url title pinned } }
```

- Only entries of the same content type and locale are returned. Entries pinned by editors come first.
- The CMS sends the webhook `entries.related_changed` for entries whose list has changed, for example after the daily batch calculation. This module does not remember related entries, so its endpoint only clears the caches, as for other events. If your site caches pages (ISR and so on), use this message to rebuild the pages of the entries concerned.
