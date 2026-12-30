<!-- source-sha256: 7a0dbd3d493b9ed875dd4fc9892e69d53156611487bdeb0c8beb0f6062064ccc -->
# Roles and permissions

## Positions in the instance

| Position | What they can do |
|---|---|
| Server administrator | Create and delete organizations, set organization limits and assign domains, manage all organizations, create and delete workspaces, deploy and switch templates, list all users, see the instance's audit log and notifications, start a switch of the embedding model, and set ceilings. They can also operate workspaces they do not belong to, and those operations are recorded in the audit log of that workspace. They cannot view a question log unless they are a member and have been granted the permission |

## Positions in an organization

A user can belong to several organizations. Whether they are an administrator is decided for each organization.

| Position | What they can do |
|---|---|
| Organization administrator | Manage the organization's members and invitations, grant and remove organization administrator status, create and delete workspaces, deploy and switch templates, set ceilings within the organization's limits, change the organization's LLM settings (when a server administrator allows it), set the single sign-on provider and require single sign-on, and see the organization's audit log and notifications. They can manage the organization's workspaces without a role in them. **To read or write entries, or to change the question log settings, hook secrets, the period in which deleted entries can be restored, or the link check interval, they must give themselves a role** (this is recorded in the audit log, and the workspace's administrators are notified). Viewing the question log also requires the heavy permission |
| Organization member | Belonging to the organization is not enough to use its workspaces. A role is needed in each workspace |

Organization administrators can do these operations only in the admin UI. The only one they can do with a personal token is deploying templates.

## Workspace roles

A user can belong to several workspaces, and has a role in each one.

| Operation | Admin | Editor | Author | Viewer |
|---|---|---|---|---|
| View entries and drafts | Yes | Yes | Yes | Yes |
| Create and edit entries (including other people's) | Yes | Yes | Yes | |
| Request a review | Yes | Yes | Yes | |
| Publish, schedule publication, schedule the end of publication, unpublish, send back a review | Yes | Yes | | |
| Delete entries | Yes | Yes | | |
| See the results of link checks | Yes | Yes | Yes | Yes |
| Receive link check notices and use "Mark as seen" | Yes | Yes | Yes | |
| Stop checking a link, check links now | Yes | Yes | | |
| Publish as a correction, record verification (permission `corrections`) | Yes | Yes | If granted | If granted |
| Take over editing (permission `takeOverEditing`) | Yes | Yes | If granted | If granted |
| Policy switches (permission `policySwitches`) | Yes | If granted | If granted | If granted |
| LLM connection and budget, answer settings, AI assist settings (permission `manageLlm`) | Yes | If granted | If granted | If granted |
| View the question log (permission `viewQuestionLog`) | If granted | If granted | If granted | If granted |
| View the list of members (`canViewMembers`) | Yes | If granted | If granted | If granted |
| Members, invitations, delivery API keys, webhooks, audit log, workspace settings, correction templates, question log settings | Yes | | | |
| Erase the body of a version | Yes | | | |
| Switch templates (permission `switchTemplate`) | If granted (only by a server administrator) | | | |

- Workspace admins, organization administrators and server administrators cannot do administrative operations until they set up multi-factor authentication.
- Permissions are checked against the current state on every request. Changing a person's role or removing them takes effect immediately.

## Heavy permissions

A workspace admin grants these to individuals under "Administration" → "Members" (only `switchTemplate` is granted by a server administrator). Granting and removing them is recorded in the audit log. Their names on screen are as follows.

| Permission | Name on screen | Default by role |
|---|---|---|
| `viewQuestionLog` | View the question log (also covers deleting questions, creating their embeddings again and creating outlines) | **No role has it.** Even admins must grant it to themselves first |
| `manageLlm` | LLM connection and budget | Admin |
| `policySwitches` | Policy switches | Admin |
| `corrections` | Corrections and verification | Admin, Editor |
| `takeOverEditing` | Take over editing | Admin, Editor |
| `switchTemplate` | Switch templates | **No role has it.** Only **a server administrator** can grant it, and only to admins. Admins cannot grant it to themselves or to anyone else |

## Delivery API key scopes

| Scope (on screen) | Scope | Use |
|---|---|---|
| Read | `read` | Reading entries |
| Register queries | `register` | Registering queries during a build or deploy |
| Answer API | `answer` | Generating answers. Every call incurs LLM charges |
| Read over MCP | `mcp` | Search and reading by AI agents ([MCP](../developer/mcp.md)). It cannot be combined with other scopes |

The purpose of a key ("Build" or "Server") changes only the default rate limits. It does not change the scopes.

## Personal token scopes

| Scope (on screen) | Scope | Use |
|---|---|---|
| Read | `read` | Reading |
| Write | `write` | Importing (`yomi import`) and so on |
| Deploy | `deploy` | Deploying templates. Only server administrators and organization administrators can issue it. It can deploy only to the one organization chosen when it was issued |
| Write drafts over MCP | `mcp-draft` | Reading and writing drafts by AI agents ([MCP](../developer/mcp.md)). It cannot be combined with other scopes, and it is valid for at most 90 days. It cannot publish |

A token can do only what both its scopes and its owner's current role allow.

## Operations that need reauthentication

Issuing API keys, changing the LLM connection or budgets, changing permissions, changing the link check interval, viewing the question log, issuing tokens with the deploy scope, and so on. People who have set up multi-factor authentication confirm with it (a password alone is not accepted).
