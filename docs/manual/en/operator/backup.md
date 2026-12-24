<!-- source-sha256: 106f30fc28c2b5c956c36d94413f7611501831ecbd1d8b591994154b1f094814 -->
# Backup and recovery

These steps have been checked by actually recovering with the official Docker Compose. Even so, **try a recovery once in your own environment.** You cannot rely on a backup you have not tested.

Run the commands in the `deploy` directory.

## What to back up

| Item | How | Notes |
|---|---|---|
| DB | `pg_dumpall` | **`pg_dump` alone is not enough.** The DB role of each workspace is outside the DB, so back up the roles too |
| Media | `./data/yomi/media` | The files themselves are not in the DB. If you use [S3-compatible storage](config.md#s3-compatible-storage-medias3), back them up with the features of that storage (versioning, replication to another bucket and so on) |
| Configuration | `./data/yomi/config.toml`, `./data/postgres-password`, `.env` | These contain secrets |
| Files the configuration points to | The files named in `config.toml` (the S3 secret access key, `secret_file` of the audit log webhooks, `extra_ca_files`, `geoip_database`), and `docker-compose.override.yml` if you have one | Only the ones you use. **If a file named in `config.toml` is missing, the server does not start after a recovery** |
| **Encryption key** | `./data/yomi/encryption.key` | **Keep it somewhere separate from the DB backups** |

**Without the key, the server does not start and the stored secrets (TOTP secrets, webhook secrets, LLM API keys and so on) cannot be read.** If you keep the key and the DB backups in the same place, encryption is pointless when the backups leak. When you rotate the key, update the copy you keep as well.

## Rules to follow

- **Encrypt the backups themselves.** They contain entries, users' email addresses, password hashes and the question log.
- **Also use storage that cannot be overwritten or deleted** (offline, immutable storage and so on). Ransomware encrypts connected backups too.
- **Decide how long to keep them.** Even if you erase the body of a version, it remains in earlier backups. This affects how far you can comply with, for example, a request to delete personal information.

## Taking a backup

```bash
mkdir -p backup
```

```bash
docker compose exec -T db pg_dumpall -U postgres | gzip > backup/db.sql.gz
```

```bash
tar -czf backup/media.tar.gz -C data/yomi media
```

```bash
cp data/yomi/config.toml data/postgres-password .env backup/
```

If you use any of the "Files the configuration points to" in the table above, copy them to `backup` too.

Copy the key to a different place.

```bash
cp data/yomi/encryption.key /another/safe/place/
```

Encrypt the resulting `backup` and move it off the server. For example (`gpg` is just one option):

```bash
tar -cf - backup | gpg --symmetric --cipher-algo AES256 > backup-$(date +%F).tar.gpg
```

Back up the DB first and the media second, so that no file an entry points to is missing. Run this regularly, and set up **a way to notice failures**.

## Recovering

Start from a new server, or from a state where the PostgreSQL volume has been deleted. **Do not run `./init.sh`.** It would create new secrets.

1. Check out the same version of the repository and decrypt the backup. Put `backup` in the `deploy` directory.

2. Restore the files.

   ```bash
   mkdir -p data/yomi data/db-init && chmod 700 data && chmod 755 data/db-init
   ```

   ```bash
   cp backup/config.toml /another/safe/place/encryption.key data/yomi/
   ```

   ```bash
   cp backup/postgres-password data/ && chmod 644 data/postgres-password && cp backup/.env .env
   ```

   ```bash
   tar -xzf backup/media.tar.gz -C data/yomi
   ```

   Also put the "Files the configuration points to" back where they were.

   `.env` holds the ID numbers of the user that runs the container. To run as a different user, change `YOMI_UID` and `YOMI_GID`, and change the owner of `data/yomi` to match.

3. Start only the DB. Leave `data/db-init` empty.

   ```bash
   docker compose build && docker compose up -d --wait db
   ```

4. Restore the DB. You will see one error, `role "postgres" already exists`. This is not a problem.

   ```bash
   gunzip -c backup/db.sql.gz | docker compose exec -T db psql -U postgres -d postgres -q -o /dev/null
   ```

5. Start the server.

   ```bash
   docker compose up -d
   ```

6. Check the result.

   - `curl http://127.0.0.1:8080/healthz` returns `ok`
   - You can log in to the admin UI (if your multi-factor authentication code is accepted, the key is the right one)
   - Your site can read entries
   - Images are shown

Keys and tokens issued after the backup do not work. In the other direction, anything revoked after the backup is valid again. **If you are recovering from an incident, replace them as described in [Incident response](incident.md).**

## What the backup does not cover

- Caches in a CDN or on your site
- Audit logs exported outside the CMS (keep these separately)
