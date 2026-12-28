<!-- source-sha256: 69e03a9d73f03c478625f2ad0da0a7ec98f50effcc71100f60d71ac38019d58f -->
# Installation

The standard way to run the CMS is the official Docker Compose. It starts the CMS server and PostgreSQL 18 with the extensions (pgvector and pg_bigm) installed.

## What you need

- Docker and Docker Compose
- A public HTTPS domain (for example, `yomi.example.com`)
- A reverse proxy that receives HTTPS (Caddy, nginx and so on)
- Preferably, a separate domain for media (for example, `media.example.com`) and SMTP

## 1. Get the files and initialize

Check out the release tag.

```bash
git clone https://github.com/izanagi389/yomotsuhirasaka.git
```

```bash
cd yomotsuhirasaka && git checkout v1.0.0
```

Initialize once, at the start. This creates the configuration, the secrets and the encryption key in `deploy/data`.

```bash
cd deploy && ./init.sh https://yomi.example.com
```

| Location | Contents |
|---|---|
| `./data/yomi/config.toml` | The CMS configuration (including the DB passwords) |
| `./data/yomi/encryption.key` | The encryption key |
| `./data/yomi/media/` | Media files |
| `./data/postgres-password` | The password of the PostgreSQL superuser (the CMS does not use it) |
| `./data/db-init/10-yomi.sql` | Creates the roles (`yomi_app`, `yomi_migrate`), the DB and the extensions |
| Volume `pgdata18` | PostgreSQL data (PostgreSQL 18. It was `pgdata` up to v1.0.0-rc.4) |

- Secrets have no default values. `yomi-server init` generates them.
- **Also keep `./data/yomi/encryption.key` somewhere separate from the DB backups.** Without the key, the server does not start and the stored secrets cannot be read ([Backup and recovery](backup.md)).

## 2. Start

```bash
docker compose up -d
```

- **PostgreSQL does not open a port on the host.** It is connected only to the CMS, on an internal network.
- **The CMS listens only on `127.0.0.1:8080` on the host.**

Check that it has started. If you see `ok`, it is running.

```bash
curl http://127.0.0.1:8080/healthz
```

