import assert from "node:assert/strict";
import { generateKeyPairSync, sign } from "node:crypto";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { runVerify } from "./run.js";

const WS = "11111111-1111-4111-8111-111111111111";
const silent = { info: () => {}, warn: () => {}, error: () => {} };

function files(entries: unknown[]): { kind: "file"; responseFile: string; keysFile: string } {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const raw = publicKey.export({ format: "der", type: "spki" }).subarray(12).toString("base64");
  const content = JSON.stringify({ entryId: "e1", fields: {}, keyId: "k1", locale: "ja", publishedAt: "2026-02-01T00:00:00Z", signedAt: "2026-02-01T00:00:00Z", url: "/a", version: 1, workspaceId: WS });
  const versionSignature = { keyId: "k1", value: sign(null, Buffer.from(content), privateKey).toString("base64"), content };
  const signedEntry = { id: "e1", locale: "ja", publishedAt: "2026-02-01T00:00:00Z", versionSignature };
  const dir = mkdtempSync(join(tmpdir(), "yomi-verify-"));
  const responseFile = join(dir, "response.json");
  const keysFile = join(dir, "keys.json");
  writeFileSync(responseFile, JSON.stringify({ data: { posts: entries.map((e) => (e === "signed" ? signedEntry : e)) } }));
  writeFileSync(keysFile, JSON.stringify({ keys: [{ keyId: "k1", algorithm: "Ed25519", publicKey: raw, createdAt: "2026-01-01T00:00:00Z", retiredAt: null }] }));
  return { kind: "file", responseFile, keysFile };
}

test("the exit code is 0 when all are verified, 1 when none have a signature, and unsigned fail only with --require-signed", async () => {
  const unsigned = { id: "e2", locale: "ja", publishedAt: "2026-02-01T00:00:00Z", versionSignature: null };
  assert.equal(await runVerify(files(["signed"]), WS, false, silent), 0);
  assert.equal(await runVerify(files(["signed", unsigned]), WS, false, silent), 0);
  assert.equal(await runVerify(files(["signed", unsigned]), WS, true, silent), 1);
  assert.equal(await runVerify(files([{ id: "x" }]), WS, false, silent), 1);
});
