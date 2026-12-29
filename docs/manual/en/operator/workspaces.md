<!-- source-sha256: a94b282a2aba4c538fe0f96d7d044a9ebb9cc3c24c1c804008ff88aef8b7340d -->
# Workspaces and users

## Deploying a template

Deploy a template before you create a workspace. Each [organization](organizations.md) has its own templates, and a deploy takes effect only in the workspaces of that organization. Server administrators and the administrators of that organization can deploy. **The permission to deploy is equivalent to the permission to run code on the server.** Check the functions in a template before deploying it.

### Deploying a bundled sample from the admin UI

A release includes the following three sample templates (`templates/<name>` in the repository). Only these can be deployed from the admin UI, without the CLI.

| Name | Suited to | Content types |
|---|---|---|
| `blog` | Personal and company blogs, content marketing sites | Post (`post`), category, tag, author |
| `docs` | Product documentation | Page (`page`, with a parent page, a sort order and a product version), product version |
| `news` | News sites | Article (`article`, with a reporter, a category and a breaking news flag), reporter, category |

All of them have the locales Japanese and English (Japanese by default). For the fields, see [Templates and the CLI](../developer/templates-and-cli.md#bundled-samples).

1. Open "Server administration" → "Templates". Deploys from here go to the default organization. To deploy to another organization, use "Organization settings" → "Templates" of that organization.
2. In "Site of the public entry URLs", enter the origin of your site (in the form `https://example.com`, without a path). The site part of the entry URLs in the sample (such as `https://example.com/ja/blog/<slug>`) is replaced with this when deploying. Only for trying things out locally, you can also use http, as in `http://localhost:3000`.
3. Press "Check" for the template you want to deploy. This shows what deploying it would do (destructive changes, and registered queries that would break). Nothing changes at this point.
4. If there is no problem, press "Deploy" and reauthenticate (with your multi-factor authentication code).
5. Choose the template when you create a workspace. Workspaces that already use the template are updated immediately.

The list shows when each template was last deployed, and whether it is the same as the bundled one (compared without the site part). When a new release changes a sample, it shows "Differs from bundled", so deploy it again. If you deploy with a different site URL, the URLs of entries change, and the change history and redirects are kept.

If you want to change the form of the URLs or the fields, make your own template based on a sample in `templates/` and deploy it with the CLI (see below).

### Deploying your own template with the CLI

1. In the admin UI, under "Account" → "Personal tokens", issue a token with the "Deploy" scope (you are asked to reauthenticate). It can deploy only to the organization chosen in "Organization to deploy to". You can issue a token used only for deploying without choosing any workspace.
2. Deploy with the CLI ([Templates and the CLI](../developer/templates-and-cli.md#deploying)).

Deploys are recorded in the audit log. When you change a template and deploy it, the change takes effect in every workspace of that organization that uses it. If the migration fails in even one of those workspaces, the whole deploy is canceled and every workspace stays as it was. You can see the state in the workspace list ("Applied", "No schema").

## Creating a workspace

Use "New workspace" in the workspace list, and set the name and the template. Server administrators and the administrators of that organization can create one.

- If there are two or more organizations, the workspace is created in the one chosen in "Organization" in the list. **It cannot be moved to another organization later.**
- Choose the template from those already deployed. Bundled samples that have not been deployed yet (`blog`, `docs`, `news`) are shown but cannot be chosen. Deploy them first with the steps above. If the organization has no deployed template at all, you cannot create a workspace.
- To use a template that has not been deployed yet, choose "Other (enter a name)" and enter its name (`default` if left empty). It is applied when it is deployed.
- If only one template is deployed, that template is used, and neither the field for choosing one nor "Other" is shown. To use another template, deploy it first.

### Switching the template later

You can switch a workspace to another deployed template even if it has entries. Open the workspace and use "Administration" → "Template" (for the steps, see [the chapter for workspace administrators](../editor/workspace-admin.md#switching-templates)).

- Only server administrators, the administrators of that organization, and workspace admins who have been granted the heavy permission "Switch templates" can do this. Only templates of that organization can be chosen. **Only server administrators can grant and remove this permission** (open the workspace and use "Administration" → "Members").
- Data that is not mapped is deleted, and past versions are also converted to the new structure. You can export the data that will be deleted as JSON before switching.
- The switch is recorded in the audit log, and administrators are notified.

Next, invite an admin for the workspace ("Administration" → "Invitations"). Without SMTP, the invitation link is shown on your screen only once, so pass it to that person.

## Deleting a workspace

In the workspace list (or "Workspaces" under "Server administration"), choose "…" → "Delete…" for the workspace. You can also do it from "Danger zone" at the bottom of "Administration" → "Settings" in the workspace. Server administrators and the administrators of that organization can delete it. Organization administrators use "…" under "Organization settings" → "Workspaces" instead of the list.

1. To confirm, enter the exact name of the workspace.
2. Press "Delete workspace" and reauthenticate (with your multi-factor authentication code).

- **It is deleted immediately and completely, and this cannot be undone.** Entries, versions, media files, delivery API keys, webhooks, memberships, invitations and settings are deleted, along with the workspace's DB schema and role. Delivery also stops immediately. The only way back is to recover from a backup ([Backup and recovery](backup.md)). If you need one, take a backup before deleting.
- User accounts remain (only the memberships are removed). The workspace is removed from personal tokens.
- Audit log rows are not deleted, and remain until the end of the normal retention period. The deletion is recorded in the organization's audit log, and appears under "Organization settings" → "Notifications" and "Server administration" → "Notifications".

## Limits

There are limits that apply from the start, so that one workspace does not use up the resources of the instance. They cannot be set to "no limit".

| Limit | Where it is set |
|---|---|
| Delivery API requests | [`[delivery]`](config.md#delivery-api-delivery) |
| Answers | [`[answer]`](config.md#answer-api-answer) |
| Size of media files, and total media size | [`[media]`](config.md#media-media) |
| Memory and time for embedded JS | [`[scripts]`](config.md#embedded-js-scripts) |

There is one set of these values for the instance. For the total media size, you can also set a ceiling for each workspace with "Media size" under "Budget" in the workspace.

If several companies use the server, also set limits on the totals of each organization ([Organization limits](organizations.md#limits)).

## Budget ceilings

A ceiling is the highest limit that a workspace can set for its budgets (visitor answers, editor assist and embeddings). LLM charges normally go to the instance's key, so a server administrator decides the ceilings (organization administrators can also change them, within the range below).

- Set them for each workspace, by opening the workspace and using "Ceiling" under "Budget". With "Default", the [default in the configuration file](llm.md#default-budget-ceilings) applies (0 if there is none).
- If the ceiling is 0, the workspace does not call the LLM.
- Workspace admins set their limits within the ceilings.
- Organization administrators can also change the ceilings of their organization's workspaces. They can raise them up to the organization's limit for items that have one, and up to the default in the configuration file for items that do not.
- Changes are recorded in the audit log.

## Users

"Server administration" → "Users" lists all users. With "Issue a password reset" and "Issue an MFA reset", you can issue a link for the person. There is no operation for setting a new password directly.

### Recovering a server administrator

Server administrators cannot be recovered over the network. Run these on the server itself. Both revoke all of the person's sessions.

Set a new password (the new password is shown only once):

```bash
docker compose exec yomi yomi-server reset-password --config /data/config.toml --email you@example.com
```

Remove multi-factor authentication:

```bash
docker compose exec yomi yomi-server reset-mfa --config /data/config.toml --email you@example.com
```

Both commands revoke all of the person's sessions and personal tokens and all pending invitations they sent, and also remove their links to external accounts (so that nothing an attacker created remains after a takeover. People who use SSO need to log in again and link their account again. Send the invitations again if they are still needed). However, for a person without a password (someone who logs in only with SSO), `reset-mfa` keeps their oldest link, because they have no other way to log in. If the older IdP can no longer be used, set a password with `reset-password`.

Stop one person from logging in (someone who has left, or whose account may have been taken over. All their sessions and personal tokens and all pending invitations they sent are revoked too):

```bash
docker compose exec yomi yomi-server disable-user --config /data/config.toml --email someone@example.com
```

To undo this, use `enable-user`.

We recommend having at least two server administrators. Use `create-server-admin` to add one too.

## Requiring multi-factor authentication for everyone

This is on by default (`[auth] mfa_required_for_everyone`). If you turn it off, it becomes optional for roles other than administrators. **We recommend leaving it on.** The CMS does not bundle a list of commonly used passwords, so this and [checking for breached passwords](config.md#checking-for-breached-passwords-authbreached_passwords) are the protection against leaked passwords.
