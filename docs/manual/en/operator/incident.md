<!-- source-sha256: 33b8924a785ce28eea345111525e3a998ee15f476bef10c7a05cbca74490873f -->
# Incident response

These are the steps to take when you think something has leaked or been taken over. **If in doubt, stop things first, and then preserve the records.**

## What to do first

1. **Preserve the records**: Note what you noticed and when. Copy the server logs and the audit log before they disappear.
2. **Work out the scope**: What leaked (see the table below), which workspaces are affected, and whether personal information is involved.
3. **Stop and replace**: Follow the table below.
4. **Tell people**: See [Who to tell](#who-to-tell).
5. **Fix the cause**: Consider taking the service offline until it is fixed. If you suspect a vulnerability, report it to the contact in `SECURITY.md`.

## What to replace

| What may have leaked | What to do |
|---|---|
| Someone's account | Run `reset-password` on the server. If their multi-factor authentication may have been changed too, also run `reset-mfa`. Both immediately revoke sessions, personal tokens and the pending invitations the person sent, and also work for people who are not server administrators. To stop them from logging in at all, use `disable-user` ([commands](workspaces.md#recovering-a-server-administrator)). **Issuing a reset in the admin UI does not end their sessions until the person completes the reset** |
| One delivery API key | Revoke it under "Administration" → "Delivery API keys" and issue a new one |
| Many delivery API keys | [Rotate all of them](#rotate-all-delivery-api-keys) |
| Sessions or personal tokens | [Revoke all of them](#revoke-all-sessions-and-personal-tokens) |
| A webhook signing secret | "Rotate secret" under "Administration" → "Webhooks" (the old secret is also used for signing for 24 hours. If it is urgent, delete the webhook and register it again) |
| The LLM API key of an organization or a workspace | Revoke it at the provider and enter a new key ("Organization settings" → "LLM" for an organization, "LLM settings (this workspace)" under "Budget" for a workspace) |
| The client secret of an organization's IdP | Create a new one at the IdP, and enter it under "Organization settings" → "Single sign-on" |
| An organization's IdP itself | An organization administrator or a server administrator presses "Remove the provider" under "Organization settings" → "Single sign-on". This revokes all sessions of people who logged in through it, and all personal tokens issued in those sessions. If the organization requires single sign-on, press "Stop requiring single sign-on" first |
| The configuration file (DB passwords, the key in `[llm]`, the SMTP password and so on) | Replace each value and restart. For the DB passwords, follow the steps below |
| The encryption key | [Rotate the key](#rotate-the-encryption-key). **Treat the secrets it encrypted (LLM keys, webhook secrets, the signing keys for published versions and so on) as leaked, and replace them too** |
| The signing keys for published versions (for example, when the encryption key and the DB leaked together) | [Rotate the signing keys](#rotate-the-signing-keys) |
| A DB backup | Users' passwords are hashed, but entries and the question log can be read. Consider how to handle the personal information |
| The server itself | Build another server, recover from a backup you trust, and replace **everything above** |

## Emergency commands

You can run these only on the server itself. They are not available through the admin API over the network. Each run is recorded in the audit log.

### Revoke all sessions and personal tokens

This revokes all of the following. Everyone has to log in again, and pending invitations have to be sent again.

- Sessions (including those in the middle of multi-factor authentication) and personal tokens
- Unused links for password and multi-factor authentication resets
- Pending invitations
- Preview links in all workspaces

```bash
docker compose exec yomi yomi-server revoke-all-sessions --config /data/config.toml --yes
```

### Rotate all delivery API keys

The old values stop working immediately. The new values are shown only once, one per line (workspace ID, key ID, name and new key, separated by tabs). **Your sites cannot read the delivery API until you change their settings.** Use `--workspace <ID>` to limit this to one workspace.

```bash
docker compose exec yomi yomi-server rotate-api-keys --config /data/config.toml --yes
```

### Rotate the signing keys

This rotates the keys for signatures on published versions ([Signatures on published versions](../developer/signing.md)). Use it when a private signing key may have leaked (for example, when the encryption key file and the DB, or backups of both, leaked together).

It does the following for each workspace.

- Records the retirement time on the key in use, and deletes its private key. The public key stays published.
- Creates a new key. Anything published after this is signed with the new key.
- Records it in the audit log and notifies administrators.

Workspaces that have no key yet (for example, because nothing has ever been published) are skipped. At the end, it shows the number of keys rotated, and one line for each (workspace ID, retired key ID and new key ID, separated by tabs). Use `--workspace <ID>` to limit this to one workspace.

```bash
docker compose exec yomi yomi-server rotate-signing-keys --config /data/config.toml --yes
```

- Signatures made before the rotation can still be verified with the retired public key. You do not need to change your site's settings.
- **Someone who has the leaked key can make signatures with a `signedAt` earlier than the retirement time.** If you think a key has leaked, do not treat signatures made with that key (`keyId`) as reliable.
- The response with the list of keys has `max-age=60`, so it can take up to about 60 seconds for the new key to reach the verifying side.

### Rotate the encryption key

1. Add a new version of the key to the key file.

   ```bash
   docker compose exec yomi yomi-server add-encryption-key --config /data/config.toml
   ```

2. Restart the server. New secrets are encrypted with the new key.

   ```bash
   docker compose restart yomi
   ```

3. Encrypt the stored secrets again. The key versions in use are shown. You can run this as many times as you like.

   ```bash
   docker compose exec yomi yomi-server reencrypt-secrets --config /data/config.toml --yes
   ```

4. Remove the old version of the key and restart. If any value still uses the old version, the command is refused.

   ```bash
   docker compose exec yomi yomi-server remove-encryption-key --config /data/config.toml --version 1 --yes
   ```

   ```bash
   docker compose restart yomi
   ```

5. **Replace the key file in your backup storage with the new one** ([Backup and recovery](backup.md)).

SSO logins that were in progress have to be started again.

### Change the DB passwords

1. Change them in the DB.

   ```bash
   docker compose exec db psql -U postgres -c "ALTER ROLE yomi_app PASSWORD '<new value>'"
   ```

   ```bash
   docker compose exec db psql -U postgres -c "ALTER ROLE yomi_migrate PASSWORD '<new value>'"
   ```

2. Change `password` in `[database]` and `[migration_database]` in `config.toml` to the same values, and restart.

Use random values of at least 16 characters. They stay in your shell history, so delete them from it afterwards.

## Investigating

- Use the audit log ("Server administration" → "Audit log", and the export destinations) to see who did what and when.
- The login history of each user (IP address, browser, country) covers 90 days.
- Notifications about a sudden increase show the IP addresses and accounts with the highest counts.

## Who to tell

- **Affected users, and workspace and organization administrators**: Tell them what happened and what you want them to do (change their password and so on).
- **Visitors to your site**: When the question log or personal information is involved.
- **When you suspect a vulnerability**: The contact in `SECURITY.md`.

### About the Act on the Protection of Personal Information (Japan)

Under Japan's Act on the Protection of Personal Information, certain leaks of personal data and similar incidents **must be reported to the Personal Information Protection Commission, and the people concerned must be notified**. This applies, for example, when sensitive personal information is included, when there is a risk of financial damage, when the incident may have been caused with a wrongful purpose, or when more than 1,000 people are affected. There are deadlines (a preliminary report within about 3 to 5 days of discovery, and a final report within 30 days in principle, or 60 days when a wrongful purpose is possible).

**This is the responsibility of the business that operates the CMS.** Check the latest requirements in the guidance of the Personal Information Protection Commission, and consult a professional if necessary. If you have visitors or users outside Japan, check the laws of their countries too.

The places in the CMS that can contain personal information are user accounts (email address, display name), the login history (IP address, browser, country), the question log (free-form text that cannot be masked), and the bodies of entries and media.

## Preparing in advance

- Take [backups](backup.md) and practice recovery. Keep the encryption key in a separate place.
- Have at least two server administrators. Store the recovery codes.
- Set up [audit log export](monitoring.md#exporting-the-audit-log) and a place to receive notifications.
- Print these steps, or keep them somewhere other than the server.
- Decide who makes decisions and who contacts whom.