With a production configuration, the server shows the reason and does not start if it finds weak secrets, a DB connection as a superuser, an old PostgreSQL and so on ([Startup checks](config.md#startup-checks)). You can see the logs with `docker compose logs yomi`.

`./data/db-init/10-yomi.sql` contains the DB passwords. You can delete it after the first start.

## 3. Set up a reverse proxy

Receive HTTPS with a reverse proxy, and pass it to `http://127.0.0.1:8080`. With a production configuration, the server does not start unless the public URL is `https://`. With Caddy, it looks like this.

```
yomi.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

With nginx, leave response buffering (`proxy_buffering`) at its default, `on`. If you turn it `off` for everything, clients that receive images slowly keep using the CMS's slots for serving files at the same time. Streamed answers (SSE) need no setting, because the CMS turns nginx buffering off for each of those responses.

The CMS uses `X-Forwarded-For` only when it comes from a proxy that you have listed as trusted. It is needed for limits such as the one on login attempts, so **set the address of your proxy.** Write the proxy's address as seen from the container. If the proxy runs on the host, that is the gateway of the Docker bridge, which you can find with this command (`yomi` is the Compose project name).

```bash
docker network inspect yomi_outside --format '{{(index .IPAM.Config 0).Gateway}}'
```

Near the top of `./data/yomi/config.toml` there is a line `trusted_proxies = []`. Change it.

```toml
trusted_proxies = ["172.18.0.1"]
```

Restart after changing the configuration.

```bash
docker compose restart yomi
```

## 4. Create the first server administrator

You can do this only on the server itself. The password is shown only once.

```bash
docker compose exec yomi yomi-server create-server-admin --config /data/config.toml --email you@example.com
```

Open `https://yomi.example.com/admin/`, log in, and set up multi-factor authentication. Server administrators cannot do administrative operations without it.

## 5. What to do next

- In the [configuration file](config.md), set the media domain (and S3-compatible storage if you need it), SMTP, and checking for breached passwords
- Deploy a template and create a workspace ([Workspaces and users](workspaces.md))
- Set up [backups](backup.md), and try a recovery once
- Set up [monitoring](monitoring.md)

## Verifying signatures

Releases come with keyless signatures based on OIDC (Sigstore's cosign) and SBOMs (SPDX JSON). You need cosign.

### Container image

The image is `ghcr.io/izanagi389/yomotsuhirasaka` (x86_64 and arm64).

```bash
cosign verify ghcr.io/izanagi389/yomotsuhirasaka:1.0.0 --certificate-identity-regexp '^https://github\.com/izanagi389/yomotsuhirasaka/\.github/workflows/release\.yml@refs/tags/v' --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Two SBOMs are attached as attestations. One covers the OS packages in the image. The other covers the dependencies of the server and the admin UI (made from `Cargo.lock` and `package-lock.json`).

```bash
cosign verify-attestation --type spdxjson ghcr.io/izanagi389/yomotsuhirasaka:1.0.0 --certificate-identity-regexp '^https://github\.com/izanagi389/yomotsuhirasaka/\.github/workflows/release\.yml@refs/tags/v' --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

### Using the released image with the official Compose

By default, the official Compose builds the image from the source of the tag. To use the released image whose signature you have verified, create `deploy/docker-compose.override.yml` (before running `./init.sh`).

```yaml
services:
  yomi:
    build: !reset null
    image: ghcr.io/izanagi389/yomotsuhirasaka:1.0.0
```

There is no released image for PostgreSQL. Build it from `deploy/postgres.Dockerfile`.

### Binaries

GitHub Releases has `yomotsuhirasaka-<version>-linux-x86_64.tar.gz` and `-linux-aarch64.tar.gz`, an SBOM for each, `SHA256SUMS`, and a `.sigstore` for each file.

The SBOMs of the binaries list the dependencies of the server and the admin UI, made from `Cargo.lock` and `package-lock.json` (because the crates in use cannot be read from a Rust binary). They include dependencies used only for tests and builds, so they list more than what is actually inside.

```bash
cosign verify-blob --bundle SHA256SUMS.sigstore --certificate-identity-regexp '^https://github\.com/izanagi389/yomotsuhirasaka/\.github/workflows/release\.yml@refs/tags/v' --certificate-oidc-issuer https://token.actions.githubusercontent.com SHA256SUMS
```

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

## Running the binary

These are the steps for running without Docker. The binary is built on Debian trixie, so it needs glibc and libssl3 of the same generation or later.

1. Install the extensions pgvector and pg_bigm (or PGroonga) in PostgreSQL 16 or later.
2. Extract the `tar.gz`. It contains `yomi-server` and the files of the admin UI (`admin/`).
3. Create the configuration and the key.

   ```bash
   ./yomi-server init --config /etc/yomi/config.toml --key-file /etc/yomi/encryption.key --public-url https://yomi.example.com --database-url postgres://yomi_app@127.0.0.1:5432/yomi --migration-database-url postgres://yomi_migrate@127.0.0.1:5432/yomi --media-root /var/lib/yomi/media --admin-dist-dir /opt/yomi/admin
   ```

4. Create the roles and the DB with the `password` values from the configuration file. Do not make the roles superusers.

   ```sql
   CREATE ROLE yomi_migrate LOGIN CREATEROLE PASSWORD '<password in [migration_database]>';
   CREATE ROLE yomi_app LOGIN PASSWORD '<password in [database]>';
   CREATE DATABASE yomi OWNER yomi_migrate;
   GRANT CONNECT ON DATABASE yomi TO yomi_app;
   \connect yomi
   CREATE EXTENSION IF NOT EXISTS vector;
   CREATE EXTENSION IF NOT EXISTS pg_bigm;
   ```

5. Start it with `./yomi-server serve --config /etc/yomi/config.toml`. Run it as a dedicated user, from systemd or similar.

By default it listens on `127.0.0.1:8080`. From the reverse proxy onward, the steps are the same. Set `trusted_proxies` to `127.0.0.1`.

## For development (mock LLM)

For development, initialize with `init.sh --dev` and add `docker-compose.dev.yml` when starting. This also starts a mock LLM (`tools/mock-llm`) on the internal network and uses it as the embedding endpoint. **Do not use it in production.**

```bash
./init.sh --dev https://yomi.example.test
```

```bash
docker compose -f docker-compose.yml -f docker-compose.dev.yml up -d
```
