import assert from "node:assert/strict";
import { generateKeyPairSync, sign } from "node:crypto";
import { test } from "node:test";

import { readKeys, verifyResponse, type SigningKey } from "./check.js";

const WS = "11111111-1111-4111-8111-111111111111";
const ENTRY = "22222222-2222-4222-8222-222222222222";

function keyPair(keyId: string, retiredAt: string | null = null) {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const raw = publicKey.export({ format: "der", type: "spki" }).subarray(12);
  const key: SigningKey = { keyId, algorithm: "Ed25519", publicKey: raw.toString("base64"), createdAt: "2026-01-01T00:00:00Z", retiredAt };
  return { key, privateKey };
}

function signed(pair: ReturnType<typeof keyPair>, overrides: Record<string, unknown> = {}) {
  const content = JSON.stringify({
    entryId: ENTRY,
    fields: { title: "Hello", tags: ["a"], hero: "yomi-media:abc", rating: 3 },
    keyId: pair.key.keyId,
    locale: "ja",
    publishedAt: "2026-02-01T00:00:00Z",
    signedAt: "2026-02-01T00:00:00Z",
    url: "https://example.com/ja/hello",
    version: 1,
    workspaceId: WS,
    ...overrides,
  });
  return { keyId: pair.key.keyId, value: sign(null, Buffer.from(content), pair.privateKey).toString("base64"), content };
}

function entry(versionSignature: unknown, overrides: Record<string, unknown> = {}) {
  return {
    id: ENTRY,
    locale: "ja",
    url: "https://example.com/ja/hello",
    publishedAt: "2026-02-01T00:00:00Z",
    title: "Hello",
    tags: ["a"],
    rating: 3,
    hero: { url: "https://cms.example.com/media/abc" },
    versionSignature,
    ...overrides,
  };
}

test("a signed entry whose delivered values match is verified; values that cannot be compared are reported", () => {
  const pair = keyPair("k1");
  const [r] = verifyResponse({ data: { post: entry(signed(pair)) } }, [pair.key], WS);
  assert.equal(r!.outcome, "verified");
  assert.equal(r!.path, "data.post");
  assert.equal(r!.entryId, ENTRY);
  assert.deepEqual(r!.problems, []);
  assert.ok(r!.warnings.some((w) => w.startsWith("hero: not compared")));
});

test("a delivered value that differs from the signed one fails, but a different URL is only a warning", () => {
  const pair = keyPair("k1");
  const sig = signed(pair);
  const [title] = verifyResponse({ data: { post: entry(sig, { title: "Changed" }) } }, [pair.key], WS);
  assert.equal(title!.outcome, "failed");
  assert.ok(title!.problems.some((p) => p.startsWith("title differs")));
  const [url] = verifyResponse({ data: { post: entry(sig, { url: "https://example.com/new" }) } }, [pair.key], WS);
  assert.equal(url!.outcome, "verified");
  assert.ok(url!.warnings.some((w) => w.startsWith("url differs")));
  const [id] = verifyResponse({ data: { post: entry(sig, { id: "other" }) } }, [pair.key], WS);
  assert.equal(id!.outcome, "failed");
});

test("tampered content, an unknown key, another workspace and signing after retirement fail", () => {
  const pair = keyPair("k1");
  const sig = signed(pair);
  const cases: [string, unknown, SigningKey[], string][] = [
    ["tampered", { ...sig, content: sig.content.replace("Hello", "Hullo") }, [pair.key], WS],
    ["unknown key", sig, [keyPair("k2").key], WS],
    ["another workspace", sig, [pair.key], "33333333-3333-4333-8333-333333333333"],
    ["retired", sig, [{ ...pair.key, retiredAt: "2026-01-15T00:00:00Z" }], WS],
  ];
  for (const [what, s, keys, ws] of cases) {
    const [r] = verifyResponse({ data: { post: entry(s) } }, keys, ws);
    assert.equal(r!.outcome, "failed", what);
  }
  // 使い終える前に署名したものは、使い終えた鍵でも確かめられる
  const [before] = verifyResponse({ data: { post: entry(sig) } }, [{ ...pair.key, retiredAt: "2026-03-01T00:00:00Z" }], WS);
  assert.equal(before!.outcome, "verified");
});

