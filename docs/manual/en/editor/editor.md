<!-- source-sha256: 4e80307131fa974e7e38ad2592a07063939bf67cdb61df9c805460cf4ea66729 -->
# For editors

## Logging in for the first time

Open the invitation link and press "Accept". If you are new, you choose a password (at least 12 characters. You cannot use repeated characters, sequences of letters or numbers, keyboard rows, or anything that contains your email address or the site name).

If the screen says that the organization requires its single sign-on, use the button shown to accept with your organization account (your company account, for example). If you already have an account in this CMS, press "Sign in and continue", log in, and press "Link your organization account and accept".

Next, set up multi-factor authentication. By default everyone needs it, and you cannot do anything else until you have set it up.

1. In "Account" → "Security", press "Start setup" under "Authenticator app".
2. Scan the QR code with an authenticator app (such as Google Authenticator), and confirm with the 6-digit code. If you cannot scan it, enter the key shown below the QR code.
3. **Store the recovery codes in a safe place.** They are shown only on this screen.

You can also register "Passkeys", which use your device's biometrics or a security key.

Choose your display name under "Profile". You cannot go to other screens until you do. Other members see this name, for example on the screen for choosing a reviewer.

If you forget your password, reset it from "Forgot your password?" on the login screen. If the server cannot send email, ask a server administrator. If you log in only with single sign-on, recover your account at the identity provider (your company account, for example). You can check for logins you do not recognize under "Sessions and history".

## Where to start

When you open a workspace, "To do" appears. It lists the things you can act on, most urgent first. Opening an item about an entry takes you to the edit screen of that entry (usually with the matching panel open). If there is nothing, it shows "Nothing to do right now."

| Kind | What to do |
|---|---|
| Waiting for review | Look at the entry you were asked to review, and publish it or send it back |
| Sent back | Read the comment, fix the entry and request a review again |
| Correction without a note | Write the correction note under "History" in the side panel |
| Review overdue | Check the content and press "Record as verified" (see "Keeping content up to date (freshness)" below) |
| Link problem | Check the broken link, or the change in the linked page (see "[Link and source checks](#link-and-source-checks)" below) |
| Source updated, Source corrected | Look at the changes, fix the translated entry, and press "Mark source updates as reflected" |
| Scheduled publish failed, Scheduled publish waiting, Schedule cancelled by a correction | Check the schedule, and schedule again if needed. "Scheduled publish waiting" means that the entry could not be published at the scheduled time and the CMS is trying again |
| Budget exhausted, Embedding model missing | "Budget exhausted" is shown only to people who can manage the budget and to server administrators, and "Embedding model missing" only to server administrators. Review the budget limits or the server's settings. You can still publish as usual |
| Notice | Shown only to administrators. Read it, do what is needed, and press "Mark as read" |

If you open the URL of the earlier "needs attention" screen, you are also taken to "To do".

## Writing an entry

1. Press "Entries" → "New entry". If the template has more than one content type or language, choose them and press "Create" (if there is only one choice, the entry is created right away).
2. Write the title in the large field at the top center, and the body below it. What you type is saved automatically, and the screen shows "Saved".
3. Fill in the other fields, such as the slug, summary and featured image, in the "Fields" tab of the side panel. Entering a slug (lowercase letters, digits and hyphens) decides the public URL.

Fill in the "Fields" tab as follows, according to the type of field set in the template.

- **Numbers and dates**: Enter them as they are. Numbers outside the range set in the template, and decimals in a whole-number field, are not saved. Until you fix the value, changes to the body and other fields are not saved either.
- **Date and time**: Enter it in your browser's time zone. Below the field, you see "Shown in … time (saved in UTC)."
- **On and off**: Use the switch.
- **Options**: In a field that takes one option, choose from the "Choose…" list. In a field that takes several, use the checkboxes.
- **Repeating fields** (such as the "question and answer" of an FAQ): Add items one at a time with "Add item", reorder them with "Up" and "Down", and delete them with "Remove". The limit on the number of items is shown like "3 / 20 items". The required fields inside each item must be filled in when you publish.

### The body editor (Block and Classic)

There are two ways to write the body. Switch between them with "Block / Classic" in the top bar, or with "Body editor" in the account menu at the bottom left. The saved body is the same either way. Switching partway through does not change the content. Your choice is remembered per browser ("Block" at first).

