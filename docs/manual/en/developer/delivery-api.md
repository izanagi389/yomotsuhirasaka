<!-- source-sha256: bb5c32f33428f232f834ae66a03f8140e5eaa9a737dd410bef41b4559f661084 -->
# Delivery API

This is a GraphQL API. Call it from your site's server. **Do not let browsers call it directly.** There are no public keys.

If you use Nuxt, the [Nuxt module](nuxt-module.md) handles what this chapter describes. For how to use the API with other frameworks, see [Integrating with the API only](api-only.md).

## Endpoints

| Method | Path | Description | Key permission |
|---|---|---|---|
| POST | `/ws/{workspace ID}/graphql/queries` | Register a query (`{ "query": "…" }`). The response is 201 with `{ "id": "…" }` | `register` |
| GET | `/ws/{workspace ID}/graphql?id=…&variables=…` | Run a registered query | `read` |
| POST | `/ws/{workspace ID}/graphql` | The same (`{ "id": "…", "variables": { } }`). Answers and search are available only with POST | `read` (`answer` for answers) |
| GET | `/ws/{workspace ID}/preview` | Verify a preview token | `read` |

- Keys are accepted only in `Authorization: Bearer <key>`. A request with a key in the URL is refused (`credential_in_url`). Revoke any key that you have sent this way.
- The request is refused if the workspace in the URL is not the workspace of the key (404 `not_found`).
- In production, **only registered queries** (persisted queries) are run. Introspection and sending several queries in one batch are not available.
- Register queries when you build or deploy your site (for SSR sites too, on deploy and not on every visit).

## How names are decided

The content type `blog_post` gives the following names.

| Kind | Name |
|---|---|
| Type | `BlogPost` |
| One entry | `blogPost(id: ID!, locale: String)` |
| One entry by slug | `blogPostBySlug(slug: String!, locale: String!)` |
| List | `blogPostList(locale: String!, limit: Int, offset: Int, where: BlogPostWhere, orderBy: BlogPostOrderBy)` |
| Each item of a group (field `faq`) | `BlogPostFaqItem` |

Template fields keep their names as they are. If a template clashes with names that the CMS decides, the deploy is stopped.

## What each field type returns

