<!-- source-sha256: 24920a3e5b59e41f6b7b06685ecea9fe7b71eeed7b4dbd61cba26d59ffb2504c -->
# For organization administrators

An organization is a unit that groups workspaces and members (such as a company or a department). Organization administrators manage the organization from "Organization settings" in their account menu. If you are an administrator of several organizations, choose one in "Organization" at the top of the screen. Server administrators open it from "Server administration" → "Organization".

- You need to set up multi-factor authentication to do administrative operations. If you log in with single sign-on, you need a passkey registered in this CMS. Before sensitive operations, you are asked to "Confirm it's you".
- Creating and deleting organizations, setting an organization's limits and assigning email domains are done by server administrators ([Organizations](../operator/organizations.md)).

## What you can and cannot do

Organization administrators can manage every workspace of the organization, even without a role in it (settings, members and invitations, keys, webhooks, budgets, the audit log, templates, deletion and so on).

**You cannot read or write entries as you are.** First give yourself a role with "Give myself a role" under "Organization settings" → "Workspaces". This is recorded in the audit log of that workspace, and the workspace's administrators are notified. The role stays even if you stop being an organization administrator.

The following also involve entries or visitors' questions, so you cannot manage them until you give yourself the Admin role.

- The question log settings (to view the question log, you must also grant yourself the permission "View the question log")
- Hook secrets
- The setting for the period in which deleted entries can be restored
- Turning "MCP drafts" on or off
- The "Link and source checks" settings

## Members and invitations

