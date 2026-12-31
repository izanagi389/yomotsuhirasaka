<!-- source-sha256: 8aaafbc38c74e2e1cfda182dbe37d8ee671405bf8cc640b4f8f796d9afd8f293 -->
# For workspace administrators

Admins cannot do administrative operations until they set up multi-factor authentication. Before sensitive operations, you are asked to "Confirm it's you".

## Members and invitations

Use "Members" and "Invitations" under "Administration".

- **Inviting**: Enter an email address and a role, and press "Invite". The person becomes a member only when they accept. The invitation link expires (after 30 minutes by default. The server's settings can change this). If it has expired, invite the person again.
  - If SMTP is not set up on the server, workspace admins cannot invite anyone. Ask a server administrator.
  - A person who accepts also becomes a member of the workspace's [organization](organization-admin.md). Removing them from the workspace does not remove them from the organization. Only an organization administrator can remove them from the organization.
- **Changing a role and removing a member**: This takes effect immediately. The person's entries and versions remain. A workspace needs at least one admin. When someone stops being an admin, the invitations they sent that have not been accepted are canceled.
- **Heavy permissions**: You grant these to individuals in addition to the defaults of their role ([list](../reference/roles-and-permissions.md#heavy-permissions)). Granting and removing them is recorded in the audit log.
- **Resetting a password or multi-factor authentication**: "Issue a password reset" and "Issue an MFA reset" issue a link for the person (it expires after the same time as an invitation). There is no operation for setting a new password directly. You can issue one only for **people who belong only to workspaces where you are an admin**. It is not issued for anyone else (people who also belong to other workspaces, people who are still members of another organization that you do not manage, admins of an organization that you do not manage, and server administrators), and the person gets an email saying that a reset was requested but not issued. The screen and the audit log ("reset accepted") look the same as when it is issued, so only server administrators can check whether it was issued. If a reset is needed, ask an organization admin or a server administrator. Also ask a server administrator in the following cases.
  - Sending email (SMTP) is not set up on the server.
  - Someone who logs in only with single sign-on needs a password reset. Have them try to recover the account at the IdP first. You can issue an MFA reset for them. After the reset, they can still log in with the SSO account they linked first (links added later are removed).

## Delivery API keys

Issue them under "Administration" → "Delivery API keys". **A key is shown only once, when it is issued.**

- Choose only the scopes you need from "Read", "Register queries" and "Answer API". The purpose ("Build" or "Server") changes the default rate limits.
- Every call with an "Answer API" key incurs LLM charges. Keep it only on your relay server.
- "Read over MCP" is for keys that let AI agents search and read published entries ([MCP](../developer/mcp.md)). It cannot be combined with other scopes. Each search uses the embeddings budget. Keep it separate from the key your site uses.
- If a key may have leaked, press "Revoke" right away and replace it with a new key.

## Webhooks

Register your site's endpoint under "Administration" → "Webhooks". The signing secret is shown only once. You can check that it works with "Send test" and "Deliveries". For how to build the receiving side, see [Receiving webhooks](../developer/webhooks.md).

## Hook secrets

Under "Administration" → "Hook secrets", register the keys and other values that the template's hooks use to call external APIs. Ask the template's developer what to register, and under which names ([Functions](../developer/functions.md)).

1. Enter a "Name" (it starts with a letter and has only letters, digits and `_`. Example: `ANALYTICS_API_KEY`) and a "Value", and press "Save". Saving with the same name replaces the value.
2. **The value is stored encrypted and is not shown after you register it.** The list shows only the name and when it was updated.

- Only asynchronous hooks that declare the permission and the name in the template can read it. Do not let anyone write keys in the source of a function.
- When you press "Remove", you are asked to confirm. After it is deleted, hooks that read that name no longer get a value.
- Registering and deleting are recorded in the audit log (the value is not recorded).
- If a key may have leaked, create a new key at the external service and replace the value here.

## Workspace settings

These are under "Administration" → "Settings".

- **Crest**: A mark that tells workspaces apart. Choose from 12 shapes and 6 colors. It appears in lists and the sidebar. If you do not choose one, it is picked automatically, and you can go back to that at any time with "Back to automatic".
- **Taking over editing**: Choose who can take over editing.
- **MCP drafts**: When this is on, AI tools that have a personal token with the scope "Write drafts over MCP" can read, create and save drafts in this workspace ([MCP](../developer/mcp.md)). It is off by default, and they cannot publish. When you turn it off, tokens that were already issued also stop working right away. Turning it on or off is recorded in the audit log.
- **Preview**: "Sites allowed to show previews" (up to 10, in the form `https://example.com`) and "Preview path on the site" (the default of the official Nuxt module is `/_yomi/preview`).
- **Restoring deleted entries**: For how many days a deleted entry can be restored (1–365 days, 30 by default). After that period, the contents of the entry are erased and it can no longer be restored. If you make the period shorter, entries that are already past it are erased soon ([how to restore an entry](editor.md#restoring-a-deleted-entry)).
- **Link and source checks**: How often, in days, the external links in published entries are checked (1–30 days, 7 by default). Changing this needs reauthentication and is recorded in the audit log. If you clear "Check regularly", the checks stop, but you can still use "Check now". If you see a message that link checks do not run, the cause is the server's settings, so tell a server administrator ([how to read the results](editor.md#link-and-source-checks)).
- **Question log**: See the section below.
- **Recompute related entries**: Related entries are recomputed every day, but you can also recompute them right away, for example after changing the template. This has no LLM cost.
- **Danger zone**: Deleting the workspace (only server administrators and organization administrators).

Under "Administration" → "Correction templates", you set the standard texts for correction notes, and the text used when there is no note, for each locale.

### Switching templates

Under "Administration" → "Template", you switch the workspace's template to another deployed template. This item appears only when the organization has a template to switch to, and only for people who can switch. Only server administrators, organization administrators, and admins who have been granted the heavy permission "Switch templates" by a server administrator can do this. You can choose only templates deployed to the workspace's organization.

1. Choose the "Template to switch to". You see a proposal for which content types and fields of the new template the current ones carry over to (at first, those with the same name and type are chosen). Nothing changes at this point.
2. Correct where things carry over to. A field cannot carry over to a field of a different type. Anything set to "(Do not carry over; remove)" is deleted. Anything that exists only in the new template starts empty.
3. If any data will be deleted, a list of it appears. Items deleted inside a repeating field are shown like `post.faq.note`. With "Export the data to be removed (JSON)", you can export the values that will be deleted (from drafts, past versions and versions waiting for scheduled publication) and the entries of the content types that will be deleted. You are asked to confirm your identity. The export contains the text of entries, so you need a role in this workspace (except for server administrators).
4. Select "I understand that data will be removed", press "Switch", and confirm your identity.

- **Past versions are also converted to the structure of the new template.** The values of fields that are not carried over are deleted from past versions too, and this cannot be undone. The version numbers, dates and correction records remain.
- **Versions waiting for scheduled publication are converted too, and are published at the scheduled time.** The values of fields that are not carried over are deleted, and the public URL is decided again by the new template. An entry that does not pass the checks of the new template (required fields and the hook before publishing) is not published.
- Entries of content types that are not carried over are deleted together with their content, including past versions, and cannot be restored (this includes entries that were deleted earlier and could still be restored). Their schedules are cancelled.
- The switch is recorded in the audit log, and administrators are notified.
- If registered queries would stop working, a list of them appears. Fix your site's queries before switching, or confirm and switch anyway.
- After the switch, the converted output, search data and public URLs of published entries are created again. For entries whose URL changed, the change history and redirects are kept.

## Budgets

Under "Budget", you can see the usage and limits of the three budgets, and change the limits (permission "LLM connection and budget").

| Budget | When it runs out |
|---|---|
| Embedding budget | Creation stops, and the CMS keeps working with the embeddings it has. Visitors' search terms and questions are counted separately, with the same limit. When that runs out, only keyword search works |
| Visitor answer budget | The answer API returns an error saying that the budget is used up |
| Editor assist budget | Only AI assist stops. Publishing is not blocked |

- Budgets are counted in tokens. Months and days follow the UTC calendar.
- You can set limits within the "Ceiling" set by a server administrator or an organization administrator. If the ceiling is 0, the LLM is not called. To have it raised, ask either of them.
- When a budget runs out, it appears in "To do". It resumes when you raise the limit or when the next period starts.
- Even if the workspace has budget left, it stops when the limit for the whole organization is reached. Tell an organization administrator.

## Chatbot

Under "Chatbot", you set the tone of answers and the text shown when there is no answer (permission "LLM connection and budget"). **Sources are always verified, whatever the settings.**

- **Questions not to answer**: If you set words to refuse, questions that contain them are not answered. The question is not sent to the LLM or for embedding, and is not kept in the question log. There are also switches for refusing what looks like a credit card number or a My Number (Japan's individual number).
- **Trying out answers**: With a test question, you can check the fragments that were found and their scores, the AI's verdict, and the answer. This uses the visitor answer budget. It does not use the answer cache, and nothing is kept in the question log.
- **Free-form system prompt**: It is used only as an instruction about tone. Depending on the instructions, answers may become less accurate.

### How visitors' questions are handled

**Visitors' questions are sent to an external LLM provider.** Text in fixed formats such as email addresses, phone numbers and IP addresses is masked, but **free-form text such as names and postal addresses cannot be masked.** For highly confidential sites, ask a server administrator about using a local LLM.

## Question log

By default, questions are not kept. Turn this on with "Keep a question log" in "Administration" → "Settings".

- **You must mention it in your site's privacy policy.**
- What is kept is the questions that could not be answered (with fixed formats masked). For answered questions, only daily counts are kept. Questions past the retention period (90 days by default, 7–365 days) are deleted.
- To view it, you need the permission "View the question log". **Even admins do not have it by default.** Viewing is recorded in the audit log.
- If you turn it off again, the questions that remain are deleted immediately, and this cannot be undone.

### Groups of similar questions

"Articles to write" under "Question log" shows the unanswered questions, grouped with others of similar meaning, with the most frequent first. The most frequent question in a group is its heading. Open "Similar questions" to see the questions in the group.

- Only questions in the same language are grouped. Up to 1,000 different questions are covered, starting with the most frequent, and up to 200 groups are shown.
- The groups are calculated each time you open the screen. When questions are added or deleted, the way they are divided may change.
- "Delete" deletes the records of that question, and "Delete group" deletes all records of the questions in the group. Check how many will be deleted before you delete them. This cannot be undone.

You change how questions are grouped in "Question log" under "Administration" → "Settings".

| Setting | Description |
|---|---|
| Group questions with a similar meaning | When off, only identical questions are grouped (differences in full-width and half-width characters, upper and lower case, and the number of spaces are ignored) |
| Similarity threshold | 0.5–0.95 (0.7 by default). A higher value groups only very similar questions, and a lower value groups more broadly |

The right threshold depends on the embedding model. If different topics are mixed together, make it higher. If the same topic is split up, make it lower.

### Creating embeddings again

Grouping by meaning needs embeddings of the questions. Normally, the ones created when answering are used. Questions asked while the budget was used up, and questions from before the embedding model was changed, have no usable embeddings and are not grouped by meaning.

If there are such questions, "Question log" shows how many there are and an estimate of the tokens needed (and the cost, if the price of the model is set). The embeddings are created in the background only when you press "Create embeddings".

- This uses the "Embedding budget". If the budget runs out, it stops partway and does not resume automatically. When there is room in the budget, press the button again to create the rest.
- **The masked questions are sent to the embedding endpoint.** Questions that match "Questions not to answer" that you set later are not sent.
- Check the progress with "Check status". Each view of the question log is recorded in the audit log, so the screen does not refresh automatically.

### Outlines

When AI assist is on, pressing "Draft an outline (AI)" creates an outline for a new entry from up to 10 questions in the group, starting with the most frequent. This uses the "Editor assist budget". It does not create an entry.

- Questions that match "Questions not to answer" that you set later are not sent to the AI.
- An outline is deleted after 24 hours. Until then, pressing the button again shows the same outline (without using the budget). To keep it, copy it with "Copy".
- If you delete even one of the questions that were used, the outline is deleted too.

## AI assist for editors

Turn it on with "Use AI assist" on the "Chatbot" screen (permission "LLM connection and budget"). **Unpublished drafts (and images, for alt text suggestions) are sent to an external LLM provider.** For highly confidential sites, we recommend a local LLM.

When it is on, editors can use the "AI" tab on the entry screen for structure checks, proofreading, summary and title suggestions, alt text suggestions, and review hints ([the chapter for editors](editor.md#ai-assist)). These run only when an editor presses a button. In addition, **opening "Review before publishing" automatically starts a check for conflicts with other entries** (for the same draft, the previous result is used for 24 hours). All of them use the "Editor assist budget". The conflict check and the structure check also use the "Embedding budget" when they look for similar entries.

- Summary and title suggestions appear only when the content type in the template has `summaryField` and `titleField` (ask a developer).
- Alt text suggestions can be used only when there is a model that reads images. If it is not in the server's settings, you can specify it in "Image model (optional)", described in "Overriding the LLM settings" below.
- The unanswered questions given to the AI for a structure check are the heading questions of each group, in the same language as the entry (up to 30, starting with the most frequent). They are given only when a member with the permission "View the question log" has reauthenticated. This is recorded in the audit log.

## Overriding the LLM settings

Only when a server administrator allows it, you can choose an allowed endpoint and use your own API key in "LLM settings (this workspace)" on the "Budget" screen. A saved key is not shown. "Image model (optional)" is the model used for alt text suggestions. If it is empty, the model in the organization's or server's settings is used (the endpoint and API key are the same as for the answer model). Changing the embedding model creates the embeddings of all entries again, so check the estimate before you start.

An organization administrator may have forbidden settings per workspace. In that case, the organization's or server's settings are used. A switch to an embedding model chosen by the organization is started by an organization administrator for all workspaces together.

## Audit log

Under "Administration" → "Audit log", you can see the sensitive operations in this workspace. A record has the kind of operation, who did it, the target, the time and so on, and does not include the text of entries or questions. Even admins cannot edit or delete records. Operations that server administrators and organization administrators did in this workspace also appear here.

With "Export destinations", you can send the records to an external webhook as JSON, one record per line. You can have up to 5. Only records made after the destination was created are sent. If delivery keeps failing for 7 days, it stops, so fix the destination and then press "Resume".

## If something looks wrong

- A key may have leaked: revoke it under "Delivery API keys" and replace it.
- An account may have been taken over: remove that person from the workspace, and contact a server administrator.
- The whole server may be affected: contact a server administrator ([Incident response](../operator/incident.md)).
