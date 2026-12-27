<!-- source-sha256: 917a23cd529f1f3e119833e61177ae52db261d29c9a41dd2e6bd29f47a094c38 -->
# Receiving webhooks and the signature format

When the state of an entry changes, the CMS sends a signed POST to the registered destinations. Register destinations under "Administration" → "Webhooks" (only https URLs that resolve to a public address. Internal destinations are allowed only if the server administrator permits them in the [configuration](../operator/config.md)).

If you use the Nuxt module, [the module provides the endpoint](nuxt-module.md#endpoint-for-webhooks-from-the-cms). This chapter is for receiving webhooks yourself.

## Body

It is `Content-Type: application/json`. **The body of the entry and the contents of drafts are not included.** If you need them, fetch them from the delivery API after receiving the webhook.

```json
{
  "type": "entry.published",
  "workspaceId": "…",
  "entryId": "…",
  "translationGroupId": "…",
  "locale": "ja",
  "url": "https://example.com/ja/blog/hello"
}
```

| Event (`type`) | When |
|---|---|
| `entry.published` | An entry that was not published was published (including publishing again after unpublishing, and importing) |
| `entry.updated` | A published entry was updated |
| `entry.unpublished` | The entry was unpublished (including a scheduled end of publication) |
| `entry.deleted` | The entry was deleted |
| `entry.corrected` | The entry was published as a correction |
| `entry.version_erased` | The body of a version was erased |
| `entry.settings_changed` | The publish settings were changed |
| `entry.url_changed` | The public URL changed |
| `entry.scheduled` | The entry was scheduled (with `scheduledAt`) |
| `entry.schedule_cancelled` | A schedule no longer exists. `reason` is `cancelled` (it was canceled), `corrected` (the entry was published as a correction), `published` (the entry was published right away), `deleted` (the entry was deleted), `unpublished` (the entry was unpublished) or `failed` (running the schedule failed) |
| `entries.related_changed` | The list of related entries changed (a set of references to entries, up to 100 in one message) |
| `webhook.test` | "Send test" in the admin UI |

`url` is the one at the last publication. It is left out if the entry has never been published. The new URL of a scheduled version is not sent. Your receiver should ignore events and fields it does not know.

The body of the following two has a different shape. `entryId` and similar fields are not at the top level.

- `entries.related_changed`: `type`, `workspaceId`, `runId` (an ID for each calculation, the same in all the messages it is split into; when there are many entries and the calculation is done in several rounds, each round has its own ID), `part` and `parts` (which message this is, and how many there are), and `entries` (an array of `entryId`, `translationGroupId`, `locale` and, if there is one, `url`).
- `webhook.test`: only `type` and `workspaceId`.

## Signature format

```
Webhook-Signature: t=<UNIX seconds>,id=<event ID>,v1=<hex>[,v1=<hex>]
```

| Part | Description |
|---|---|
| `t` | The time of sending. **It is set again on every attempt** |
| `id` | The event ID. **It does not change on retries** |
| `v1` | The signature. While the secret is being rotated, there is one made with each of the old and new secrets |

The signature is HMAC-SHA256.

- Key: the bytes of the signing secret string (the whole string starting with `whsec_`)
- Input: `<t>.<id>.<body>` (joined with `.`, with the body exactly as the bytes that arrived)
- Value: the result in lowercase hexadecimal

## What the receiver must check

1. One of the `v1` values matches the value you calculate yourself. Use a constant-time comparison.
2. `t` is not too far from the current time (5 minutes is a good guide).
3. You have not already processed the `id` (this rejects replays of the same message).
4. Process the event only after these checks, and **return 2xx quickly**. Do time-consuming work later.

Do not parse the body as JSON and write it out again before calculating the signature. Use the bytes exactly as they arrived.

```js
import { createHmac, timingSafeEqual } from "node:crypto";

/** Verifies the signature. Returns the event ID if it is valid. */
export function verifyWebhook(header, rawBody, secrets, now = Date.now() / 1000) {
  const parts = header.split(",").map((p) => p.split("="));
  const t = parts.find(([k]) => k === "t")?.[1];
  const id = parts.find(([k]) => k === "id")?.[1];
  const sent = parts.filter(([k]) => k === "v1").map(([, v]) => Buffer.from(v, "hex"));
  if (!t || !id || Math.abs(now - Number(t)) > 300) return null;
  for (const secret of secrets) {
    const mine = createHmac("sha256", secret).update(`${t}.${id}.`).update(rawBody).digest();
    if (sent.some((s) => s.length === mine.length && timingSafeEqual(s, mine))) return id;
  }
  return null;
}
```

## Retries

Responses other than 2xx and communication failures are retried. The interval starts at 30 seconds and doubles each time, up to one hour, for up to 10 attempts. You can see the results in "Deliveries" under "Administration" → "Webhooks" (only the status code is recorded, not the body of your response).

Failures that a retry cannot fix, such as a destination that does not meet the conditions, are not retried. Redirects are not followed.

## Rotating the secret

When you press "Rotate secret", the new secret is shown only once. For the next 24 hours, messages are signed with both the old and new secrets, so change your receiver to the new secret in that time. The receiver should accept both secrets only during the rotation.

## Audit log export destinations

Webhooks for the audit log use the same signature format. The differences are as follows ([Monitoring and audit logs](../operator/monitoring.md)).

- The body is `application/x-ndjson` (JSON, one record per line), and records arrive in batches.
- `id` is the ID of the first record in the batch.
