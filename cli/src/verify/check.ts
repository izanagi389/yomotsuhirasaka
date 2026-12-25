// 公開版の署名の確かめ（06-corrections-and-freshness.md「改ざんの検知」）。ネットにはつながない部分。
// 配信APIの応答の中の versionSignature をすべて探し、公開鍵で署名を確かめ、署名した JSON の値と配信の値を比べる。
// 署名の検証は Node.js の crypto（Ed25519）で行う（暗号処理を自作しない）。

import { createPublicKey, verify } from "node:crypto";

/** 公開鍵の一覧の1件（`/.well-known/yomi-signing-keys/<ワークスペースID>` と配信APIの signingKeys と同じ形）。 */
export interface SigningKey {
  keyId: string;
  algorithm: string;
  /** 生の32バイトの Base64 */
  publicKey: string;
  createdAt: string;
  retiredAt: string | null;
}

export type Outcome = "verified" | "unsigned" | "failed";

/** 1件の記事の結果。 */
export interface EntryReport {
  /** 応答の中の場所（例: data.post、data.posts[2]） */
  path: string;
  entryId: string | null;
  outcome: Outcome;
  /** 検証できなかった理由 */
  problems: string[];
  /** 失敗ではないが知らせること（URL の違い、比べていないフィールド） */
  warnings: string[];
}

// Ed25519 の公開鍵の DER の決まった先頭（RFC 8410）。後ろに生の32バイトが続く
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");
const ED25519_PUBLIC_KEY_BYTES = 32;

/** 配信の記事の共通のフィールドのうち、署名した JSON の外側の値と比べるもの以外（フィールドとしては比べない）。 */
const COMMON_FIELDS = new Set(["id", "locale", "url", "publishedAt", "firstPublishedAt", "versionSignature", "__typename"]);

/** 公開鍵の一覧を読む（well-known の `{ keys }`、配信APIの `{ data: { signingKeys } }`、配列のどれでも）。 */
export function readKeys(raw: unknown): SigningKey[] {
  const r = raw as { keys?: unknown; data?: { signingKeys?: unknown } | null } | unknown[] | null;
  const list = Array.isArray(r) ? r : (r?.keys ?? r?.data?.signingKeys);
  if (!Array.isArray(list)) throw new Error("the signing keys are not a list (expected { keys: [...] })");
  return list.map((k) => {
    const key = k as Partial<SigningKey> | null;
    if (
      key === null ||
      typeof key !== "object" ||
      typeof key.keyId !== "string" ||
      typeof key.algorithm !== "string" ||
      typeof key.publicKey !== "string" ||
      typeof key.createdAt !== "string" ||
      !(key.retiredAt === null || typeof key.retiredAt === "string")
    ) {
      throw new Error("a signing key has an unexpected shape");
    }
    if (Buffer.from(key.publicKey, "base64").length !== ED25519_PUBLIC_KEY_BYTES) throw new Error(`signing key ${key.keyId}: not a 32-byte Ed25519 public key`);
    if (Number.isNaN(Date.parse(key.createdAt)) || (key.retiredAt !== null && Number.isNaN(Date.parse(key.retiredAt)))) {
      throw new Error(`signing key ${key.keyId}: createdAt or retiredAt is not a date`);
    }
    return { keyId: key.keyId, algorithm: key.algorithm, publicKey: key.publicKey, createdAt: key.createdAt, retiredAt: key.retiredAt };
  });
}

/** GraphQL の応答の中の記事（versionSignature を持つオブジェクト）をすべて確かめる。 */
export function verifyResponse(response: unknown, keys: SigningKey[], workspace: string): EntryReport[] {
  // UUID は大文字で渡されても同じワークスペース
  const workspaceId = workspace.toLowerCase();
  const body = response as { data?: unknown; errors?: unknown } | null;
  if (body === null || typeof body !== "object" || !("data" in body)) throw new Error("not a GraphQL response (no data)");
  if (Array.isArray(body.errors) && body.errors.length > 0) throw new Error("the response has GraphQL errors");
  const reports: EntryReport[] = [];
  walk(body.data, "data", (entry, path) => reports.push(verifyEntry(entry, path, keys, workspaceId)));
  return reports;
}

function walk(value: unknown, path: string, visit: (entry: Record<string, unknown>, path: string) => void): void {
  if (Array.isArray(value)) {
    value.forEach((v, i) => walk(v, `${path}[${i}]`, visit));
    return;
  }
  if (value === null || typeof value !== "object") return;
  const record = value as Record<string, unknown>;
  // 記事の目印（id・locale・publishedAt）があるのに versionSignature の欄そのものがない記事も、署名のない記事として数える
  // （保存した応答から欄ごと消されても、--require-signed で失敗にするため）
  if (Object.hasOwn(record, "versionSignature")) visit(record, path);
  else if (["id", "locale", "publishedAt"].every((k) => Object.hasOwn(record, k))) visit({ ...record, versionSignature: null }, path);
  for (const [k, v] of Object.entries(record)) {
    if (k !== "versionSignature") walk(v, `${path}.${k}`, visit);
  }
}

interface Signed {
  workspaceId: string;
  entryId: string;
  locale: string;
  version: number;
  url: string | null;
  publishedAt: string;
  signedAt: string;
  keyId: string;
  fields: Record<string, unknown>;
}

