<!-- source-sha256: ef12c78096ba134ed5355ac82daf139f5735066453ba88891c47056f7ff04a25 -->
# Organizations

An organization is the unit for dividing one server between several companies or departments. Workspaces, members, templates, limits, single sign-on and audit logs are kept separately for each organization.

- Installing the CMS creates one "default organization". **If only one company uses the server, you can keep just the default organization.** While there is only one organization, the field for choosing an organization is not shown.
- Every workspace belongs to exactly one organization. **It cannot be moved to another organization later.**
- The system assumes that administrators of different organizations do not trust each other. They cannot see that other organizations exist, or who their members are. One person can belong to several organizations.

This chapter covers operations that only server administrators do. Managing the inside of an organization (invitations, creating workspaces, the single sign-on provider and so on) can be left to its administrators ([the chapter for organization administrators](../editor/organization-admin.md)).

## Creating an organization

1. Under "Server administration" → "Organization", use "New organization" to create one with an "Organization name" and a "Short name". The short name is used in the organization's login URL (`<public_url>/admin/login?org=<short name>`). It can have up to 64 lowercase letters, digits and hyphens (it cannot start or end with a hyphen).
2. "Invitations" in the "Organization settings" of the new organization opens. To open the settings later, press "Settings" in the list of organizations.
3. Invite the first person. Without SMTP, the link is shown on screen only once, so pass it to that person.
4. When they have accepted, make them an organization administrator under "Administrators". They need to set up multi-factor authentication to do administrative operations.
5. Set the "Limits" described below.

Server administrators can open the "Organization settings" of any organization. The "Basics and limits" tab is shown only to server administrators.

## Limits

Under "Organization settings" → "Basics and limits" → "Limits", you set limits on the totals for the whole organization. All of them start as "No limit". **If several companies use the server, we recommend setting them** (so that one company does not use up the server's resources or run up the LLM charges).

| Limit | When it is reached |
|---|---|
| Number of workspaces | No new workspace can be created |
| Answers to visitors, assistance for editors, embeddings (tokens per month) | The LLM is not called for that budget in any workspace of the organization, even if the workspace's own budget is left |
| Total media size (GB) | New uploads are refused |

- Tokens are counted as input and output together, per calendar month in UTC. Embeddings of visitors' searches and questions are counted separately, with the same limit as "Embeddings".
- Setting a limit below the current amount does not delete anything that exists.
- Organization administrators can raise the ceiling of each workspace up to the limits you set here. For items without a limit, they can go up to the default in the configuration file. Only server administrators can go higher ([Budget ceilings](workspaces.md#budget-ceilings)).
- The ceilings may add up to more than the organization's limit. Whether calls are stopped depends on the amount actually used.
- You can see the current amounts on the "Usage" tab.

## Email domains

Under "Basics and limits" → "Email domains", you assign the domains for which the organization's single sign-on may create accounts automatically. Only server administrators can assign them.

- **Assign only domains that you have confirmed belong to the organization.** Through their own IdP, the organization's administrators can claim any email address in the assigned domains.
- The match is exact. Subdomains are not included.
- A domain can be assigned to only one organization. One organization can have up to 100.
- Domains listed in [`jit_domains`](config.md#sso-authoidc) in the configuration file cannot be assigned. If you add a domain to `jit_domains` after assigning it, the configuration file takes priority, and the organization's single sign-on stops creating accounts for it (there is a warning in the server log at startup).
- Removing a domain keeps the existing accounts and memberships.

The provider itself is set by the organization's administrators. They do not need permission from a server administrator. However, **to connect to an in-house IdP, add its host to [`workspace_internal_destination_exceptions`](config.md#outbound-traffic-egress) in the configuration file.** Otherwise, it is refused with `destination_not_allowed` when the organization administrator saves it.

## Allowing LLM settings

Whether an organization may use its own LLM endpoint and API key is decided under "Basics and limits" → "LLM connection settings". It is off at first. Only the endpoints allowed in the configuration file can be chosen ([LLM settings](llm.md#endpoints-per-organization-and-workspace)).

**Withdrawing the permission deletes the organization's settings, including its API key.** In workspaces that use the organization's embedding model, semantic search may stop until their embeddings are created again.

## Changing the name and short name

Change them under "Basics and limits" → "Basics". **If you change the short name, the previous login URL stops working.** Invitation links that were already sent can also no longer be accepted through the organization's single sign-on. Tell the organization's members the new URL.

## When switching single sign-on causes problems

If an organization administrator changes the provider (IdP) to another one or removes it, people can no longer log in through the accounts they had linked at the previous provider. People who can log in another way (such as with a password) can link their account again themselves.

For people with no other way, a server administrator uses "Issue a password reset" under "Server administration" → "Users". The person sets a password, logs in, and links their account again under "Account" → "Security". When the reset is completed, all of that person's sessions and personal tokens are revoked, and all their links to external accounts are removed (including those of other organizations).

Accounts are never linked again automatically just because the email address is the same.

### When nobody can get into an organization that requires single sign-on

Organization administrators can [require single sign-on](../editor/organization-admin.md#requiring-single-sign-on). If the IdP is down or its settings no longer match, nobody except exempt people can get into the organization. Server administrators are not affected, so you can turn the requirement off with "Stop requiring single sign-on" under "Organization settings" → "Single sign-on". **People can then get into the organization in other ways, such as with a password.** When the problem is fixed, ask an organization administrator to turn it on again (a server administrator also needs to log in with the organization's single sign-on to turn it on).

## Deleting an organization

Use "Delete organization" at the bottom of "Basics and limits". To confirm, enter the name of the organization and reauthenticate.

- **The organization's workspaces are also deleted immediately and completely, with their entries, media, delivery API keys and templates. This cannot be undone.** Take a backup first ([Backup and recovery](backup.md)).
- User accounts remain. Audit logs remain until the end of the retention period.
- The default organization cannot be deleted.
- If it fails partway, run it again **while staying on that page**, and it continues from where it stopped. If you leave the page, the partly deleted organization no longer appears in the list.
