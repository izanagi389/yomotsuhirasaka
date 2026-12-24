<!-- source-sha256: cb82dd6834a8e020e765face9581f65daf513137f60c582b3b3b4743bdacff67 -->
# Manual for developers

This manual is for people who build templates (the structure of entries) and sites. For installing the server, see [For server administrators](../operator/README.md).

The CMS only returns data. It has no look or components for the public site. Your site calls the delivery API from its server. **Do not let browsers call the delivery API or the answer API.**

## Contents

1. [Building your first site](getting-started.md)
2. [Templates and the CLI](templates-and-cli.md) (deploying, destructive changes, importing an existing blog)
3. [Functions (URL functions, hooks, conversion functions)](functions.md)
4. [Delivery API](delivery-api.md)
5. [Nuxt module](nuxt-module.md)
6. [Integrating with the API only](api-only.md) (Next.js, Astro, Vue, React and so on)
7. [Receiving webhooks and the signature format](webhooks.md)
8. [Answer API (chatbots)](answer-api.md)
9. [MCP (use from AI agents)](mcp.md)
10. [Signatures on published versions (detecting tampering)](signing.md) (what is signed, public keys, `yomi verify`)

For the meaning of permissions and errors, see the [shared reference](../reference/README.md).