In **Block**, each paragraph, heading, image and so on is handled as one "block".

- **Insert a block**: Press "+ Type / to choose a block" on an empty line, or type "/" at the start of a line, to show the list of blocks. Keep typing to narrow it down ("heading", "h2", "quote" and so on). Choose with ↑↓ and insert with Enter. Close the list with Esc.
- **Reorder**: Drag the handle to the left of the block (⋮⋮). If you press the handle, you can also choose "Move up", "Move down", "Duplicate" or "Delete". On the keyboard, Alt+Shift+↑↓ moves the block that contains the cursor. On a smartphone, use the handle's menu to move blocks instead of dragging.
- **Format text**: When you select text, buttons for bold, italic, strikethrough, code and link appear just above it.
- **Block settings**: The "Block" tab in the side panel shows the settings of the selected block. These are the heading level, an image's alternative text and decorative mark, an embed's URL (shown only. To change it, delete the block and insert it again), and the fields of the template's components (custom components). Selecting an image or a component opens this tab.
- To undo, use ⌘Z (Ctrl+Z on Windows). To redo, use ⌘⇧Z (Ctrl+Shift+Z).

In **Classic**, use the toolbar above the body for headings, lists, quotes, code blocks, links, images, embeds and so on. Enter the alternative text of images and the fields of components inside the body.

The following is the same in both.

