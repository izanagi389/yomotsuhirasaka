#!/usr/bin/env node
// CMSのCLI。テンプレートのデプロイ（`yomi deploy`・`yomi schema build`）、配信APIの SDL の書き出し（`yomi schema sdl`）、カスタムノードの雛形（`yomi node scaffold`）、
// 既存のブログからの取り込み（`yomi import`）、公開版の署名の確かめ（`yomi verify`）。
// メッセージは英語（CLAUDE.md「言語」）。トークンは環境変数 YOMI_TOKEN で渡す（引数に書くとプロセスの一覧に出るため）。

import { writeFileSync } from "node:fs";
import { parseArgs } from "node:util";
import { ApiError, Client, checkBaseUrl } from "./api.js";
import { ConfigError, loadConfig } from "./import/config.js";
import { runImport, type Logger } from "./import/run.js";
import { deploy } from "./schema/deploy.js";
import { scaffoldNode } from "./schema/scaffold.js";
import { exportSdl } from "./schema/sdl.js";
import { type Manifest, TemplateError, loadTemplate } from "./schema/template.js";
import { runVerify, type Source } from "./verify/run.js";

const USAGE = `Usage:
  yomi deploy <template folder> --url <CMS URL> [--dry-run] [--allow-destructive] [--allow-broken-queries]
  yomi schema build <template folder> [--out <manifest .json>]
  yomi schema sdl <template folder> [--out <schema .graphql>]
  yomi node scaffold <node name> --template <template folder> [--inline]
  yomi import <folder> --url <CMS URL> --workspace <workspace ID> --redirects <output.json>
             [--config <import config .json>] [--static-dir <folder>]
  yomi verify --url <CMS URL> --workspace <workspace ID> --query <registered query ID> [--variables <JSON>] [--require-signed]
  yomi verify --file <saved response .json> --keys <saved signing keys .json> --workspace <workspace ID> [--require-signed]

The template folder is templates/<template name>/ and holds template.json.
Functions (urlFunction, hooks, custom node conversions) are TypeScript files in the template
folder, referred to as { "file": "./functions/x.ts" }; only relative imports inside the folder
are allowed.

Environment:
  YOMI_TOKEN     personal token: "deploy" scope for deploy (server or organization administrator), "read" and "write" scopes for import
  YOMI_READ_KEY  delivery API key with the "read" scope, for verify (not needed with --file)

verify checks every versionSignature in the response of a registered query (or a saved response)
against the workspace's public signing keys, and compares the signed values with the delivered ones.
Entries without a signature are warnings; with --require-signed they fail.`;

const log: Logger = {
  info: (m) => process.stdout.write(`${m}\n`),
  warn: (m) => process.stderr.write(`warning: ${m}\n`),
  error: (m) => process.stderr.write(`error: ${m}\n`),
};

function token(): string | null {
  const t = process.env["YOMI_TOKEN"];
  if (!t) log.error("set YOMI_TOKEN to a personal token");
  return t || null;
}

/** `yomi schema build` と `yomi schema sdl`: テンプレートから作ったものを `--out` のファイルか標準出力に書く。 */
async function schemaOutput(rest: string[], render: (manifest: Manifest) => string | Promise<string>): Promise<number> {
  const { values, positionals } = parseArgs({ args: rest, allowPositionals: true, options: { out: { type: "string" } } });
  if (positionals.length !== 1) {
    process.stderr.write(`${USAGE}\n`);
    return 2;
  }
  const { manifest } = await loadTemplate(positionals[0]!);
  const text = await render(manifest);
  const output = text.endsWith("\n") ? text : `${text}\n`;
  if (values.out) writeFileSync(values.out, output);
  else process.stdout.write(output);
  return 0;
}

/** `yomi deploy`: サーバーで試行してから、デプロイする。 */
async function deployCommand(rest: string[]): Promise<number> {
  const { values, positionals } = parseArgs({
    args: rest,
    allowPositionals: true,
    options: {
      url: { type: "string" },
      "dry-run": { type: "boolean", default: false },
      "allow-destructive": { type: "boolean", default: false },
      "allow-broken-queries": { type: "boolean", default: false },
    },
  });
  if (positionals.length !== 1 || !values.url) {
    process.stderr.write(`${USAGE}\n`);
    return 2;
  }
  const t = token();
  if (!t) return 2;
  const base = checkBaseUrl(values.url);
  const { name, manifest } = await loadTemplate(positionals[0]!);
  return deploy(
    new Client(base, t),
    name,
    manifest,
    { dryRun: values["dry-run"], allowDestructive: values["allow-destructive"], allowBrokenQueries: values["allow-broken-queries"] },
    log,
  );
}

