<!-- source-sha256: df459be65ee100e377d37db548819f9edd7f632c31c7379ab083cf20d99df781 -->
# Templates and the CLI

For how to install the CLI, see [Building your first site](getting-started.md#1-build-the-cli-and-the-modules-from-source).

## Commands

| Command | Description | Token |
|---|---|---|
| `yomi deploy <folder> --url <CMS URL>` | Deploy a template | Deploy scope |
| `yomi schema build <folder> [--out <file>]` | Only write out the manifest | Not needed |
| `yomi schema sdl <folder> [--out <file>]` | Write out the delivery API schema (GraphQL SDL) | Not needed |
| `yomi node scaffold <name> --template <folder> [--inline]` | Create a scaffold for a custom node | Not needed |
| `yomi import <folder> --url <CMS URL> --workspace <ID> --redirects <output>` | Import an existing blog | Read and write scopes |
| `yomi verify --url <CMS URL> --workspace <ID> --query <query ID>` | Verify the signatures of published versions ([Signatures on published versions](signing.md#yomi-verify)) | A delivery API key for reading (`YOMI_READ_KEY`) |
| `yomi verify --file <response> --keys <list of public keys> --workspace <ID>` | Verify the signatures of a saved response | Not needed |

Pass the token in the environment variable `YOMI_TOKEN` (if it were an argument, it would show up in process lists). Issue tokens in the admin UI under "Account" → "Personal tokens".

Exit codes: 0 success, 1 not deployed, not imported, a signature could not be verified, or the template has a problem, 2 wrong usage, 3 unexpected error.

### Writing out the delivery API's SDL

`yomi schema sdl` writes out the schema that the delivery API would have if the template were deployed, without contacting the CMS. You can use it with GraphQL Code Generator and similar tools to add types to your site's queries. Without `--out`, it writes to standard output. If the template has problems, it shows the results of the same checks as a deploy and ends with exit code 1.

This uses `yomi-schema.wasm`, placed in the CLI's `dist/` (it builds the shape of the schema with the same Rust code as the server, and does not touch files or the network). Get it in one of these ways.

- Take `yomi-schema.wasm` from the GitHub release of your CMS version and put it in `cli/dist/` (you can verify it with `SHA256SUMS` and its signature)
- Run `scripts/build-schema-wasm.sh` in the repository to build it (you need Rust and `rustup target add wasm32-wasip1`)

Use the CLI and the `yomi-schema.wasm` of the same version as the CMS. If the versions differ, the SDL may not match the server's schema. This uses WASI in Node.js (an experimental feature).

## Writing a template

Write a template in `templates/<template name>/template.json`. The name of the folder is the name of the template. If you set `$schema` to `cli/schema/template.schema.json`, your editor offers completion and validation.

```json
{
  "$schema": "../../cli/schema/template.schema.json",
  "locales": ["ja", "en"],
  "defaultLocale": "ja",
  "body": { "embedProviders": ["www.youtube.com"] },
  "contentTypes": [
    {
      "name": "post",
      "label": { "ja": "記事", "en": "Post" },
      "urlTemplate": "https://example.com/{locale}/blog/{slug}",
      "titleField": "title",
      "summaryField": "summary",
      "listLimit": 50,
      "review": { "intervalDays": 365 },
      "aiMarkdown": { "title": "title", "meta": ["summary"], "fields": ["body"], "relations": ["related"] },
      "fields": [
        { "name": "title", "label": { "ja": "タイトル", "en": "Title" }, "type": "text", "required": true, "searchable": true, "description": "Title of the entry" },
        { "name": "slug", "type": "slug", "required": true },
        { "name": "summary", "type": "text" },
        { "name": "body", "type": "richtext", "required": true, "searchable": true },
        { "name": "related", "type": "reference", "referenceTo": "post", "multiple": true }
      ]
    }
  ]
}
```

### Top level

| Item | Description |
|---|---|
| `locales` | The content locales |
| `defaultLocale` | The default locale (one of `locales`) |
| `body.embedProviders` | Host names of the providers whose embeds are allowed. Only https URLs are accepted |
| `body.customNodes` | Custom nodes ([Functions](functions.md#custom-nodes)) |
| `contentTypes` | The content types |

You do not write the standard nodes and marks of the body. The CLI writes them out from the same Tiptap extensions as the admin UI.

### Content types

| Item | Description |
|---|---|
| `name` | Lowercase letters, digits and `_`, starting with a lowercase letter, up to 40 characters. The names in the DB and in GraphQL are based on it |
| `urlTemplate` | The template for public URLs (required). It is an http(s) URL, and the placeholders you can use are `{locale}` and `{slug}`. `{slug}` must be included |
| `urlFunction` | A function that builds URLs that a template cannot express (if present, it is used instead of `urlTemplate`. Even then, `urlTemplate` cannot be left out) |
| `titleField` | The field with the entry's title (text). It is used as the entry's name in the corrections feed and in lists. In the admin UI it is shown large above the body, and it is where AI title suggestions go |
| `summaryField` | The field with the entry's summary (text, and different from `titleField`). It is where AI summary suggestions go. Without it, summary suggestions are not offered |
| `hooks` | Hooks ([Functions](functions.md)) |
| `review.intervalDays` | The default review deadline (1–3650 days). Without it there is no deadline. It can be changed for each entry |
| `aiMarkdown` | What to include in the Markdown version for AI. Fields that are not listed are not included. Without it, entries of this type are not part of the materials for AI |
| `sitemap` | Whether to include published entries of this type in the [sitemap list](delivery-api.md#sitemap) of the delivery API (`true` by default). `false` does not affect delivery or search |
| `listLimit` | The most entries that a list can return at once (required, 1–1000) |
| `label` | The name shown in the admin UI. Write it for each admin UI language, as in `{ "ja": "記事", "en": "Post" }` (only `ja` and `en`, up to 50 characters, one line). If there is no name in the language of the admin UI, `name` is shown as is |
| `description` | A description for editors (shown in the admin UI) |
| `devNote` | A note for developers. **It does not appear in any API** |

Each content type needs exactly one slug field (`slug`). The name of the template folder can have lowercase letters, digits and `-`, up to 64 characters.

### Fields

| Item | Description |
|---|---|
| `name` | Lowercase letters, digits and `_`, starting with a lowercase letter |
| `type` | See "Field types" below |
| `required` | Whether it is required for publishing (a slug is always required) |
| `referenceTo` | The content type it refers to (only for reference fields) |
| `multiple` | Whether it holds several values (only for reference and select fields) |
| `acyclic` | Whether to prevent an entry from reaching itself by following its parents (only for a single reference to its own content type. See "References without cycles" below) |
| `integer`, `min`, `max` | Whether only integers are allowed, and the minimum and maximum (both inclusive). Only for number fields |
| `options` | The values that can be chosen (only for select fields) |
| `fields`, `maxItems` | The fields inside, and the limit on the number of items (only for group fields) |
| `searchable` | Whether it is covered by search and question answering. **It is not by default.** Only `text` and `richtext` can use it (including `text` inside a group) |
| `label`, `description`, `devNote` | The same as for content types. `label` becomes the name of the input field |

### Field types

| Type | Value |
|---|---|
| `text` | One line of text |
| `slug` | Text used in the URL (lowercase letters, digits, hyphens) |
| `richtext` | A body (Tiptap JSON) |
| `reference` | A reference to another entry |
| `image` | One image (a thumbnail and so on) |
| `number` | A number. An integer (32-bit) with `integer: true`, otherwise a decimal. Store amounts of money as integers |
| `boolean` | True or false |
| `date` | A date (`YYYY-MM-DD`, without a time zone) |
| `datetime` | A date and time (ISO 8601 with a UTC offset. For example: `2026-11-25T10:00:00+09:00`). It is converted to UTC when saved, with a precision of one second. Fractions of a second other than 0 are not accepted |
| `select` | A choice from the values in `options`. With `multiple: true`, several can be chosen |
| `group` | A set of fields that is repeated up to `maxItems` times (for example, the questions and answers of an FAQ) |

There are no types for files (attachments such as PDFs) or for free-form JSON.

The server checks values when saving, and does not save a value that does not fit the type (a value not among the options, a number out of range, a date that does not exist and so on). Whether required fields are filled in is checked when publishing.

```json
{ "name": "rating", "type": "number", "integer": true, "min": 1, "max": 5 },
{ "name": "event_date", "type": "date" },
{ "name": "category", "type": "select", "options": [
  { "value": "news", "label": { "ja": "お知らせ", "en": "News" } },
  { "value": "howto", "label": { "ja": "使い方", "en": "How-to" } }
] },
{ "name": "topics", "type": "select", "multiple": true, "options": [{ "value": "rust" }, { "value": "nuxt" }] },
{ "name": "faq", "type": "group", "maxItems": 30, "fields": [
  { "name": "question", "type": "text", "required": true, "searchable": true },
  { "name": "answer", "type": "text", "required": true, "searchable": true }
] }
```

- **Options**: `value` is what is stored and returned by the delivery API. It follows the same rules as field names (lowercase letters, digits and `_`, starting with a lowercase letter, up to 40 characters). A field can have up to 100. `label` is shown only in the admin UI (written in the same way as a field's `label`. Without it, `value` is shown).
- **Groups**: A group can contain `text`, `number`, `boolean`, `date`, `datetime`, `select`, `image` and `reference`. It cannot contain `slug`, `richtext` or another group. It can have up to 200 fields. `maxItems` is 20 by default and 100 at most. `id` is used for the ID of each item, so no field inside can have that name.
- The server gives each item of a group a fixed ID (a string starting with `i-`). It does not change when items are reordered or rewritten. As with the anchors of headings in the body, put this ID on the element of each item on your site. (If an item saved with an earlier version has an ID that starts with `_` or is `teleports`, do not put it on the element, because Nuxt and other frameworks use such names. Saving the group again replaces it with a new ID.) Sources in question answering point to this ID (`entry URL#ID`). Items that have been removed appear among the deleted sections (`deletedAnchors`).
- `searchable` `text` fields inside a group are covered by search and question answering. Each item is one chunk, made of "name: value" lines in the order of the schema.
- If you list a group in `aiMarkdown.fields`, the Markdown version for AI contains a section for the group and a subheading for each item (with the ID. The heading text is the value of the first `text`). Images and references are included as URLs.

### References without cycles

When an entry points to another entry of the same type as its parent, as with parent pages in documentation, add `"acyclic": true` to the reference.

```json
{ "name": "parent", "type": "reference", "referenceTo": "page", "acyclic": true }
```

- It can be used only on a reference that points to its own content type and is not `multiple`. If you use it anywhere else, the CLI checks and the deploy reject the template.
- When publishing (normal publishing, publishing as a correction, importing, and both when scheduling a publication and when it runs), the parents are followed and checked. If they lead back to the entry, it is not published, with `reference_cycle`. If there are more than 10 parents, it is not published, with `reference_too_deep`. The number of parents is the entry's own number of parents plus the deepest level of published descendants below it.
- As when references are resolved for delivery, only published entries in the same locale are followed. Following stops at an unpublished or deleted parent. Drafts are not checked.
- On your site, you can assume that following parents (for breadcrumbs and so on) always ends and never goes deeper than 10 levels. The delivery API returns these in the same way as normal references.

Each language is a separate entry. You create an independent entry with all the fields for each locale, and connect them in a translation group. A reference field points to a translation group, and is resolved on delivery to the published entry in the same locale (if there is none, it is not returned).

## Deploying

Only server administrators and organization administrators who have set up multi-factor authentication can deploy. **The manifest contains JS, so the permission to deploy is equivalent to the permission to run code on the server.** For this reason, a token with the deploy scope cannot have other scopes, and is valid for at most 30 days. If you use one in CI, issue a new one before it expires.

Each [organization](../operator/organizations.md) has its own templates. **A deploy goes to the organization chosen when the token was issued.** You do not need to give the organization in the CLI. To deploy to several organizations, issue a token for each and deploy once per organization. Names only need to be unique within an organization, and a template with the same name in another organization is not affected. If the person who issued the token is no longer an administrator of that organization (or a server administrator), the token stops working.

```bash
YOMI_TOKEN=<personal token with the deploy scope> yomi deploy templates/blog --url https://yomi.example.com --dry-run
```

```bash
YOMI_TOKEN=<personal token with the deploy scope> yomi deploy templates/blog --url https://yomi.example.com
```

- The CLI first does a trial run on the server (which writes nothing), and shows problems in the manifest, destructive changes, and registered queries that would break. The server makes these decisions, and checks again on the actual deploy.
- `--dry-run` stops after the trial run. The trial run does not check whether the data in your entries fits the new template. Even if it finds no problems, the deploy can stop with a [migration failure](#migration-failures).
- When you change a template and deploy it, the change takes effect in **every workspace** of that organization that uses it. If a workspace needs its own structure, create a separate template.
- For each template, the server keeps only what was last deployed (there are no version numbers). The CLI shows when it was last deployed (for bundled templates, this is also shown in the admin UI under "Server administration" → "Templates" (the default organization) and "Organization settings" → "Templates"). Deploying the same contents again changes nothing, and is applied only to workspaces that have no schema yet.

### Destructive changes

A deploy with a destructive change, such as removing a field or changing its type, is stopped unless you add `--allow-destructive`. Split the change into these steps.

1. Add the new field without making it required, and deploy.
2. Move the data.
3. Remove the old field and deploy.

The following are also destructive changes: removing a content type, a locale, a body node or mark, or an embed provider, making a field required, and adding a required field.

Changing a type includes changing `multiple`, `integer` or `referenceTo`.

Narrowing the accepted values without changing the type is also a destructive change. This covers raising the minimum or lowering the maximum (including adding one), removing an option, reducing a group's `maxItems`, and removing a field inside a group, changing its type, making it required or narrowing it. It also covers adding `acyclic` to an existing reference (the deploy stops if any published or scheduled version has a cycle or is more than 10 levels deep). Adding options and widening a range are not destructive.

Even with `--allow-destructive`, a deploy with a narrowing change is stopped if even one entry (its draft, published version or scheduled version) has a value that does not fit the new definition (`value_violates` below). Fix the values in the entries first. Required fields inside a group are checked only in published and scheduled versions (drafts can be unfinished).

**Removed values cannot be brought back.** A deploy with `--allow-destructive` removes values not only from drafts, but also from every version, including past ones, and from versions waiting for scheduled publication. Export the values you need first, for example through the delivery API.

- **Removed fields** (including fields inside a group): all values are removed. Adding a field with the same name again does not bring them back. Values of fields and content types removed by a deploy on a server up to 1.0.0-rc.9 are also erased from the versions, the first time the server starts after the upgrade. Values that had already become unreadable through a type change stay in past versions.
- **Fields whose type changed**: values in drafts are removed. In versions, only values that the new type can read are kept (for example, the text `2026-12-26` stays as a date, while a change to a number removes the text). Changing `referenceTo` removes the previous references. If the field is required and a published or scheduled version has a value that cannot be read, the deploy is stopped (`required_value_missing` and `scheduled_value_missing` below).
- **Removed content types**: the entries are erased with all their content, and their schedules are cancelled. The entries cannot be restored.
- Versions whose values changed lose their signatures. A background process signs the published versions again ([Signatures](signing.md)).

### Changes that break registered queries

If even one registered query would break, the whole deploy is stopped (it is not applied to any workspace). The CLI shows the queries that would break, and ends with exit code 1.

Fix your site's queries and register them again, or delete the queries you no longer use, and then deploy again. To apply the change even though queries break, add `--allow-broken-queries`. It is then applied to every workspace, and those queries start to fail.

The queries of every workspace that uses the same template are checked. So if someone who has a `register` key for one workspace registers a query that does not fit, deploys to the other workspaces that use the same template also stop. If each template is used by only one workspace, this does not affect you. If several workspaces use it, be careful who you give `register` keys to. If a deploy stops, check the queries, and then let it through with `--allow-broken-queries`.

Queries that have not been used for a long time (90 days by default) are not validated. Registering a query again on each build also counts as use.

### Migration failures

All workspaces that use the template are migrated together in one go. If even one fails, the whole deploy is canceled and every workspace stays as it was before the deploy (`migration_failed`. The workspaces that failed and the reason codes are shown). Failures are recorded in the audit log. Fix the cause and deploy again.

Before migrating, the server checks for data that does not fit the new template. The reason codes are as follows.

| Code | Meaning | How to fix it |
|---|---|---|
| `required_value_missing:<type>.<field>` | A published entry has an empty field that is becoming required, or a value that a required field can no longer read after its type changes | Fill in the value and publish the entry again |
| `scheduled_value_missing:<type>.<field>` | A scheduled version has an empty field that is becoming required, or a value that a required field can no longer read after its type changes (a scheduled version is published with its contents as they were when scheduled) | Cancel the schedule, or fill in the value and schedule it again |
| `locale_in_use:<locale>` | There are entries in a locale being removed | Delete those entries |
| `body_node_in_use:<name>` | A node or mark being removed is used in the body of a published entry or a draft | Remove it from the body |
| `scheduled_body_node_in_use:<name>` | A node or mark being removed is used in the body of a scheduled version | Cancel the schedule, or remove it from the body and schedule it again |
| `value_violates:<type>.<field>:<entry ID,…>` | Entries have values that do not fit the narrowed definition (up to 10 entry IDs) | Fix the values in the entries (for a scheduled version, cancel the schedule, or fix it and schedule it again) |

## Bundled samples

`templates/` in the repository has the following samples. Server administrators and organization administrators can also deploy them from the admin UI ([Workspaces and users](../operator/workspaces.md#deploying-a-bundled-sample-from-the-admin-ui)). You can also use them as a base for your own template. All of them have the locales `ja` and `en` (`ja` by default), and `https://example.com` in the URLs is replaced with the origin of your site when you deploy from the admin UI. **It is not replaced when you deploy with the CLI.** Change `urlTemplate` yourself first.

### blog

| Type | Fields | URL |
|---|---|---|
| `post` | `title` (required), `slug` (required), `summary`, `body` (required), `related` (several references to `post`), `thumbnail`, `categories`, `tags` and `authors` (several references to each) | `/{locale}/blog/{slug}` |
| `category` | `name` (required), `slug` (required), `description` | `/{locale}/blog/category/{slug}` |
| `tag` | `name` (required), `slug` (required) | `/{locale}/blog/tag/{slug}` |
| `author` | `name` (required), `slug` (required), `bio`, `avatar` (image) | `/{locale}/blog/author/{slug}` |

### docs

| Type | Fields | URL |
|---|---|---|
| `page` | `title` (required), `slug` (required), `summary`, `body` (required), `parent` (the parent page, `acyclic`), `order` (sort order, an integer of 0 or more), `version` (a single reference to `version`) | `/{locale}/docs/{slug}` |
| `version` | `name` (required), `slug` (required), `released_on` (date), `status` (`supported` or `end_of_life`, required) | `/{locale}/docs/version/{slug}` |

- Write separate pages for each version of your product. A slug must be unique within a locale, so include the version in it (for example, `v2-install`). For a product without separate versions, leave `version` empty.
- URLs do not contain the hierarchy of parent pages. If you want hierarchical URLs, copy the template and write a URL function ([example](functions.md#host-functions-and-permissions)). Build tables of contents and breadcrumbs on your site from `parent` and `order`. To list only the pages of one version, filter with `eq` on `version` ([Delivery API](delivery-api.md)).
- The default review deadline of `page` is 365 days.

### news

| Type | Fields | URL |
|---|---|---|
| `article` | `title` (required), `slug` (required), `summary`, `body` (required), `thumbnail`, `related` (several references to `article`), `authors` (reporters) and `categories` (several references to each), `breaking` (the breaking news flag) | `/{locale}/news/{slug}` |
| `author` | The same as `author` in blog (shown on screen as "Reporter") | `/{locale}/news/author/{slug}` |
| `category` | The same as `category` in blog | `/{locale}/news/category/{slug}` |

- Use scheduled publishing for the release time (embargo).
- Correct an article with "Publish as correction", not with a field.

In every sample, only the title and body of the main type (`post`, `page`, `article`) are covered by search and question answering, and only the main type has a Markdown version for AI.

## Importing an existing blog

You can import entries from a folder of Markdown files.

```bash
YOMI_TOKEN=<personal token with the read and write scopes> yomi import ./content --url https://yomi.example.com --workspace <workspace ID> --config import.json --redirects redirects.json --static-dir ./public
```

- All files are checked first, and if there is even one problem, nothing is imported.
- Imported entries are published. The original URLs are kept in the URL change history, mapped to the new URLs.
- You can import up to 2,000 entries at once. Each original URL must be an absolute http(s) URL, and different for each entry.
- Only string values can go from the frontmatter into fields. Number, boolean, group, multiple-choice select, reference and body fields cannot be filled this way. The import stops at such keys, so list them in `ignoreKeys` and fill in the fields in the editor after importing.
- Nuxt `routeRules` (original URL path → new URL path, 301) are written to `redirects.json`.
- Images without alternative text are imported as decorative, with a warning.
- Only PNG, JPEG, GIF and WebP files inside the folder are read (paths starting with `/` are looked up in `--static-dir`). Images at external URLs cannot be imported.
- For an image field (`image`), write the path of the image in the frontmatter (for example, `thumbnail: ./images/a.jpg`). Write its alternative text in `<field name>Alt` (for example, `thumbnailAlt`). Without it, the image is imported as decorative, with a warning.

Configuration file (JSON, everything is optional):

| Key | Default | Description |
|---|---|---|
| `contentType` | The content type, if there is only one | The content type to import into |
| `originalUrlKey` | `url` | The frontmatter key with the original URL (a value is required) |
| `localeKey` | `locale` | The key for the locale (the default locale if absent) |
| `translationKey` | None | The key for grouping entries into a translation group |
| `translationOf` | None | The key that points to the slug of the original entry (`translationKey` is also needed to use it) |
| `bodyField` | The body field, if there is only one | The field to put the body in |
| `componentMap` | `{}` | Custom components (`<Callout>`, `::callout`) → body nodes. The import stops if a component has no mapping |
| `ignoreKeys` | `[]` | Frontmatter keys not to import. The import stops at a key that is not a field, or whose field cannot be filled from the frontmatter, unless it is listed here |

**Check what you are importing.** If an original URL has the same origin as your site, a 301 from that page to the entry is created. If you write the URL of a page outside the CMS, that page is taken over. Only admins and editors can import.
