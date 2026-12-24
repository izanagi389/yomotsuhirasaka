<!-- source-sha256: f10b7a632a98774f3b399290c48126a8133a5fea55df92a36cec6fdcb7a3a175 -->
# Building your first site

This page assumes that the server is already running ([Installation](../operator/install.md)).

## 1. Build the CLI and the modules from source

The CLI and the Nuxt module are not published on npm. Build them from the source in the repository. Check out a release tag and use that. You need Node.js 22.12 or later.

```bash
git clone https://github.com/izanagi389/yomotsuhirasaka.git
```

```bash
cd yomotsuhirasaka && git checkout v1.0.0
```

```bash
npm ci
```

```bash
npm run build -w @yomotsuhirasaka/preview -w @yomotsuhirasaka/nuxt -w @yomotsuhirasaka/editor-schema -w @yomotsuhirasaka/converter -w @yomotsuhirasaka/cli
```

Run the CLI with `node cli/dist/index.js`. Below, this is written as `yomi`.

For the Nuxt module, the following command creates package files. Install them in your site as described in [Nuxt module](nuxt-module.md#installation).

```bash
mkdir -p ../yomi-packages && npm pack -w @yomotsuhirasaka/preview -w @yomotsuhirasaka/nuxt --pack-destination ../yomi-packages
```

## 2. Create and deploy a template

Write the structure of your entries in `templates/<template name>/template.json`. For an example, see `templates/blog/template.json`. A server administrator or an organization administrator deploys it, with a personal token that has the deploy scope.

To use a bundled sample (`blog`, `docs`, `news`) as it is, a server administrator can deploy it in the admin UI under "Server administration" → "Templates", and an organization administrator under "Organization settings" → "Templates" (no CLI needed. See [Workspaces and users](../operator/workspaces.md#deploying-a-bundled-sample-from-the-admin-ui)). If you have changed a sample, use the CLI to deploy it. Before deploying with the CLI, change `https://example.com` in each `urlTemplate` to the origin of your site.

```bash
YOMI_TOKEN=<personal token> yomi deploy templates/blog --url https://yomi.example.com
```

For details, see [Templates and the CLI](templates-and-cli.md).

## 3. Create a workspace

A server administrator or an organization administrator creates it with "New workspace" in the admin UI, giving the name of the template ([Creating a workspace](../operator/workspaces.md)). You can find the workspace ID in the URL (`/admin/w/<workspace ID>/`).

## 4. Issue delivery API keys

A workspace admin issues them under "Administration" → "Delivery API keys". A key is shown only once, when it is issued.

| Key | Scope | Purpose | Where to keep it |
|---|---|---|---|
| For registering | Register queries | Build | The build environment in CI |
| For reading | Read | Build (SSG) or Server (SSR) | Your site's server |

Separating the scopes limits the damage if one of the keys leaks.

## 5. Build the site

The quickest way is to use the [Nuxt module](nuxt-module.md). With other frameworks, follow [Integrating with the API only](api-only.md) and call the [delivery API](delivery-api.md) from your site's server.

## 6. Connect a webhook

Register your site's endpoint under "Administration" → "Webhooks", so that publications and corrections are reflected in your site's cache ([Receiving webhooks](webhooks.md)).

## About caching

Your site can use SSG, ISR or SSR. **With SSR, always cache on your site.** If you query the CMS on every page view, you can easily hit the rate limits. With Nuxt, use `swr` in `routeRules`.

```ts
// nuxt.config.ts
routeRules: { "/blog/**": { swr: 300 } }
```

Webhooks tell you about changes to entries, so clear the matching cache when you receive one.
