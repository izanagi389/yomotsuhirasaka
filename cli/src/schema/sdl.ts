// 配信APIの SDL の書き出し（`yomi schema sdl`。02-schema-and-delivery-api.md「SDL の書き出し」）。
//
// サーバーと同じ Rust のコードでスキーマの形を組み立てる WebAssembly（crates/schema-wasm、WASI）を、Node の WASI で
// 動かす。サーバーには問い合わせない。WebAssembly にはフォルダーを渡さないので、ファイルやネットワークには触れない。
// マニフェストは標準入力で渡し、結果の JSON（{"sdl"} か {"errors"}）を標準出力で受け取る。Node の WASI は
// 標準入出力にファイルを要するので、一時フォルダーのファイルを使い、終わったら消す。

import { closeSync, existsSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { isObject } from "./checks.js";
import { TemplateError } from "./errors.js";
import type { Manifest } from "./template.js";

/** CLI の dist に置く WebAssembly（scripts/build-schema-wasm.sh が作る。リリースの添付ファイルにもある）。 */
export const WASM_FILE = fileURLToPath(new URL("../yomi-schema.wasm", import.meta.url));

/** SDL を書き出せなかった（WebAssembly がない、マニフェストに問題がある）。テンプレートの誤りと同じく利用者に見せる。 */
const sdlError = (lines: string[]) => new TemplateError(lines.join("\n  "));

/**
 * Node の WASI を読み込む。WASI は実験的な機能で、読み込むと警告を出すので、その間だけ WASI の警告を出さない
 * （ほかの警告はそのまま出す）。
 */
async function loadWasi(): Promise<typeof import("node:wasi").WASI> {
  const original = process.emitWarning;
  process.emitWarning = ((warning: string | Error, ...rest: unknown[]) => {
    const text = typeof warning === "string" ? warning : warning.message;
    if (text.includes("WASI")) return;
    Reflect.apply(original, process, [warning, ...rest]);
  }) satisfies typeof process.emitWarning;
  try {
    return (await import("node:wasi")).WASI;
  } finally {
    process.emitWarning = original;
  }
}

/** WebAssembly の出力（JSON）を読む。 */
function parseOutput(text: string): { sdl: string } | { errors: string[] } {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    throw sdlError([`the schema module returned an unreadable result: ${text.slice(0, 200)}`]);
  }
  if (isObject(value)) {
    const { sdl, errors } = value;
    if (typeof sdl === "string") return { sdl };
    if (Array.isArray(errors) && errors.every((e) => typeof e === "string")) return { errors };
  }
  throw sdlError([`the schema module returned an unexpected result: ${text.slice(0, 200)}`]);
}

/** マニフェストから、配信APIの SDL を作る。 */
export async function exportSdl(manifest: Manifest, wasmFile: string = WASM_FILE): Promise<string> {
  if (!existsSync(wasmFile)) {
    throw sdlError([
      `${wasmFile} is missing.`,
      "Download yomi-schema.wasm from the GitHub release of your CMS version and put it there,",
      "or build it with scripts/build-schema-wasm.sh (needs Rust and `rustup target add wasm32-wasip1`).",
    ]);
  }
  const WASI = await loadWasi();
  const module = await WebAssembly.compile(readFileSync(wasmFile));
  const dir = mkdtempSync(join(tmpdir(), "yomi-sdl-"));
  try {
    const input = join(dir, "manifest.json");
    const output = join(dir, "result.json");
    writeFileSync(input, JSON.stringify(manifest));
    const stdin = openSync(input, "r");
    const stdout = openSync(output, "w");
    try {
      // フォルダーを渡さない（preopens が空）ので、WebAssembly からはファイルを読み書きできない
      const wasi = new WASI({ version: "preview1", args: ["yomi-schema"], env: {}, preopens: {}, stdin, stdout, stderr: 2, returnOnExit: true });
      const instance = await WebAssembly.instantiate(module, { wasi_snapshot_preview1: wasi.wasiImport });
      wasi.start(instance);
    } finally {
      closeSync(stdin);
      closeSync(stdout);
    }
    const result = parseOutput(readFileSync(output, "utf8"));
    if ("errors" in result) throw sdlError(["the template is not valid:", ...result.errors]);
    return result.sdl;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}