| Type | GraphQL type |
|---|---|
| `text`, `slug` | `String` |
| `number` | `Int` with `integer: true`, otherwise `Float` |
| `boolean` | `Boolean` |
| `date` | `String` (`YYYY-MM-DD`) |
| `datetime` | `String` (`YYYY-MM-DDTHH:MM:SSZ` in UTC) |
| `select` | `String` (`[String!]!` with `multiple: true`). The value is the `value` in `options`, and the label is not returned. Keep the text to display on your site |
| `reference` | The type of the referenced entry (a list of it with `multiple: true`) |
| `image` | See "Images" below |
| `group` | A list of the item type. Each item has `id` (a fixed ID) and the fields inside the group (for example, `faq { id question answer }`) |
| `richtext` | `JSON` (the Tiptap structure). Fields named with `Html` and `Markdown` added to the field name (for example, `bodyHtml` and `bodyMarkdown`) return the converted versions ([Rendering bodies](api-only.md#rendering-bodies)) |

Show dates and times in the time zone of your site's visitors.

## Fields the CMS adds to entry types

| Field | Description |
|---|---|
| `id`, `locale`, `url` | The entry's ID, locale and public URL |
| `publishedAt`, `firstPublishedAt` | When the current version and the first version were published |
| `translationGroupId`, `alternates` | The translation group, and the entries in other locales |
| `corrections`, `deletedAnchors` | The history of corrections, and deleted sections |
| `lastVerifiedAt`, `reviewDueAt`, `reviewExpired` | Freshness |
| `aiMarkdown`, `readingTime`, `aiTrainingOptOut` | Materials for AI |
| `relatedEntries(first: Int)` | Related entries. `first` is 5 by default and 10 at most. They are calculated when there are `searchable` fields and the entry's embeddings have been created |
| `versionSignature` | The signature of the published version ([`YomiVersionSignature`](#yomiversionsignature)). It is `null` for previews, for versions whose body was erased, and for versions that are not signed yet. For how to verify it, see [Signatures on published versions](signing.md) |

If you render the JSON of a body (`richtext`) yourself, **escape every string and check the URLs of links.**

**Image** fields (`image`) are returned as [`YomiImage`](#yomiimage) (for example, `thumbnail { url width height alt decorative }`). The value is `null` if the media file has been deleted. Render images whose `decorative` is `true` with `alt=""`. Your site creates share buttons and OGP tags (`og:image` and so on) from this value and the title, summary and URL.

## Types of values the CMS decides

These are the types that the CMS decides, returned by fields of entry types and by root fields. They have the same shape whatever your template is. `!` in a type means that it is never `null`. The types of the answer API are in [Answer API](answer-api.md#returned-types).

The CMS tests compare the tables here with the schema.

### `YomiImage`

The value of an image field.

| Field | Type | Description |
|---|---|---|
| `url` | `String!` | The URL of the image. If you pass `width` (one of the server's list of conversion widths), it is the URL of a smaller image. If you also pass `format: WEBP`, it is the URL of a WebP image. The image never becomes larger than the original. A `width` that is not in the list, or `format` without `width`, is an error |
| `widths` | `[Int!]!` | The conversion widths that do not exceed the width of the original image (smallest first). Use it to build `srcset` |
| `width` | `Int!` | Width (pixels) |
| `height` | `Int!` | Height (pixels) |
| `alt` | `String` | Alternative text |
| `decorative` | `Boolean!` | Whether the image is decorative. If `true`, render it with `alt=""` |

### `YomiImageFormat`

The format of the converted image, passed to `format` of `url` in `YomiImage`.

| Value | Description |
|---|---|
| `ORIGINAL` | The same format as the original image (default) |
| `WEBP` | WebP |

### `YomiAlternate`

A published entry in another locale of the same translation group (`alternates` of an entry).

| Field | Type | Description |
|---|---|---|
| `id` | `ID!` | Entry ID |
| `locale` | `String!` | Locale |
| `url` | `String!` | Public URL |

### `YomiCorrection`

A version published as a correction (`corrections` of an entry, oldest first).

| Field | Type | Description |
|---|---|---|
| `correctedAt` | `String!` | When it was published as a correction |
| `description` | `String` | The correction note |
| `sections` | `[String!]!` | The anchor IDs of the corrected sections |

### `YomiDeletedAnchor`

An anchor ID that is no longer in the current version (`deletedAnchors` of an entry). Use it to tell visitors who come from an old link that the section is gone.

| Field | Type | Description |
|---|---|---|
| `anchor` | `String!` | Anchor ID |
| `deletedAt` | `String!` | When it was removed |
| `description` | `String` | The correction note, if it was removed by a correction |

### `YomiCorrectionFeedItem`

One item of the corrections feed for the whole site (`corrections` at the root, newest first).

| Field | Type | Description |
|---|---|---|
| `entryId` | `ID!` | Entry ID |
| `contentType` | `String!` | Name of the content type |
| `url` | `String!` | Public URL |
| `title` | `String` | Title (only for content types with `titleField`) |
| `correctedAt` | `String!` | When it was published as a correction |
| `description` | `String` | The correction note |
| `sections` | `[String!]!` | The anchor IDs of the corrected sections |

### `YomiAiCatalogItem`

One item of the catalog for AI (`aiCatalog` at the root, most recently updated first).

| Field | Type | Description |
|---|---|---|
| `entryId` | `ID!` | Entry ID |
| `contentType` | `String!` | Name of the content type |
| `url` | `String!` | Public URL |
| `title` | `String` | Title |
| `locale` | `String!` | Locale |
| `updatedAt` | `String!` | When the current version was published |

### `YomiSitemapEntry`

One item of the list for building a sitemap (`sitemap` at the root).

| Field | Type | Description |
|---|---|---|
| `entryId` | `ID!` | Entry ID. Pass it to `after` to get the next part |
| `contentType` | `String!` | Name of the content type |
| `locale` | `String!` | Locale |
| `url` | `String!` | Public URL |
| `lastModified` | `String!` | When the current version was published (including "Publish as correction". "Record as verified" does not change it) |
| `alternates` | `[YomiAlternate!]!` | The published translations of the same entry in other locales |

### `YomiSigningKey`

A public key for verifying the signatures of published versions (`signingKeys` at the root). The same list is also returned at `/.well-known/yomi-signing-keys/<workspace ID>`.

| Field | Type | Description |
|---|---|---|
| `keyId` | `ID!` | Key ID (the same as `keyId` in the signature) |
| `algorithm` | `String!` | Signature algorithm (`Ed25519`) |
| `publicKey` | `String!` | Public key (the raw 32 bytes in Base64) |
| `createdAt` | `String!` | When the key was created |
| `retiredAt` | `String` | When the key was retired. `null` for the key in use |

### `YomiVersionSignature`

The signature made at the time of publication (`versionSignature` of an entry). It shows only that the content is the same as when the CMS published it, not that the content is correct. For what is signed and how to verify it, see [Signatures on published versions](signing.md).

| Field | Type | Description |
|---|---|---|
| `keyId` | `ID!` | ID of the key that signed it |
| `value` | `String!` | The Ed25519 signature of `content` (UTF-8) (64 bytes in Base64) |
| `content` | `String!` | The exact JSON string that was signed. Compare the values in it with the values that were returned |

### `YomiRedirect`

One redirect (`redirects` at the root).

| Field | Type | Description |
|---|---|---|
| `from` | `String!` | Old public URL |
| `to` | `String` | Current public URL. `null` if the entry was deleted |
| `status` | `Int!` | HTTP status to return (`301`, or `410` if the entry was deleted) |

### `YomiSearchResult`

The result of a site search (`search` at the root).

| Field | Type | Description |
|---|---|---|
| `hits` | `[YomiSearchHit!]!` | The entries found. There is one hit per entry, in order from the best match |
| `vectorSearch` | `YomiSearchAvailability!` | Whether search by meaning could be done |
| `keywordSearch` | `YomiSearchAvailability!` | Whether keyword search is available |

### `YomiSearchHit`

The best-matching section of one entry found by the search.

| Field | Type | Description |
|---|---|---|
| `entryId` | `ID!` | Entry ID |
| `locale` | `String!` | Locale |
| `url` | `String` | Public URL (without an anchor). To link to the section, use `url#anchor` |
| `anchor` | `String` | Anchor ID of the section. `null` if the place has no anchor, such as body text before the first heading (link to `url` alone) |
| `breadcrumb` | `[String!]!` | The headings that lead to the section |
| `excerpt` | `String!` | Excerpt |
| `matches` | `[YomiSearchMatch!]!` | Where the excerpt matches the search words. Empty if it was found only by meaning |
| `score` | `Float!` | The value used for sorting. It can be compared only within the same response |

### `YomiSearchMatch`

A place in the excerpt that matches the search words. The position and length are counted in UTF-16 units, like JavaScript strings.

| Field | Type | Description |
|---|---|---|
| `start` | `Int!` | Start position |
| `length` | `Int!` | Length |

### `YomiSearchAvailability`

Whether a search method could be used.

| Value | Description |
|---|---|
| `AVAILABLE` | Available (for a method that `mode` did not select, this shows only whether it is configured) |
| `BUDGET_EXHAUSTED` | The embeddings budget for visitors has run out (only the results of keyword search are returned) |
| `DISABLED` | Not available (for search by meaning, embeddings are not configured. For keyword search, the server does not have the extension for Japanese full-text search) |

### `YomiSearchMode`

The search method, passed to `mode` of `search` at the root.

| Value | Description |
|---|---|
| `HYBRID` | Search by both meaning and keywords, and mix the results (default) |
| `VECTOR` | Search by meaning only |
| `KEYWORD` | Search by keywords only |

### `YomiRelatedEntry`

One related entry (`relatedEntries` of an entry). Related entries have the same content type and the same locale, and pinned entries come first.

| Field | Type | Description |
|---|---|---|
| `id` | `ID!` | Entry ID |
| `contentType` | `String!` | Name of the content type |
| `locale` | `String!` | Locale |
| `url` | `String!` | Public URL |
| `title` | `String` | Title |
| `pinned` | `Boolean!` | Whether an editor pinned the entry |
| `score` | `Float!` | The value used for sorting (`0` for a pinned entry that is not among the candidates) |

### `YomiSortDirection`

The sort direction, passed to `orderBy` of a list.

| Value | Description |
|---|---|
| `ASC` | Smallest or oldest first |
| `DESC` | Largest or newest first |

## Filtering and sorting lists

You can pass `where` (filter) and `orderBy` (sort) to a list. You do not need to write anything in the template. The following fields directly under the content type can be used automatically. Fields inside a group cannot be used.

| Type | Condition |
|---|---|
| `select` | `eq` (equal). `contains` with `multiple: true` |
| `boolean` | `eq` |
| `reference` | `eq` (the translation group ID of the referenced entry). `contains` with `multiple: true` |
| `number`, `date`, `datetime` | `gte` (greater than or equal) and `lte` (less than or equal). You can use just one of them |

```graphql
query ($category: String) {
  postList(locale: "ja", where: { category: { eq: $category }, rating: { gte: 4 } }, orderBy: { rating: DESC }) {
    title url rating
  }
}
```

- An entry must meet all the conditions (AND). You can use up to 5 conditions.
- You can sort by only one key. The keys are `number`, `date` and `datetime` fields and `publishedAt`, and the direction is `ASC` or `DESC`. Entries without a value come last in either direction. Without `orderBy`, entries are in order of first publication, newest first.
- The query is refused if it has too many conditions or keys, if it uses a field that is not available, or if the format of a value is wrong (a date that is not `YYYY-MM-DD`, a date and time without a time zone offset, and so on). Conditions written directly in the query are checked when it is registered, and conditions passed in variables are checked each time it runs.
- A condition whose value is `null`, or whose variable is not passed, is ignored. In the example above, if you do not pass `$category`, entries of all categories are returned.
- If you declare the variable for a condition as required (such as `String!` or `BlogPostWhere!`), you must pass a value every time you run the query. The format of `date` and `datetime` values is checked when the query runs, not when it is registered.
- Both the default and the maximum of `limit` are the content type's `listLimit`. A larger value is not an error. It is lowered to the maximum.
- Conditions apply to the values of the published version. You cannot filter by the values of drafts.
- A condition on a reference matches only if the referenced entry has a published entry in the same locale as the list (the same check as when references are returned).

## Root fields

| Field | Description |
|---|---|
| `redirects` | The list of redirects (`from`, `to`, `status`). Chains are already resolved, and deleted entries are 410 |
| `corrections(locale, limit, offset)` | The corrections feed for the whole site (up to 100 at once) |
| `aiCatalog(locale, limit, offset)` | The catalog for AI (up to 1,000 at once) |
| `aiMarkdownByUrl(url)` | The Markdown version of an entry, by its public URL |
| `aiTrainingOptOuts` | The URLs of entries opted out of AI training |
| `sitemap(limit, after)` | The list of published entries (in all locales) for building a [sitemap](#sitemap) |
| `signingKeys` | The list of public keys for verifying the signatures of published versions ([`YomiSigningKey`](#yomisigningkey). Includes retired keys, oldest first. See [Signatures on published versions](signing.md)) |
| `search(text, locale, mode, first)` | Site search. `mode` is `HYBRID` (default), `VECTOR` or `KEYWORD`, and `first` is 10 by default and 50 at most. `text` is up to 500 characters, and anything beyond that is cut off. It can be run only with POST, so that search words are not in the URL (and do not stay in proxies or access logs). GET returns `search_requires_post` |
| `answer`, `answerStream` | [Answer API](answer-api.md) |

For the values of `vectorSearch` and `keywordSearch` in the search response, see [`YomiSearchAvailability`](#yomisearchavailability). With `HYBRID` and `VECTOR`, if the embedding of the search words cannot be created, for example because the LLM endpoint is down, the whole search is an error (it does not fall back to keyword search).

Each time a response is returned, entries are checked against their current state, and entries that are unpublished, deleted or excluded are left out.

### Sitemap

The CMS does not create `sitemap.xml`. Get the URLs of published entries with `sitemap`, and create the file on your site. For Nuxt, the [official module](nuxt-module.md#sitemap-when-sitemap-is-set) creates it. For other frameworks, see [the example](api-only.md#building-a-sitemap).

```graphql
query Sitemap($after: ID) {
  sitemap(after: $after) {
    entryId
    url
    lastModified
    alternates { locale url }
  }
}
```

- One call returns up to 1,000 entries (you can lower this with `limit`). To get the next part, pass the `entryId` of the last entry to `after`, and repeat until an empty list is returned. Even if an entry is unpublished along the way, none of the remaining entries are missed or repeated.
- If you get `response_too_large` on a site with many locales or long URLs, use a smaller `limit`.
- The order is by entry ID, not newest first.
- `alternates` does not include the entry itself. When you write `hreflang` links, also add the entry's own `locale` and `url`.
- To leave out a content type, set `"sitemap": false` in the template ([Templates and the CLI](templates-and-cli.md)). There is no setting to leave out a single entry.
- Add the URLs of pages that are not in the CMS, such as the home page, on your site.

## Limits

| Item | Default |
|---|---|
| Query depth | 15 (refused when registering) |
| Query complexity (number of selected fields) | 500 (refused when registering) |
| Requests per key (for builds) | 600 per minute |
| Requests per key (for servers) | 6,000 per minute |
| Requests per workspace | 30,000 per minute |
| Response size | 5 MB |

The values are decided by the server settings in [`[delivery]`](../operator/config.md#delivery-api-delivery). There are also limits on the run time, the number of entries resolved, and the number of queries running at once. Beyond a rate limit, 429 and `Retry-After` are returned.

## Caching

By default, responses have `Cache-Control: private`. Cache them on your site ([About caching](getting-started.md#about-caching)).

If the server administrator turns on shared caches ([Shared caches](../operator/config.md#shared-caches)), `s-maxage` is added to responses for keys that have only the `read` scope. **Anyone who knows the URL can get a response that is in a CDN, without any check of the key.** Also, even if you unpublish an entry, the CMS cannot remove a response that is still in the CDN. Always clear the CDN cache with a webhook.

## Preview

If you send a preview token in the `X-Yomi-Preview-Token` header, in addition to a key for reading, only that entry is returned as a draft (only for queries that get one entry). The token does not work by itself. If the person who issued it can no longer edit entries (because their membership or role changed), the token stops working even before it expires (`invalid_preview_token`). The response has `Cache-Control: private, no-store`. **Do not put it in a shared cache or in your site's cache.**

## Errors

For errors at the entry point, see [Error codes](../reference/error-codes.md). Internal details (SQL, stack traces, internal names) are not returned.
