<!-- source-sha256: fa4680d4088a71c209dc5cfb126a68f4ce8f0cd68b20ed38a813e7dfdac2091d -->
# yomotsuhirasaka

[日本語](README.md)

A headless CMS for blogs. It is self-hosted and open source (Apache-2.0), and one instance can hold several workspaces. There is no official hosted service.

> **Pre-v1.0.** Only issue reports are accepted for now. Contributions will be accepted under the DCO after v1.0. Please report vulnerabilities privately as described in `SECURITY.md`, not in public issues.

## Features

- User-defined schemas (templates), and entry bodies stored as structured Tiptap JSON
- Drafts, publishing, versions, scheduled publishing, review requests, publishing as a correction, and freshness (last verified date and review deadline)
- A GraphQL delivery API (persisted queries, delivered over GET). Caching is done on your site
- Public URL generation and redirects, a corrections feed, and materials for AI (a Markdown version of each entry, `llms.txt`, and opting out of AI training)
- Site search (vector search and keyword search) and related entries
- An answer API for chatbots that answers only from published entries, with sources (verdict-first streaming)
- AI assist for editors (finding contradictions, review hints that point out content that may be out of date, and outlines for entries worth writing)
- LLM and embedding calls are made only within each workspace's budget (counted in tokens)

## Structure

| Part | Technology | Location |
|---|---|---|
| Server | Rust | `server/` |
| Admin UI | Nuxt (an SPA served by the server) | `admin/` |
| CLI | Node.js | `cli/` |
| Official integration | Nuxt module | `packages/nuxt/` |
| Shared packages | TypeScript | `packages/` (body node definitions, converter, live preview) |
| Database | PostgreSQL 16 or later (pgvector, and pg_bigm or PGroonga) | The official Docker Compose is in `deploy/` |

## Running it

Run it with the official Docker Compose. See [Installation](docs/manual/en/operator/install.md) in the manual.

## Documentation

Except for the manual, these documents are in Japanese only.

| Document | Contents |
|---|---|
| [`docs/manual/en/`](docs/manual/en/README.md) | The manual (for server administrators, developers, editors and workspace administrators) |
| `docs/decisions/` | Design decisions currently in force (listed in `docs/decisions/00-index.md`) |
| `docs/invariants.md` | The promises that must never be broken. Each has automated tests in `tests/invariants/` |
| `docs/history/` | How the decisions were made |

## License

Apache License 2.0 (`LICENSE`). Only dependencies whose licenses are compatible with Apache-2.0 are used (`deny.toml`).
