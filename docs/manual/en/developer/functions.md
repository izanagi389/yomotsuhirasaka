<!-- source-sha256: bbf3a22a0591faeb91ae38605c6f4088dad791f47ba02f2470bc622efb862720 -->
# Functions (URL functions, hooks, conversion functions)

You can write functions in TypeScript in a template. The CLI bundles them into JavaScript, and they run in the server's embedded JS runtime (based on QuickJS).

Only code that is written in a template and deployed by a server administrator or an organization administrator runs. **The permission to deploy is equivalent to the permission to run code on the server.** This code does not run on your public site's server. To notify your site, use webhooks.

## Writing a function

Write functions in files inside the template's folder, and refer to them by path from `template.json`. The default export is the function itself.

```json
{
  "contentTypes": [
    {
      "name": "post",
      "urlFunction": { "file": "./functions/url.ts", "permissions": ["content.read"] },
      "hooks": {
        "afterPublish": { "file": "./functions/notify.ts", "permissions": ["http.fetch"], "allowedHosts": ["hooks.example.com"] }
      }
    }
  ]
}
```

```ts
// functions/url.ts
import type { UrlFunction } from "@yomotsuhirasaka/cli/types";

const url: UrlFunction = (entry) => `https://example.com/${entry.locale}/blog/${entry.slug}`;
export default url;
```

- You can `import` only relative paths inside the template's folder. npm packages and `node:` are not available.
- The types are in `@yomotsuhirasaka/cli/types` (`cli/types/index.d.ts`). They are only types, so they disappear when the code is converted.
- Paths that point outside the folder (`..`, absolute paths, symbolic links that lead outside) are rejected.

## Kinds of functions

| Kind | Where it is declared | What it receives | What it returns | When it fails |
|---|---|---|---|---|
| URL function | `urlFunction` | The entry (with `slug`) | An absolute http(s) URL | Publishing is stopped (`url_function_failed`) |
| Hook before saving | `hooks.beforeSave` | `{ entry }` | `{ fields }` (the fields to change) | The entry is saved without the changes, and the editor is told |
| Hook before publishing | `hooks.beforePublish` | `{ entry }` | `{ errors: [{ field, message }] }` | Publishing is stopped (`hook_failed`, `publish_rejected_by_hook`) |
| Hook after saving | `hooks.afterSave` | `{ event, entry }` | Not used | Retried |
| Hook after publishing | `hooks.afterPublish` | `{ event, entry }` | Not used | Retried |
| Hook after unpublishing | `hooks.afterUnpublish` | `{ event, entry }` | Not used | Retried |
| Conversion function | `body.customNodes[].toMarkdown`, `toHtml` | `(node, ctx)` | A string | Stopped by the checks on deploy, or when publishing (`conversion_failed`) |

- The hook before saving cannot stop a save. This is so that no draft is lost.
- `async` functions cannot be used. If a function whose return value is used (URL functions, the hooks before saving and before publishing, conversion functions) returns a Promise or a value that cannot be turned into JSON, it is treated as a failure. For the hook before publishing, publishing is stopped (`hook_failed`).
- Asynchronous hooks run as jobs, and are attempted up to 5 times if they fail. **The same event can arrive twice.** Use `event.id` to detect duplicates.
- Saves are grouped per entry, and the hook after saving runs only once, after saving has stopped.
- The hook after unpublishing also runs when an entry is deleted (even if it was not published). Its `entry` is always `null`. The `entry` of the hook after publishing is also `null` if the entry is no longer published when the job runs.
- Hook jobs run one at a time in each workspace.

## Host functions and permissions

The only CMS features that a function can call are the host functions. Declare the ones you use in `permissions`. You cannot call one that you have not declared.

| Permission | Function | Description |
|---|---|---|
| `content.read` | `yomi.content.get(id)` | A published entry in the same workspace (`{ id, contentType, locale, fields }`). `null` if there is none |
| `content.read` | `yomi.content.getReference(value)` | The published entry in the same locale that a reference field's value points to (same shape as `get`). `null` if there is none |
| `secrets.read` | `yomi.secrets.get(name)` | The secret value (a string) for a name declared in `secrets`. `null` if it is not registered. Available only in asynchronous hooks |
| `http.fetch` | `yomi.http.fetch(url, { method, headers, body })` | Returns `{ status, body }`. The body can be up to 1 MB. Redirects are not followed. A failure throws an exception |

- `http.fetch` is available only in asynchronous hooks. Synchronous functions (URL functions, and the hooks before saving and before publishing) cannot communicate with the outside.
- The only destinations allowed are those written in `allowedHosts`. The traffic goes through the shared outbound HTTP layer, so it cannot be sent to internal addresses (except destinations that the server administrator permits in the [configuration](../operator/config.md)).
- `yomi.content.get` takes an entry ID. The value of a reference field is a translation group ID, so pass it to `yomi.content.getReference` instead (for example, `yomi.content.getReference(entry.fields.parent)`).
- `yomi.content.getReference` returns only an entry in the same locale as the entry the function is processing. If no translation in that language is published, it returns `null`. It also returns `null` for a `null` value. For a field with multiple references, pass the values one at a time (passing the array itself throws an exception).
- No function can touch the data of another workspace.
- **Do not write secrets such as API keys in the source of a function.** The source stays in plain text in your repository and in the CMS database. A workspace admin registers the secret under "Hook secrets" in the admin UI, and you write `secrets.read` in the hook's `permissions` and the name you use in `secrets`.
- Entries that a URL function reads with `yomi.content.get` and `yomi.content.getReference` are recorded automatically, and the URL is calculated again when one of them changes. The same applies when an entry that was not published at the time of reading is published later. With scheduled publishing, if an entry that was read changes between scheduling and publishing, the URL changes right after the entry is published.

This example follows the parent pages to build a hierarchical URL. `parent` is an `acyclic` reference to the same content type ([References without cycles](templates-and-cli.md#references-without-cycles)).

```ts
import type { UrlFunction } from "@yomotsuhirasaka/cli/types";