function verifyEntry(entry: Record<string, unknown>, path: string, keys: SigningKey[], workspaceId: string): EntryReport {
  const entryId = typeof entry["id"] === "string" ? entry["id"] : null;
  const report: EntryReport = { path, entryId, outcome: "failed", problems: [], warnings: [] };
  const sig = entry["versionSignature"] as { keyId?: unknown; value?: unknown; content?: unknown } | null;
  if (sig === null) {
    report.outcome = "unsigned";
    report.warnings.push("this version is not signed yet (preview, erased, published before signing, or waiting to be signed again after a template switch)");
    return report;
  }
  if (typeof sig !== "object" || typeof sig.keyId !== "string" || typeof sig.value !== "string" || typeof sig.content !== "string") {
    report.problems.push("versionSignature must select keyId, value and content");
    return report;
  }
  const key = keys.find((k) => k.keyId === sig.keyId);
  if (key === undefined) {
    report.problems.push(`no public key ${sig.keyId} in the workspace's signing keys`);
    return report;
  }
  if (key.algorithm !== "Ed25519") {
    report.problems.push(`unsupported algorithm ${key.algorithm}`);
    return report;
  }
  const publicKey = createPublicKey({ key: Buffer.concat([ED25519_SPKI_PREFIX, Buffer.from(key.publicKey, "base64")]), format: "der", type: "spki" });
  if (!verify(null, Buffer.from(sig.content, "utf8"), publicKey, Buffer.from(sig.value, "base64"))) {
    report.problems.push("the signature does not match the signed content");
    return report;
  }
  let signed: Signed;
  try {
    signed = JSON.parse(sig.content) as Signed;
  } catch {
    report.problems.push("the signed content is not JSON");
    return report;
  }
  compareSigned(entry, signed, key, workspaceId, report);
  report.outcome = report.problems.length === 0 ? "verified" : "failed";
  return report;
}

/** 署名した JSON の値と、配信の値・確かめる条件を比べる。 */
function compareSigned(entry: Record<string, unknown>, signed: Signed, key: SigningKey, workspaceId: string, report: EntryReport): void {
  const p = report.problems;
  if (signed.keyId !== key.keyId) p.push("the signed content names another key");
  if (typeof signed.workspaceId !== "string" || signed.workspaceId.toLowerCase() !== workspaceId) p.push(`signed for another workspace (${String(signed.workspaceId)})`);
  // 使い終えた鍵で、使い終えた後に署名したものは認めない
  const signedAt = Date.parse(signed.signedAt);
  if (Number.isNaN(signedAt)) p.push("the signed content has no valid signedAt");
  else if (key.retiredAt !== null && signedAt > Date.parse(key.retiredAt)) p.push("signed after the key was retired");
  const outer: [string, unknown][] = [
    ["id", signed.entryId],
    ["locale", signed.locale],
    ["publishedAt", signed.publishedAt],
  ];
  // 選んでいないと、別の記事や古い版の署名を付け替えても気づけないので、必ず比べる
  const missing = outer.map(([name]) => name).filter((name) => !Object.hasOwn(entry, name));
  if (missing.length > 0) p.push(`select ${missing.join(", ")} next to versionSignature in the query to verify this entry`);
  for (const [name, value] of outer) {
    if (Object.hasOwn(entry, name) && entry[name] !== value) p.push(`${name} differs: delivered ${JSON.stringify(entry[name])}, signed ${JSON.stringify(value)}`);
  }
  // URL は、URL の作り方を変えて計算し直すと配信の値だけが変わるので、違っても失敗にしない
  if (Object.hasOwn(entry, "url") && entry["url"] !== signed.url) {
    report.warnings.push(`url differs: delivered ${JSON.stringify(entry["url"])}, signed ${JSON.stringify(signed.url)}`);
  }
  const fields = signed.fields !== null && typeof signed.fields === "object" ? signed.fields : {};
  for (const [name, delivered] of Object.entries(entry)) {
    // 配信の名前（別名を付けたときは別名）と、署名したフィールドの名前が同じものだけを比べる
    if (COMMON_FIELDS.has(name) || !Object.hasOwn(fields, name)) continue;
    const value = fields[name];
    if (isEmpty(delivered) && isReferenceIds(value)) {
      report.warnings.push(`${name}: not compared (nothing was delivered for a signed ID; expected if this is a reference and none of its entries is published)`);
      continue;
    }
    if (!isSimple(value) || !isSimple(delivered)) {
      report.warnings.push(`${name}: not compared (only text, number, boolean, date and select values are compared)`);
      continue;
    }
    if (!sameSimple(delivered, value)) p.push(`${name} differs: delivered ${JSON.stringify(delivered)}, signed ${JSON.stringify(value)}`);
  }
}

type Simple = string | number | boolean | null | (string | number | boolean)[];

/** 配信と保存で同じ形になる値（文字列・数・真偽・null と、それらの配列）。 */
function isSimple(v: unknown): v is Simple {
  const primitive = (x: unknown) => typeof x === "string" || typeof x === "number" || typeof x === "boolean";
  return v === null || v === undefined || primitive(v) || (Array.isArray(v) && v.every(primitive));
}

/** 値がない。値のないフィールドは、配信では null（複数選べる選択肢や参照は空の配列）になる。 */
function isEmpty(v: unknown): boolean {
  return v === null || v === undefined || (Array.isArray(v) && v.length === 0);
}

const UUID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;

/**
 * 参照のフィールドの保存した形（翻訳グループの ID か、その配列）に見える。
 * 参照先がどれも公開されていないと配信は空になるので、値が消えたのか、参照先が非公開なのかを応答からは区別できない。
 * 署名した JSON にフィールドの種類は入っていないので、値の形で見分ける。
 */
function isReferenceIds(signed: unknown): boolean {
  const ids = Array.isArray(signed) ? signed : [signed];
  return ids.length > 0 && ids.every((id) => typeof id === "string" && UUID.test(id));
}

function sameSimple(delivered: Simple | undefined, signed: Simple | undefined): boolean {
  if (isEmpty(delivered) && isEmpty(signed)) return true;
  return JSON.stringify(delivered) === JSON.stringify(signed);
}
