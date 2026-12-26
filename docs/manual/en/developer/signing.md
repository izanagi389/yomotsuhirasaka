<!-- source-sha256: 7e777747d0f2d641b7b075188901cfe24e2fb735d338313b7586ae468a4f83bd -->
# Signatures on published versions (detecting tampering)

Each time an entry is published, the CMS signs that version. Your site, readers and AI can use a public key to verify that an entry returned by the delivery API is "exactly as it was when published in the CMS".

The signature shows only the following.

- **What it shows**: that the values are the same as the values the CMS signed when publishing.
- **What it does not show**: that the content is correct. The signature does not guarantee that what is written is true.
- **What it does not show**: that this is the current version. Someone could show the signature of an old version (the pair of `content` and `value`) as it is. The signed JSON contains the version number, but the delivery API does not return the version number, so you cannot compare them. To check whether it is the current version, compare it with values taken directly from the CMS (when you use [`yomi verify`](#yomi-verify) online).

## Keys

| Item | Description |
|---|---|
| Algorithm | Ed25519 |
| Unit | Each workspace uses one key |
| When it is created | When the workspace first needs it (the first publication, or [signing versions published earlier](#versions-published-before-this-feature)) |
| Private key | Stored encrypted. No API returns it |
| Rotation | A server administrator does this with a command ([Incident response](../operator/incident.md#rotate-the-signing-keys)) |

You can get the public keys from the following two places. The contents are the same.

| How to get them | Key |
|---|---|
| `GET /.well-known/yomi-signing-keys/<workspace ID>` | Not needed |
| The root field `signingKeys` of the delivery API ([`YomiSigningKey`](delivery-api.md#yomisigningkey)) | For reading (`read`) |

The response of `/.well-known/` has the following shape.

```json
{
  "keys": [
    {
      "keyId": "…",
      "algorithm": "Ed25519",
      "publicKey": "<the raw 32 bytes in Base64>",
      "createdAt": "2026-12-01T09:00:00Z",
      "retiredAt": null
    }
  ]
}
```

- The list is in order of creation. Keys that were retired by a rotation also stay in it, with `retiredAt` (when the key was retired). This is so that signatures made before the rotation can be verified.
- The response has `Cache-Control: public, max-age=60`. After a rotation, it can take up to about 60 seconds for the new key to arrive.
- For the ID of a workspace that does not exist, an empty list is returned. This response does not tell you whether a workspace exists.

## What is signed

When an entry is published, the following values are put together in one JSON and signed.

| Key | Description |
|---|---|
| `workspaceId` | Workspace ID |
| `entryId` | Entry ID |
| `locale` | Locale |
| `version` | Version number |
| `url` | The public URL at the time of publication |
| `publishedAt` | When it was published (the same format as `publishedAt` in the delivery API) |
| `signedAt` | When it was signed (the same format) |
| `keyId` | ID of the key that signed it |
| `fields` | The values of the version's fields (exactly as stored) |

- `fields` is exactly as stored. Images stay as `{"mediaId":"<ID>",…}` (without a URL), rich text stays in its stored structure, and references stay as translation group IDs.
- Values made from fields, such as image URLs and the HTML and Markdown versions of the body, are not signed. They can change with the server's settings and the converter.
- `fields` has the values of all the version's fields, including fields that your query did not select. Keep this in mind if you show `content` to readers.
- The JSON is written with object keys in lexicographic order and without whitespace.
- The signature is made with Ed25519 on the UTF-8 bytes of that JSON string. No separate hash is taken.

Example (line breaks are added for readability. The real one is a single line without whitespace):

```json
{"entryId":"…","fields":{"slug":"hello","thumbnail":{"mediaId":"…","alt":"…"},"title":"Hello"},
 "keyId":"…","locale":"ja","publishedAt":"2026-12-01T09:00:00Z","signedAt":"2026-12-01T09:00:00Z",
 "url":"https://example.com/ja/blog/hello","version":3,"workspaceId":"…"}
```

## How the delivery API returns it

It is returned in `versionSignature` of an entry ([`YomiVersionSignature`](delivery-api.md#yomiversionsignature)). `content` is the exact JSON string that was signed. **The verifier does not build the JSON again.** Check the signature against the `content` you received, and if it matches, compare the values in `content` with the values you display.

```graphql
# yomi/queries/postSigned.graphql
query ($id: ID!) {
  post(id: $id) {
    id locale url publishedAt title
    versionSignature { keyId value content }
  }
}
```

`versionSignature` is `null` in the following cases.

- Previews
- Versions whose body was erased
- Versions that are not signed yet ("Versions published before this feature" and "When the template is switched" below)

### Versions published before this feature

When you update the server to a release with this feature, a background process signs the published versions that have no signature yet, one after another. Until it finishes, some entries have `null` in `versionSignature`. You can tell versions that were signed later, because their `signedAt` is later than `publishedAt`.

### When the template is switched

When a workspace is switched to another template, the signatures of versions whose field values or names changed are removed, so that removed values do not remain in the signed JSON. A background process signs the published versions again with the new values. It normally starts within an hour, and until it finishes, `versionSignature` is `null` and `yomi verify --require-signed` fails. Signatures of versions whose values and names did not change are kept as they are.

The same applies to [a deploy that removes values](templates-and-cli.md#destructive-changes), such as removing a field.

### When a URL is recalculated

The `url` in the signature is the URL at the time of publication. If you change how URLs are built (the URL template or the URL function) and the URLs are recalculated, only the `url` that the delivery API returns changes, and it no longer matches the `url` in the signature. `yomi verify` treats this as a warning, not a failure.

## Verifying it yourself

Verify in the following order.

1. From the workspace's list of public keys, choose the key whose `keyId` is the same as `versionSignature.keyId`.
2. With that public key, verify `value` (Base64) as the Ed25519 signature of the UTF-8 bytes of `content`.
3. Read `content` as JSON, and check that `workspaceId` is the workspace you want to verify and that `keyId` is the key you chose.
4. If the key has `retiredAt`, check that `signedAt` is not later than it.
5. Check that `entryId`, `locale`, `publishedAt` and the values of the fields you display are the same as `id`, `locale` and `publishedAt` from the delivery API and the displayed values.

An example for Node.js (it uses `node:crypto`):

```js
import { createPublicKey, verify } from "node:crypto";

// Turns an Ed25519 public key (the raw 32 bytes) into SPKI DER, which Node.js can read
const SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

function checkSignature(entry, keys) {
  const sig = entry.versionSignature;
  if (sig === null) return false; // There is no signature
  const key = keys.find((k) => k.keyId === sig.keyId);
  if (!key) return false;
  const publicKey = createPublicKey({
    key: Buffer.concat([SPKI_PREFIX, Buffer.from(key.publicKey, "base64")]),
    format: "der",
    type: "spki",
  });
  return verify(null, Buffer.from(sig.content, "utf8"), publicKey, Buffer.from(sig.value, "base64"));
}
// Only if this is true, read JSON.parse(sig.content) and do checks 3 to 5 above
```

## yomi verify

`yomi verify` in the [CLI](templates-and-cli.md) does all of the checks above.

### Verifying online

It runs a registered query on the CMS and verifies all the entries in the response. Pass the key for reading in the environment variable `YOMI_READ_KEY` (if it were an argument, it would show up in process lists).

```bash
YOMI_READ_KEY=<key for reading> yomi verify --url https://yomi.example.com --workspace <workspace ID> --query <ID of the registered query> --variables '{"id":"<entry ID>"}'
```

- Pass the ID that was returned when you registered the query to `--query`. `--variables` is a JSON object (`{}` if left out).
- The query is run with POST. The variables are not in the URL.
- The public keys are taken from `/.well-known/yomi-signing-keys/<workspace ID>` without a key.
- `--url` must be `https://` (`http://` is allowed only for `localhost`).

### Verifying a saved response

It verifies a saved response of the delivery API with a saved list of public keys, without connecting to the network.

```bash
yomi verify --file response.json --keys signing-keys.json --workspace <workspace ID>
```

- You can pass any of the following to `--keys`: the response of `/.well-known/` (`{ "keys": [...] }`), the response of `signingKeys` from the delivery API, or an array of keys.
- **If someone forges both the response and the list of keys, this method cannot detect it.** To verify a response that you received from someone, get the list of keys from the CMS yourself, or verify online.

### What is compared

Every entry in the response that has `versionSignature` is verified.

| Item | How it is treated |
|---|---|
| Signature | Failure if it does not match |
| `workspaceId`, `keyId` | Failure if `workspaceId` differs from `--workspace`, or `keyId` differs from the chosen key |
| Retired keys | Signatures made before `retiredAt` can be verified. Failure if `signedAt` is later than `retiredAt` |
| `id`, `locale`, `publishedAt` | **Select them in the query at the same level as `versionSignature`.** Failure if they are not selected, and failure if they differ |
| `url` | Only a warning if it differs ([When a URL is recalculated](#when-a-url-is-recalculated)) |
| Fields | Only fields with the same name as in the signed `fields` are compared. The values of `text`, `slug`, `number`, `boolean`, `date`, `datetime` and `select` are compared, and it is a failure if they differ |
| Images, rich text, references, groups | A warning says that they were not compared |

- `id`, `locale` and `publishedAt` are always compared so that you notice if the signature of another entry or of an old version has been attached instead.
- If the signed value consists only of IDs (UUIDs) and the delivered value is empty, this is also a "not compared" warning, not a failure. This happens even with a genuine entry when none of the referenced entries is published. If a field such as `text` holds only a UUID and that value was removed from the response, you also get only a warning.
- Fields are compared by their names in the delivery API. **Do not use aliases (such as `headline: title`).** A field with an alias either cannot be compared or is compared with the wrong field.
- An entry that has `id`, `locale` and `publishedAt` but no `versionSignature` field at all is also counted as an entry without a signature.

### Results and exit codes

For each entry, the output shows its place in the response (for example, `data.post`), the entry ID, and one of `verified`, `unsigned` (there is no signature) or `not verified` (it could not be verified). Reasons and warnings are shown below that, and a summary of the counts comes last.

| Exit code | Meaning |
|---|---|
| 0 | All the entries with signatures were verified |
| 1 | Some entries could not be verified. With `--require-signed`, some entries have no signature. It is also 1 if the response has no entries to verify (including when the entry is `null`), the response or the list of keys cannot be read, the CMS returned an error, and so on |
| 2 | Wrong usage (missing or extra arguments, no `YOMI_READ_KEY`, `--variables` is not a JSON object, and so on) |

Normally, entries without a signature only cause a warning. With `--require-signed`, they are a failure. Use it when you verify in CI and similar places, so that you also catch a response that someone altered and whose signature field they removed (once the background process has finished signing the versions published earlier).