const url: UrlFunction = (entry) => {
  const path = [entry.slug];
  let parent = yomi.content!.getReference(entry.fields.parent as string | null);
  while (parent) {
    path.unshift(parent.fields.slug as string);
    parent = yomi.content!.getReference(parent.fields.parent as string | null);
  }
  return `https://example.com/${entry.locale}/docs/${path.join("/")}`;
};
export default url;
```

When the slug of a parent page changes, or a parent page is published or unpublished, the URLs of its children change too. The old URLs stay in the change history and appear in the list of redirects.

## Limits

Each run has the following limits. A run that exceeds one is aborted. The values are set in [`[scripts]`](../operator/config.md#embedded-js-scripts) in the server configuration.

| Item | Default |
|---|---|
| Memory | 128 MB |
| Time for synchronous runs (URL functions, before saving, before publishing) | 5 seconds |
| Time for asynchronous hooks | 30 seconds |

One template can have at most 100 custom nodes, and at most 200 functions in total. The check for a deployment loads every function, and the deployment is refused if this takes more than 60 seconds in total. Do not put slow work at the top level of a function file.

To be ready for future changes to the runtime, write functions that take JSON and return JSON (for conversion functions, pure functions that take JSON and return a string). Do not rely on features specific to QuickJS or on global variables.

## Custom nodes

You can add your own components to entry bodies. Create a scaffold with the following command. It does not change `template.json`, but shows the declaration to add.

```bash
yomi node scaffold callout --template templates/blog
```

For an inline component, add `--inline`.

```json
{ "body": { "customNodes": [
  { "name": "callout", "attrs": [{ "name": "label", "type": "string" }], "toMarkdown": { "file": "./nodes/callout.ts" } }
] } }
```

- `toMarkdown` is required. It is used for materials for AI, search and answers.
- `toHtml` is optional. The HTML it returns is sanitized.
- `ctx.children()` returns the child nodes converted to the same format.
