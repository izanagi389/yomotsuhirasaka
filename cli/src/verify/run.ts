// `yomi verify`: 配信APIの登録済みのクエリ（または保存した応答）の中の公開版の署名を確かめ、結果を表示する。
// 読み取り用のキーは環境変数で受け取り、ログに出さない。公開鍵は、キーの要らない well-known から取る。

import { readFileSync } from "node:fs";
import { Client } from "../api.js";
import { type EntryReport, type SigningKey, readKeys, verifyResponse } from "./check.js";

export interface Output {
  info(message: string): void;
  warn(message: string): void;
  error(message: string): void;
}

export type Source =
  | { kind: "online"; base: URL; readKey: string; queryId: string; variables: unknown }
  | { kind: "file"; responseFile: string; keysFile: string };

/** 確かめて表示する。すべて検証できたら 0、検証できない記事があれば 1（`requireSigned` なら署名のない版も 1）。 */
export async function runVerify(source: Source, workspaceId: string, requireSigned: boolean, out: Output): Promise<number> {
  const { response, keys } = source.kind === "online" ? await fetchOnline(source, workspaceId) : readFiles(source);
  const reports = verifyResponse(response, keys, workspaceId);
  if (reports.length === 0) {
    out.error("the response has no entries with versionSignature; select versionSignature { keyId value content } in the query");
    return 1;
  }
  for (const r of reports) print(r, out);
  const failed = reports.filter((r) => r.outcome === "failed").length;
  const unsigned = reports.filter((r) => r.outcome === "unsigned").length;
  out.info(`${reports.length - failed - unsigned} verified, ${unsigned} unsigned, ${failed} failed`);
  if (requireSigned && unsigned > 0) {
    // 署名を消して書き換えた版を、終了コードだけを見る CI でも見逃さないため
    out.error(`${unsigned} entries are not signed (--require-signed)`);
    return 1;
  }
  return failed === 0 ? 0 : 1;
}

function print(r: EntryReport, out: Output): void {
  const label = `${r.path}${r.entryId === null ? "" : ` (${r.entryId})`}`;
  if (r.outcome === "failed") out.error(`${label}: not verified`);
  else out.info(`${label}: ${r.outcome}`);
  for (const p of r.problems) out.error(`  ${p}`);
  for (const w of r.warnings) out.warn(`  ${label}: ${w}`);
}

async function fetchOnline(source: Extract<Source, { kind: "online" }>, workspaceId: string): Promise<{ response: unknown; keys: SigningKey[] }> {
  const ws = encodeURIComponent(workspaceId);
  const prefix = source.base.pathname.replace(/\/+$/, "");
  const res = await fetch(new URL(`${prefix}/.well-known/yomi-signing-keys/${ws}`, source.base), { redirect: "error" });
  if (!res.ok) throw new Error(`cannot get the signing keys: HTTP ${res.status}`);
  const keys = readKeys(await res.json());
  // 変数を URL に載せないよう POST で実行する
  const response = await new Client(source.base, source.readKey).request("POST", `/ws/${ws}/graphql`, {
    json: { id: source.queryId, variables: source.variables },
  });
  return { response, keys };
}

function readFiles(source: Extract<Source, { kind: "file" }>): { response: unknown; keys: SigningKey[] } {
  return { response: readJson(source.responseFile), keys: readKeys(readJson(source.keysFile)) };
}

function readJson(file: string): unknown {
  try {
    return JSON.parse(readFileSync(file, "utf8")) as unknown;
  } catch (e) {
    throw new Error(`cannot read ${file} as JSON: ${(e as Error).message}`);
  }
}