- **Inviting**: Under "Invitations", enter an email address and invite the person. When they accept, they become a member of the organization. The link expires (after 30 minutes by default. The server's settings can change this). If it has expired, invite the person again. This alone does not let them use any workspace, so next invite them from "Administration" → "Invitations" of the workspace, choosing a role.
  - You can also invite them to the workspace first. When they accept, they become a member of the organization too.
  - You cannot invite anyone if SMTP is not set up on the server. Ask a server administrator.
- **Removing from the organization**: Use "Remove from organization" under "Members". The person is also removed from all workspaces of the organization. Their account, and their entries and versions, remain. You cannot remove someone who is the only admin of a workspace, or the last administrator of the organization. Make someone else an admin first.
- **Resetting a password or multi-factor authentication**: You can issue a reset from "Members" (the link expires after the same time as an invitation). It is issued only for **people who belong only to organizations and workspaces that you manage**. It is not issued for anyone else or for server administrators, and the screen and the audit log look the same as when it is issued. If the link does not reach the person, ask a server administrator. Also ask a server administrator when SMTP is not set up on the server, and for a password reset for someone who logs in only with single sign-on.

### When someone leaves

**Stopping their account at the IdP is not enough. Remove them from the organization too.** Personal tokens they issued and sessions they are logged in to keep working until they expire, even after the IdP account is stopped. People who have a password can also log in with it (if you [require single sign-on](#requiring-single-sign-on), they cannot use this organization that way). Once you remove them from the organization, they can no longer get into this organization in any way.

Workspace API keys keep working after you remove someone. Replace any key they may have kept a copy of.

## Adding and removing organization administrators

Under "Administrators", choose one of the organization's members and press "Make administrator". To undo this, use "Remove administrator". Their membership in the organization and their workspace roles remain.

An organization needs at least one administrator. You cannot remove the last one. We recommend having two or more.

## Workspaces

"Workspaces" shows all workspaces of the organization.

- **Creating**: First deploy a template to the organization under "Templates", described below. There may be a limit, set by a server administrator, on how many you can create.
- **Open settings**: This opens the "Administration" screens of that workspace ([For workspace administrators](workspace-admin.md)).
- **Deleting**: You need to enter the name and confirm your identity. The workspace is deleted immediately and completely, and this cannot be undone ([Deleting a workspace](../operator/workspaces.md#deleting-a-workspace)).

A workspace cannot be moved to another organization.

## Templates

Each organization has its own templates (the structure of entries). What you deploy here takes effect only in the workspaces of this organization.

- **Bundled samples**: Deploy them on screen from "Bundled templates". The steps are the same as in [the chapter for server administrators](../operator/workspaces.md#deploying-a-bundled-sample-from-the-admin-ui).
- **Your own templates**: A developer deploys them with the CLI ([Deploying](../developer/templates-and-cli.md#deploying)). An organization administrator issues the personal token for deploying, under "Account" → "Personal tokens", by choosing the "Organization to deploy to". **Anyone who has the token can change the structure of the organization's workspaces and put code on the server that runs there.** Be careful who you give it to. If you stop being an organization administrator, that token can no longer deploy.
- **Switching**: To change a workspace's template to another one, use "Administration" → "Template" in that workspace ([Switching templates](workspace-admin.md#switching-templates)). The export of the data to be removed contains the text of entries, so you need a role of your own.

## Usage and allocation

"Usage" shows the totals for all workspaces of the organization, and the organization's limits. **When a limit is reached, the features that use that budget stop in every workspace of the organization, even if a workspace still has budget left.** It resumes when the next month (UTC) starts, or when a server administrator raises the limit. Media storage does not reset when the month changes. Delete media you do not use, or ask for a higher limit.

From "Allocation to workspaces", open the "Budget" of each workspace and set the "Ceiling". The ceiling for media storage is also set here.

- You can raise a ceiling up to the organization's limit. For items without a limit, you can go up to the server's default. To go higher, ask a server administrator.
- The allocations may add up to more than the organization's limit.

## LLM settings

Under "LLM", you decide which LLM the organization's workspaces use.

- **Organization's LLM connection**: Only when a server administrator allows it, you can choose from the allowed endpoints and set the organization's API key and models. Items you do not set use the server's settings. A saved key cannot be shown later.
- **Forbid LLM settings per workspace**: This forbids workspaces from using their own endpoints and models, for the whole organization. **Forbidding this deletes the settings that workspaces have saved, including their API keys.** This cannot be undone.
- **Embedding model**: If you change it, saving alone does not switch to it. Check the estimates for the workspaces it applies to, and then start the switch for all of them together. Until everything is ready, search uses the previous model. Creating the embeddings again uses the "Embedding budget" of each workspace. Workspaces that have chosen their own embedding model are not included.

If you change the endpoint, stop using the settings or forbid settings per workspace, the previous embedding model can no longer be called, and semantic search may stop until the switch is finished (keyword search continues).

## Single sign-on

This lets people log in with an account at the organization's IdP (OpenID Connect). An organization has one provider.

### Setting it up

1. Note the "Redirect URI" shown under "Single sign-on" (`<public_url>/api/admin/session/oidc/organizations/<organization ID>/callback`).
2. Create a client (app) at the IdP, and register that URL as its redirect URI.
3. Enter the "Issuer URL", "Client ID" and "Client secret", and save. The secret cannot be shown later. An in-house IdP needs permission from a server administrator.
4. Tell the people in the organization the "Sign-in URL" (`<public_url>/admin/login?org=<short name>`). The normal login screen does not show a button for the organization.

Saving alone does not check that the IdP can be reached. Before you tell people, link your own account and try logging in.

### Who can log in

| Person | How to start |
|---|---|
| A member of the organization who already has an account | Log in another way (such as with a password), and press "Link your organization account" in "External accounts" under "Account" → "Security" |
| Someone who already has an account but is not a member of the organization | Get an invitation, log in another way and accept it, and then link the account |
| Someone without an account whose email address is in an assigned domain | Log in for the first time from the sign-in URL, or accept an invitation. This creates an account and makes them a member of the organization |
| Anyone else without an account | Open the invitation link, set a password and accept, and then link the account |

- If the organization [requires single sign-on](#requiring-single-sign-on), invitations are accepted differently.
- Server administrators assign the domains. The assigned domains are shown under "Who can sign in".
- If the IdP does not mark the email address as verified (`email_verified` in the ID token is not true), an account can be neither created nor linked.
- An existing account is not linked just because the email address is the same.
- Someone removed from the organization cannot log in even if the link remains. To let them use it again, invite them again.

### Restrictions when you log in this way

When you log in with the organization's single sign-on, you can use **only that organization**. This is also true for people who belong to other organizations and for server administrators. It prevents the people who manage the IdP from getting into other organizations.

To do the following, log in again another way.

- Using workspaces of other organizations, accepting invitations from other organizations, and server administration
- Linking and unlinking external accounts
- Changing your password

To change multi-factor authentication, you need to confirm with a passkey, authenticator app or recovery code of this CMS. Logging in at the IdP alone is not enough to change it. If you have a passkey, you need to confirm with a passkey before you add or remove one. If you have not set up multi-factor authentication yet, log in with a password or another way to set it up (only people with no other way to log in can register their first passkey).

Personal tokens you issue also work only within that organization.

### Changing or removing the provider

| What you change | What happens |
|---|---|
| Only the secret | Nothing stops. Use this when you have rotated the secret at the IdP |
| The issuer or the client ID | Everyone logged in this way (including you) is logged out. Personal tokens issued while logged in this way also stop working. You also need to enter a new secret |
| Removing the provider | Same as above. The links remain, so if you set up the same IdP again, they work again |

While you [require single sign-on](#requiring-single-sign-on), you can change only the secret.

**If you change to a different IdP, everyone has to link their account again.** Before changing it, check the following.

1. The administrators, including you, can log in another way, such as with a password.
2. You have told a server administrator who has no other way to log in. The server administrator issues a password reset, and the person logs in and links their account again ([When switching single sign-on causes problems](../operator/organizations.md#when-switching-single-sign-on-causes-problems)).

To link your account again, press "Link your organization account again" under "Account" → "Security". If the issuer URL has not changed, remove the current link first.

### Requiring single sign-on

When you turn on "Require single sign-on" under "Single sign-on", **only people logged in with this organization's single sign-on can use the organization and its workspaces.** People logged in with a password, or with single sign-on for the whole server, see only the organization's name and how to get access.

- Server administrators are not affected. If the IdP is down and nobody can log in, a server administrator can turn the requirement off for you.
- Nothing changes in other organizations.
- **Workspace API keys keep working**, because public sites use them to fetch entries.

#### Turning it on

1. Link your own account, and register a passkey in this CMS.
2. Under "Exemptions" (see below), exempt the people who have no account at the IdP, such as outside collaborators.
3. Log in again from the "Sign-in URL". Only an administrator logged in this way can turn it on, to make sure that you do not lock yourself out (this also applies to server administrators).
4. Press "Require single sign-on", check the numbers shown, and confirm your identity with your passkey.

| Number shown | After you turn it on |
|---|---|
| Sessions and personal tokens that stop working | They stop working in this organization immediately. For tokens used in CI and so on, log in this way and issue new ones |
| Members who have not linked their organization account | They cannot use the organization until they link it. Tell them to link it beforehand |
| API keys that keep working | If someone who left the organization may have kept a copy of a key, replace it under "Delivery API keys" in each workspace |

An organization administrator logged in this way, or a server administrator, can turn it off. The sessions and personal tokens that had stopped working then work again if they have not expired.

While it is on, you cannot change or remove the IdP connection. You can change only the client secret.

#### Exemptions

You can exempt members who have no account at the IdP, for a limited time. Exempt people log in with a password, for example, and can use the organization **only after confirming with a passkey registered in this CMS** (an authenticator app or a recovery code is not enough).

- Administrators logged in with this organization's single sign-on, and server administrators, can add, extend and revoke exemptions. You cannot exempt yourself.
- An exemption lasts 90 days by default and at most one year. To continue it, use "Change expiry". When it expires, the person is no longer exempt.
- Personal tokens issued before the exemption do not work. Ask the person to confirm with a passkey and issue new ones after you exempt them.
- To exempt someone who is not a member yet, choose "Exempt from required single sign-on" when you invite them under "Invitations".
- Adding, extending and revoking exemptions is recorded in the organization's audit log.

When you remove an administrator or a member, the exemptions that person decided are shown as well. The selected ones are revoked at the same time. Clear only the people who should keep access.

#### Invitations

Invitations to an organization that requires single sign-on can be accepted only through its single sign-on, except for invitations with an exemption.

- **People without an account**: Only people whose email address is in an assigned domain can accept with their organization account. Invite anyone else with an exemption.
- **People who already have an account**: They log in the usual way, open the invitation link, and press "Link your organization account and accept".
- An IdP account that is already linked to a different account cannot be linked. Ask the person to log in to that account and unlink it first.

## Notifications

"Notifications" shows events of the organization from the last 7 days only (such as a spike in failed logins, an LLM budget reaching the organization's limit, and changes to single sign-on). "Mark as read" only removes an item from your own list, and the record stays in the audit log. Notifications about each workspace appear in "To do" for the administrators of that workspace.

## Audit log

Under "Audit log", you can see the operations on the organization and the records of all its workspaces. You can filter by kind of operation, by who did it and by period, and download the records (up to 10,000). A column in the list shows which workspace a record belongs to. A "reset accepted" record looks the same even when the reset was not issued because the person is out of scope. To find out whether it was issued, ask a server administrator. The text of entries and questions is not included. Even administrators cannot edit or delete records.

With "Export destinations", you can send the records to an external webhook. Each organization can have up to 5. Only records made after the destination was created are sent. If delivery keeps failing for 7 days, it stops, so fix the destination and then press "Resume". For how to build the destination, see [Receiving webhooks](../developer/webhooks.md#audit-log-export-destinations).