/** `yomi verify`: 公開版の署名を確かめる（06-corrections-and-freshness.md「改ざんの検知」）。 */
async function verifyCommand(rest: string[]): Promise<number> {
  const { values, positionals } = parseArgs({
    args: rest,
    allowPositionals: true,
    options: {
      url: { type: "string" },
      workspace: { type: "string" },
      query: { type: "string" },
      variables: { type: "string" },
      file: { type: "string" },
      keys: { type: "string" },
      "require-signed": { type: "boolean", default: false },
    },
  });
  const online = values.url !== undefined && values.query !== undefined && values.file === undefined && values.keys === undefined;
  const offline = values.file !== undefined && values.keys !== undefined && values.url === undefined && values.query === undefined && values.variables === undefined;
  if (positionals.length !== 0 || !values.workspace || online === offline) {
    process.stderr.write(`${USAGE}\n`);
    return 2;
  }
  let source: Source;
  if (online) {
    const readKey = process.env["YOMI_READ_KEY"];
    if (!readKey) {
      log.error("set YOMI_READ_KEY to a delivery API key with the read scope");
      return 2;
    }
    let variables: unknown = {};
    try {
      variables = values.variables === undefined ? {} : (JSON.parse(values.variables) as unknown);
    } catch {
      variables = null;
    }
    if (variables === null || typeof variables !== "object" || Array.isArray(variables)) {
      log.error("--variables: must be a JSON object");
      return 2;
    }
    source = { kind: "online", base: checkBaseUrl(values.url!), readKey, queryId: values.query!, variables };
  } else {
    source = { kind: "file", responseFile: values.file!, keysFile: values.keys! };
  }
  try {
    return await runVerify(source, values.workspace, values["require-signed"], log);
  } catch (e) {
    if (e instanceof ApiError) throw e;
    // 応答や鍵の一覧が読めない・形が違う、など
    log.error((e as Error).message);
    return 1;
  }
}

/** `yomi node scaffold`: カスタムノードの変換関数の雛形を作り、template.json に足す宣言を表示する。 */
function nodeScaffold(rest: string[]): number {
  const { values, positionals } = parseArgs({
    args: rest,
    allowPositionals: true,
    options: { template: { type: "string" }, inline: { type: "boolean", default: false } },
  });
  if (positionals.length !== 1 || !values.template) {
    process.stderr.write(`${USAGE}\n`);
    return 2;
  }
  const { file, declaration } = scaffoldNode(values.template, positionals[0]!, { inline: values.inline });
  log.info(`created ${file}`);
  log.info("add this to body.customNodes in template.json:");
  log.info(JSON.stringify(declaration, null, 2));
  return 0;
}

async function main(argv: string[]): Promise<number> {
  const [command, ...rest] = argv;
  try {
    if (command === "deploy") return await deployCommand(rest);
    // build: マニフェストを書き出す（デプロイしない。中身を確かめるため）
    if (command === "schema" && rest[0] === "build") return await schemaOutput(rest.slice(1), (m) => JSON.stringify(m, null, 2));
    // sdl: 配信APIの SDL を書き出す。サーバーには問い合わせない（02-schema-and-delivery-api.md「SDL の書き出し」）
    if (command === "schema" && rest[0] === "sdl") return await schemaOutput(rest.slice(1), exportSdl);
    if (command === "node" && rest[0] === "scaffold") return nodeScaffold(rest.slice(1));
    if (command === "verify") return await verifyCommand(rest);
  } catch (e) {
    if (e instanceof TemplateError) {
      log.error(e.message);
      return 1;
    }
    if (e instanceof ApiError) {
      log.error(`${e.code}: ${e.message}`);
      return 1;
    }
    if (e instanceof TypeError && "code" in e && String(e.code).startsWith("ERR_PARSE_ARGS")) {
      process.stderr.write(`error: ${e.message}\n${USAGE}\n`);
      return 2;
    }
    if (e instanceof Error && e.message.startsWith("--url")) {
      log.error(e.message);
      return 2;
    }
    throw e;
  }
  if (command !== "import") {
    process.stderr.write(`${USAGE}\n`);
    return 2;
  }
  let parsed;
  try {
    parsed = parseArgs({
      args: rest,
      allowPositionals: true,
      options: {
        url: { type: "string" },
        workspace: { type: "string" },
        config: { type: "string" },
        redirects: { type: "string" },
        "static-dir": { type: "string" },
      },
    });
  } catch (e) {
    process.stderr.write(`error: ${(e as Error).message}\n${USAGE}\n`);
    return 2;
  }
  const { values, positionals } = parsed;
  if (positionals.length !== 1 || !values.url || !values.workspace || !values.redirects) {
    process.stderr.write(`${USAGE}\n`);
    return 2;
  }
  const t = token();
  if (!t) return 2;
  let base: URL;
  let config;
  try {
    base = checkBaseUrl(values.url);
    config = loadConfig(values.config);
  } catch (e) {
    log.error((e as Error).message);
    return e instanceof ConfigError ? 1 : 2;
  }
  return runImport(
    new Client(base, t),
    { sourceDir: positionals[0]!, workspaceId: values.workspace, config, redirectOutput: values.redirects, staticDir: values["static-dir"] },
    log,
  );
}

main(process.argv.slice(2)).then(
  (code) => process.exit(code),
  (e: unknown) => {
    log.error(e instanceof Error ? e.message : String(e));
    process.exit(3);
  },
);