test("every entry in lists and references is checked, unsigned ones are reported but do not fail", () => {
  const pair = keyPair("k1");
  const nested = entry(signed(pair), { related: [entry(null, { id: "x" })] });
  const reports = verifyResponse({ data: { posts: [nested] } }, [pair.key], WS);
  assert.deepEqual(
    reports.map((r) => [r.path, r.outcome]),
    [
      ["data.posts[0]", "verified"],
      ["data.posts[0].related[0]", "unsigned"],
    ],
  );
  // versionSignature の欄ごと消した記事も、署名のない記事として数える
  const { versionSignature: _removed, ...stripped } = entry(signed(pair));
  assert.deepEqual(verifyResponse({ data: { post: stripped } }, [pair.key], WS).map((r) => r.outcome), ["unsigned"]);
});

test("a reference whose entries are not published is not compared, but other values that disappeared still fail", () => {
  const pair = keyPair("k1");
  const target = "44444444-4444-4444-8444-444444444444";
  const sig = signed(pair, { fields: { title: "Hello", tags: ["a"], author: target, related: [target] } });
  const [r] = verifyResponse({ data: { post: entry(sig, { author: null, related: [] }) } }, [pair.key], WS);
  assert.equal(r!.outcome, "verified", r!.problems.join("; "));
  assert.ok(r!.warnings.some((w) => w.startsWith("author: not compared")));
  assert.ok(r!.warnings.some((w) => w.startsWith("related: not compared")));
  // 参照の形でない値が消えたとき、参照の形の値が別の値に変わったときは、失敗のまま
  for (const changed of [{ title: null }, { tags: [] }, { author: "55555555-5555-4555-8555-555555555555" }]) {
    const [removed] = verifyResponse({ data: { post: entry(sig, changed) } }, [pair.key], WS);
    assert.equal(removed!.outcome, "failed", JSON.stringify(changed));
  }
});

test("empty values match, GraphQL errors and malformed keys are rejected", () => {
  const pair = keyPair("k1");
  const sig = signed(pair, { fields: { title: "Hello", tags: [] } });
  const [r] = verifyResponse({ data: { post: entry(sig, { tags: [], rating: null, hero: null }) } }, [pair.key], WS);
  assert.equal(r!.outcome, "verified", r!.problems.join("; "));
  assert.throws(() => verifyResponse({ data: null, errors: [{ message: "x" }] }, [pair.key], WS));
  assert.deepEqual(readKeys({ keys: [pair.key] }), [pair.key]);
  assert.deepEqual(readKeys({ data: { signingKeys: [pair.key] } }), [pair.key]);
  assert.throws(() => readKeys({ keys: [{ keyId: 1 }] }));
  assert.throws(() => readKeys({ keys: [{ ...pair.key, publicKey: Buffer.alloc(16).toString("base64") }] }));
  assert.throws(() => readKeys({ keys: [{ ...pair.key, retiredAt: "yesterday" }] }));
});

test("an entry that does not select id, locale and publishedAt is not verified, nor is a mismatched key ID", () => {
  const pair = keyPair("k1");
  const sig = signed(pair);
  const { id: _id, publishedAt: _publishedAt, ...partial } = entry(sig);
  const [r] = verifyResponse({ data: { post: partial } }, [pair.key], WS);
  assert.equal(r!.outcome, "failed");
  assert.ok(r!.problems.some((p) => p.includes("select id, publishedAt")));
  const other = keyPair("k2");
  const [moved] = verifyResponse({ data: { post: entry({ ...signed(pair), keyId: "k2" }) } }, [pair.key, other.key], WS);
  assert.equal(moved!.outcome, "failed");
  // 大文字で渡したワークスペースIDでも同じ
  const [upper] = verifyResponse({ data: { post: entry(sig) } }, [pair.key], WS.toUpperCase());
  assert.equal(upper!.outcome, "verified");
});