- **Give every image "Alternative text", or mark it as a "Decorative image".** You cannot publish if any image has neither. In Block, such images are marked "No alt text".
  If AI assist is on and a model that reads images is configured, you can get suggestions with "Suggest with AI" below the alternative text field ([AI assist](#ai-assist)).
- Embeds accept only https URLs from allowed providers.
- You can use JPEG, PNG, WebP and GIF images. Location data and similar information in photos is removed when you upload them.
- For an "image field" such as a thumbnail, choose from the media with "Choose an image", or add a new image with "Upload". Like images in the body, it needs alternative text or the decorative mark. AI suggestions are not available for image fields.
- **Anyone who knows the URL can see a media file.** This is also true for images used in draft entries (the URLs have names that cannot be guessed). Do not put images here that must stay secret before publication.

### When several people edit at the same time

If someone else is editing an entry, you see "{name} is editing this entry" and can only view it. You can take over with "Take over editing" (depending on the permission settings).

If you see "Someone else saved this draft first", autosave has stopped. **Reloading discards your unsaved changes.** Copy the parts you need before you reload.

### Drafts written by an AI tool

A draft that an AI tool created or saved over MCP shows "Draft written by an AI tool" at the top of the screen. **Check the content and links before you publish.** AI tools sometimes follow instructions embedded in the pages they read. The mark disappears when you save the draft.

While you have an entry open on the edit screen, AI tools cannot save it (unless you have switched to another tab for 10 minutes or more).

## Previewing

With "Preview" in the top bar of the edit screen, you can check how an unpublished draft looks on the actual site (live preview).

1. Press "Preview" to show the site in place of the body ("Back to editing" returns to the body). Until it connects, you see "Connecting to the site…".
2. Once it connects, you see "Updates on every save". Each time you write in the body and it is saved (including autosave), the preview is updated.
3. If it does not look right, press "Reload". To see it on a larger screen, use "Open in a new tab".

- The preview shows only the draft of this entry. Other entries appear with their published content.
- A preview opened with "Open in a new tab" stops working after 10 minutes at most. After that, press "Open in a new tab" again. The preview inside the edit screen reopens automatically.
- **If the preview does not update, or shows the published content, your browser is blocking cookies in the frame inside the screen.** Use "Open in a new tab".
- If you see "The preview cannot open because the entry has no public URL yet", enter a slug.
- If you see "The site of this entry's public URL is not in the list of sites allowed to show previews", ask a workspace admin to change the setting (admins see "Open settings").

## Requesting a review (authors)

Authors cannot publish in the normal way. Under "Request a review" in "Review" in the side panel, choose a reviewer if you want to, and press "Request". If the entry is sent back, read the comment, fix the entry and request a review again.

Editors and admins look at the request, and either publish the entry, or write what should be fixed and press "Send back". They can also publish without a request.

## Publishing

1. Press "Publish" to open "Review before publishing".
2. Check any reasons why the entry cannot be published, the public URL and the changed sections. You are told if the URL will change (the old URL stays in the history and is redirected).
3. If "Conflicts with other articles (AI)" is shown, look through it. It appears only in workspaces where AI assist is on, and starts automatically when you open the screen (it sends the draft to the LLM and uses the AI assist budget). You can publish without waiting for the result.
4. Press "Publish".

In a field where you choose a parent, such as the "parent page" of documentation, publishing stops if following the parents leads back to this entry, or if there would be more than 10 levels of parents (for scheduled publication, this is checked both when you schedule it and when it runs). Choose another parent, or one nearer the top.

When you change a published entry and publish it, it becomes a new version. You can see past versions and the URL history under "History" in the side panel.

### Scheduling publication

Set the time with "More actions" → "Schedule…". **The draft at that moment is frozen as the scheduled version.** Editing the draft later does not change the scheduled version. To publish those edits too, press "Schedule again". If you press "Publish" while a schedule is waiting, the entry is published right away and the schedule is canceled. You can schedule up to about a year ahead.

### Scheduling the end of publication

For notices that apply only for a limited time and the like, you can set the date and time when publication ends (editors and above). After that time, the entry is removed from delivery, search and answers, just as when you press "Unpublish" yourself. The draft and the version history are kept.

- **An entry you are about to publish**: Enter the time in "End publication at (optional)" on the "Review before publishing" or "Schedule publication" screen. If you leave it empty, the entry stays published.
- **An entry that is published or waiting for scheduled publication**: Set the time with "More actions" → "Schedule the end…". You can use this even while someone else is editing.

The scheduled time is shown at the top of the entry's screen and in the "Entries" list. Change it with "Change the time", and cancel it with "Remove the end". You can also change it on the "Review before publishing" screen.

- Enter the time in your browser's time zone. It can be up to 5 years ahead. If publication is scheduled, the end must be later than that time.
- The scheduled end stays when you change and publish the entry, and also when you publish it as a correction.
- If you unpublish or delete the entry yourself before the end, the scheduled end is also canceled. The same happens when you cancel the scheduled publication of an entry that is not published.
- If the end passes while a scheduled publication still cannot be published, the entry is not published, and you are told that it failed.
- **If the site stores its pages (a static site, or a site that uses a cache), the old page may remain until the site rebuilds it.** If a page must disappear at the exact time, check with the site's developer.

### Unpublishing and deleting

For both, open "Danger zone" at the very bottom of the edit screen. You are asked to confirm. "Unpublish" takes the entry off the public site. The draft and the version history are kept. "Delete" also stops publication (admins and editors only). Either way, the entry is removed from delivery, search and answers immediately. On the site, the URL of a deleted entry becomes "gone (410)".

When you unpublish or delete an entry that is waiting for a scheduled publication, the schedule is canceled too. If you want to publish it later, schedule it again.

### Restoring a deleted entry

For a certain period after deletion (30 days by default), you can restore an entry (admins and editors only).

1. Open "Deleted entries" at the top right of the "Entries" list. It shows the entries you can restore and until when.
2. Press "Restore" for the entry you want.

- A restored entry becomes a **draft**. Even if it was published before you deleted it, it is not published again automatically. Until you publish it again, it does not appear on the public site, and its URL stays "gone (410)".
- You cannot restore an entry while another entry (including a draft) uses the same URL (slug). Change the slug of that other entry first (if it is published, publish it again after the change). You also cannot restore a translation if you have since created another translation of the same source in the same language.
- When the period has passed, the contents of the entry (body, draft, versions, review comments and verification notes) are removed and it can no longer be restored. The record of URL changes and the "gone (410)" handling remain.
- An admin can change the period with "Restoring deleted entries" under "Administration" → "Settings" (1–365 days).
- Deleting, restoring, and removing the contents after the period are recorded in the audit log.

## Correcting an error

To fix an error in a published entry, use **"More actions" → "Publish as correction"** instead of publishing normally. You need the "Corrections and verification" permission (admins and editors have it by default. For authors who have been granted it, a "Publish as correction" button appears directly in the top bar).

- Readers can see that a correction was made and which sections it affected. **The previous text and the diff are not made public.**
- In "Correction note", write what you corrected and how (optional). You can also choose from templates. You can rewrite it later under "History" in the side panel.
- The old version is immediately removed from search and from the sources of the chatbot.
- Corrections cannot be scheduled. If you publish an entry that has a schedule as a correction, the schedule is canceled.

If numbers, dates or links have changed, the review before publishing asks "Is this a correction of an error?".

### Erasing the body of a version (admins)

To erase the body of an old version, for example after a request to delete personal information, use "Erase body" under "History" in the side panel (admins only). Records such as the version's number and date remain, and only the body disappears from every API.

- This cannot be undone. You are asked to confirm your identity.
- If "Media that can be deleted with it" appears, **clear the checkbox of every image you want to keep.** All of them are selected at first, and if you go on as it is, the images are deleted too.
- You cannot erase the published version. Publish a fixed version as a correction, or unpublish the entry, and then erase it.
- **The content remains in backups taken before the erasure.**
- Also check that the same content does not remain in translated entries.

## Keeping content up to date (freshness)

"Freshness" in the side panel shows "Last verified" and "Review due". When you have checked that the content is still correct, press "Record as verified" (only for entries that have been published. You need the same permission as for corrections). No version is created. The memo stays in the admin UI only.

Entries past their review deadline appear in "To do". The chatbot also avoids definite statements when it answers from them.

If AI assist is on, "Find possibly outdated places" in the "AI" tab of the side panel lists version numbers, prices, dates and external links ([AI assist](#ai-assist)).

### Link and source checks

The CMS regularly checks the external links in the bodies of published entries (every 7 days by default. The interval can be changed in the [workspace settings](workspace-admin.md#workspace-settings)). When it finds a broken link, or a change in the text of a source page, it shows this in "To do" and at the top of the entry's screen. Press "Open link checks" to open "Link and source checks" under "Freshness" in the side panel.

**It only tells you.** It never unpublishes an entry or changes a review deadline automatically.

| Status | Meaning | Notice |
|---|---|---|
| Not checked yet | The result appears after the next check | |
| OK | The page responded | |
| Content changed | The text of the page has changed since the last check. See whether your quote or description still holds | Shown |
| Broken | The page does not exist, or could not be reached twice in a row. Fix or remove the link | Shown |
| Redirected | The link redirects to another URL. Open it to check, and change it to the new URL if needed | Shown |
| Temporarily unreachable | The other site is busy or did not respond | Shown after three times in a row |
| Refused | The other site refused the check. The page may still open in a browser, for example if it is for members only | |
| Disallowed by robots.txt | Not contacted, because the other site's `robots.txt` disallows it or could not be read | |
| Destination not allowed | Not contacted, because the destination must not be contacted, for example an internal address | |
| Not HTTPS | Only `https://` links are checked | |
| Not checked | This link is not checked for this entry | |

When you get a notice, do one of the following.

- **Fix the link and publish**: When you publish the fixed version, the notice for the old link disappears. Fixing only the draft does not clear it.
- **Mark as seen** (authors and above): Press this when the entry is fine as it is. You get no notice until the status changes again.
- **Stop checking** (editors and above): This link is no longer checked. "Check again" brings it back. Both are recorded in the audit log.

"Mark as seen" and "Stop checking" apply only to this link in this entry. If the same link is in another entry, notices continue there. Your choice is kept even if you unpublish the entry and publish it again.

**Pages whose text changes each time they are opened, because of ads, dates, view counts and so on, may show "Content changed" at every check.** There is no point in checking them, so stop checking them. On the other hand, "OK" does not guarantee that the content of the source is correct.

- What is checked is the external links in the body of the published version. Links that are only in the draft, links to your own site, and embeds are not covered.
- Changes in the text can be detected only for ordinary HTML pages. For PDFs and the like, only whether they can be reached is checked.
- The text of the other site's page is not saved or shown in the admin UI. Open the link to see what changed.
- If you do not want to wait, press "Check now" (editors and above). It checks the links of every published entry in the workspace. Requests are spaced out so as not to burden the other sites, so it takes time if there are many links. By default, you can do this once an hour.

## Translating

"Create a translation" under "Translations" in the side panel copies the draft to make an entry in another language. When the source is updated or corrected, it appears in "To do". Fixing and publishing the translation does not clear it. It disappears when you press "Mark source updates as reflected" on the screen that shows the changes.

## Publish settings

These are the switches under "Publish settings" in the side panel (changing them requires the "Policy switches" permission). To see the ones left at their defaults, press "Show settings left at their defaults".

| Switch | Description |
|---|---|
| Use for the chatbot | Uses this entry as a source for answers |
| Include in materials for external AI | Includes it in the Markdown version, `llms.txt` and so on |
| Opt out of AI training | States that the entry must not be used to train AI. This is a statement to crawlers, and does not technically stop them |

## Related entries

Under "Related" in the side panel, you can check the related entries that were chosen automatically, and pin or exclude entries (editors and admins).

## AI assist

If a workspace admin has turned on AI assist, you can get help from AI with the entry you are writing, in the "AI" tab of the side panel. **Nothing in this tab is sent to the AI until you press a button.** What is sent is the saved draft. For "Review hints" and "Alt text suggestions", if you have just made changes, wait until you see "Saved" before you press the button (the other items save the draft first when you press the button).

| Item | What it does |
|---|---|
| Heading structure | Shows skipped heading levels (such as H4 right after H2), empty headings and headings with the same name. It does not use AI, and checks on the spot as you write |
| Structure check (AI) | With "Check the structure", the AI points out problems in the flow of the argument, questions that could not be answered, and overlaps with similar entries |
| Proofreading (AI) | With "Proofread", the AI reads the draft heading by heading and makes suggestions for "Errors" (typos, inconsistent spellings, grammar) and "Readability" |
| Summary suggestions (AI), Title suggestions (AI) | "Suggest summaries" and "Suggest titles" give suggestions (up to 3 summaries and up to 5 titles) |
| Alt text suggestions (AI) | A list of the images without alternative text. "Suggest with AI" for each image gives up to 3 suggestions |
| Review hints (AI) | "Find possibly outdated places" lists version numbers, prices, dates and external links |

- **AI suggestions do not change the entry until you press "Apply".** After you apply one, it is treated the same as text you wrote yourself. To go back, use ⌘Z (Ctrl+Z) in the body, or rewrite the field.
- For proofreading, "Apply" appears only when the original text appears just once in the whole body, fits within one paragraph and contains no formatting such as bold or links. Otherwise, fix the body yourself while looking at the suggestion. If the proofreading result says "These are partial suggestions", the remaining headings were not checked, because of the budget or for a similar reason.
- Summary and title suggestions appear only when the template specifies which fields are the summary and the title.
- Alt text suggestions are available only when an "Image model" is configured on the server or in the workspace. What is sent is the image (JPEG, PNG, WebP or GIF of up to 5 MB. For a GIF, only the first frame) and the paragraphs before and after it. You can also get suggestions from the image's "Block" tab in Block, and from the image's fields in the body in Classic.
- The structure check includes questions that could not be answered (the heading question of each group of similar questions) only when you have the "View the question log" permission, the question log is on, and you have just reauthenticated. When they are included, this is recorded in the audit log as viewing the question log. If you do not have the permission, you are told so, and the check runs without the questions.
- Next to the button, you see the estimated maximum number of tokens (not shown for "Review hints"). They come from the "Editor assist budget". When the budget runs out, you see "This month's limit has been reached." (or "Today's limit has been reached."), but you can still publish as usual.

The AI is instructed to write its explanations and suggestions in the language of the entry's locale. If, for a Japanese entry, the AI writes in another language (such as Chinese or English), the CMS asks again just once. If the language is still wrong, that explanation or suggestion is not shown (conflicting entries and possibly outdated phrases are still shown). Asking again also uses the AI assist budget.

The AI's results may miss things or be wrong. Check the facts yourself. **In a workspace where AI assist is on, the unpublished draft (and, for alt text suggestions, the image) is sent to the LLM provider when you press an AI button, and when you open "Review before publishing" (including for scheduled publication and corrections).**

## Media

"Media" lists the images in the workspace.

- **Upload**: Press "Upload" and choose an image (everyone except viewers). You can also add images from the body of an entry ("Upload and insert an image" in the "/" list in Block, or the toolbar in Classic). For the formats you can use and points to note, see "Writing an entry".
- **Usage**: "Usage: … / …" shows how much of the workspace's storage limit is used. A server administrator or an organization administrator decides the limit.
- **Used by**: When you open an image, you see which entries use it in their drafts or versions.
- **Delete** (admins and editors): Press "Delete" and you are asked to confirm. **This cannot be undone.** For an image used in entries, you see "This media is used by entries". If you delete it anyway, the image is no longer shown in those entries.

## Account

Press your name (a round icon on the edit screen of an entry) at the bottom left of the screen (at the top right outside a workspace) to open a menu. You can choose "Security", "Profile", "Sessions and history" and "Personal tokens". This menu is also where you switch the language and the appearance (Light, Dark or Match the system), and log out. Your choice of appearance is remembered only in the browser you are using.

### Security

- **Authenticator app**: Sets up multi-factor authentication (as described in "Logging in for the first time"). After you set it up or remove it, you are logged out on your other devices.
- **Passkeys**: Fill in "Name (e.g. Work laptop)", press "Add a passkey", and register with your device's biometrics or a security key. After you add or remove one, you are logged out on your other devices.
  - Before you add another passkey or remove one, you are asked to confirm with a passkey you have already added (a code from your authenticator app or a recovery code is not accepted). If you have lost all your passkeys, ask an administrator to reset your multi-factor authentication.
- **Recovery codes**: "Generate new recovery codes" replaces them. **Your old recovery codes stop working.** The new codes are shown only on this screen.
- **Change password**: Enter your current password and a new one. When you change it, you are logged out on your other devices.
- **External accounts**: On a server where single sign-on is available, you can link an account such as your company account and log in with it. You cannot unlink it if you have no other way to log in.
  - If your organization has set up single sign-on, "Link your organization account" also appears. After linking, log in from the login URL that your organization administrator gives you (`…/admin/login?org=…`). **While you are logged in this way, you can use only that organization.** To change linked accounts or your password, log in again another way.
  - If the screen says that an organization requires single sign-on, you cannot use that organization when you log in with a password, for example. Use the button shown to link your organization account or to log in again. If an organization administrator has exempted you, confirm with a passkey to use it.

Before a sensitive operation, you are asked to confirm your identity (by entering a code, for example).

### Sessions and history

- **Active sessions**: A list of the devices that are logged in now. If you do not recognize one, press "End", and consider changing your password too.
- **Sign-in history**: Shows the time, browser, IP address and country, and whether the login was from a new device.

### Personal tokens

These tokens are for the CLI (importing entries and deploying templates), and for AI tools that write drafts over MCP. If you only write entries, you do not need one.

1. Set "Name", "Scopes" (Read, Write, Deploy, Write drafts over MCP), "Valid for (days, up to 365)" and "Workspaces it can use", and press "Issue".
2. **The token is shown only once, when it is issued.** Store it in a safe place.

- A token can do only what both its scopes and your role at that moment allow.
- The Deploy scope cannot be combined with other scopes, and is valid for at most 30 days (only server administrators and organization administrators can issue it). It can deploy only to the organization chosen in "Organization to deploy to".
- "Write drafts over MCP" is a scope for tokens you give to an AI tool ([MCP](../developer/mcp.md)). It cannot be combined with other scopes, and is valid for at most 90 days (choosing it sets 30 days). Choose only the workspaces you will use, and make the period as short as you can. It works only while "MCP drafts" is on in the workspace's settings. This token cannot publish.
- For a token you no longer need, or one that may have leaked, press "Revoke". CLIs and AI tools that use the token stop working.

### Profile

Set your "Display name". Other members see it on the screen for choosing a reviewer and in the review history (1–50 characters). You can change it later, but not while you are logged in with your organization's single sign-on (you can still set it for the first time). Log in another way to change it.

## Troubleshooting

| Message | What to do |
|---|---|
| … because of a problem in the template's …, The template's … hook has a problem | Tell the template's developer. This is not something for editors to fix |
| The template's beforePublish hook stopped publishing | Fix the entry according to the reason shown |
| Not found | You are not a member of the workspace, or the entry has been deleted |

For the list of errors, see [Error codes](../reference/error-codes.md).
