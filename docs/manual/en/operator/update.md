<!-- source-sha256: 767e6ecb28bc8eff3d2a8b1872f49023ffb7f73a488450769bf9b7a8c12a29db -->
# Updating

## Version rules

Everything in a release (the server, the CLI and the Nuxt module) has the same version number. Security fixes are released only for the latest minor version (`SECURITY.md`). Check the changes in the release notes.

## How to update

1. **Take a backup first** ([Backup and recovery](backup.md)). A backup is the only way to return to the previous version.

   If you are updating from before the release that removed template versions, first check on the current server that no workspace in the workspace list shows "Migration pending". If any remain, the new server stops the DB migration at startup (`some workspaces are waiting for a schema migration`). In that case, go back to the old version, fix your site's queries or the entries, deploy again until none shows it, and then update again.
2. Check out the new tag.

   ```bash
   git fetch --tags && git checkout v1.0.1
   ```

3. Build and restart. Run this in `deploy`.

   ```bash
   docker compose build && docker compose up -d
   ```

   If you use the released image, change the version in [`docker-compose.override.yml`](install.md#using-the-released-image-with-the-official-compose), then run `docker compose pull yomi` followed by `docker compose up -d`.

4. Check the result.

   ```bash
   curl http://127.0.0.1:8080/healthz
   ```

   ```bash
   docker compose logs --tail 50 yomi
   ```

5. Change the CLI and the Nuxt module to the same version, and rebuild your site ([For developers](../developer/getting-started.md)).

The server migrates the shared part of the DB automatically at startup. There is a short outage during the update. If you run several processes, also stop all of them before starting the new version (so that the old and new versions never run at the same time. See [Running several processes](scaling.md)).

If a long query or a backup is using the tables, the migration gives up after waiting 10 seconds and startup stops (the log shows `gave up waiting for a database lock`). The official Docker Compose setup restarts the server automatically, so it starts once the tables are free. If you run it another way, start the server again after the query or backup ends. Do not run an update and a backup at the same time.

If you update from a version without signatures on published versions ([Signatures on published versions](../developer/signing.md)), a background process signs the currently published versions one by one after startup. Until it finishes, `versionSignature` in the delivery API is `null` for some entries.

If you update from a version without link and source checks, the server starts checking the external links in published entries right after startup ([Configuration](config.md#link-and-source-checks-link_check)). If your network restricts outbound traffic, look at this first.

If you update from v1.0.0-rc.9 or earlier, the first startup also erases, from published and scheduled versions, the values of fields and the contents of entries whose content types were removed by earlier deploys ([Destructive changes](../developer/templates-and-cli.md#destructive-changes)). Schedules of entries whose content type was removed are cancelled. Values that became unreadable because a field's type was changed earlier stay in past versions. This cannot be undone. If you plan to add any of them back under the same name and use the old values, add them on the current server before you update.

## Converter updates

When a new version changes how entry bodies are converted, the bodies may be converted again one by one after startup. Delivery continues with the old conversion in the meantime. If embeddings have to be created again, this is done within each workspace's embeddings budget.

## Updating PostgreSQL

The official image is PostgreSQL 18 (16 up to v1.0.0-rc.4). The oldest version the CMS supports is 16, so you can keep using your own PostgreSQL 16 or 17.

To move to a new major version, restore into a new volume. You cannot open an existing volume with a new major version. The major version of the official image is not raised automatically (Dependabot is also configured not to raise it).

### Moving from PostgreSQL 16 to 18

These are the steps for moving from the official Docker Compose up to v1.0.0-rc.4 (PostgreSQL 16, volume `pgdata`). The 18 image keeps its data in a different location, so the new Compose uses a separate volume, `pgdata18`. The old volume is not deleted, so you can return to the previous version if something goes wrong.

1. **While still on the previous version**, stop the CMS and dump the whole DB.

   ```bash
   docker compose stop yomi
   docker compose exec -T db pg_dumpall -U postgres > yomi-pg16.sql
   ```

   The dump contains the password hashes of the DB roles and the contents of entries. Delete it securely when you are done.
2. Switch to the files of the new version (everything in `deploy/`) and start only the DB. This creates an empty PostgreSQL 18 in the new volume (if `./data/db-init` is still there, the roles and the DB are created too).

   ```bash
   docker compose up -d --build --wait db
   ```
3. Load the dump. Lines with `already exists` come from trying to create roles and DBs that are already there. They are not a problem.

   ```bash
   docker compose exec -T db psql -U postgres -q -f - < yomi-pg16.sql
   ```
4. Start the CMS, and check in the admin UI that all entries and workspaces are there.

   ```bash
   docker compose up -d
   ```
5. After checking, delete the old volume (check its name with `docker volume ls` first. For example: `docker volume rm yomi_pgdata`).
