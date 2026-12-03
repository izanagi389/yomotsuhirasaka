// テンプレートの関数（と検索の対象・タイトルと要約のフィールドの指定）の、サーバーと同じ規則による早めの検査（13-security.md「デプロイ」: 判定はサーバーが行い、ここは早く知らせるだけ）。
// サーバーの検査は crates/schema/src/manifest.rs（INV-NODE-01、INV-HOOK-01）。

type Json = Record<string, unknown>;
export const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const list = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);

const SYNC_HOOKS = ["beforeSave", "beforePublish"];
/** 表示名（label）に書ける言語（管理画面の言語）と、名前の長さの上限。 */
const LABEL_LANGUAGES = ["ja", "en"];
const MAX_LABEL_CHARS = 50;

/** 表示名の検査（crates/schema/src/manifest.rs の check_label と同じ規則）。 */
function checkLabel(path: string, label: unknown, problems: string[]): void {
  if (label === undefined) return;
  if (!isObject(label)) {
    problems.push(`${path}: write an object such as { "ja": "...", "en": "..." }`);
    return;
  }
  const keys = Object.keys(label);
  for (const k of keys.filter((k) => !LABEL_LANGUAGES.includes(k))) {
    problems.push(`${path}.${k}: only ${LABEL_LANGUAGES.join(" and ")} can be written`);
  }
  if (!keys.some((k) => LABEL_LANGUAGES.includes(k))) problems.push(`${path}: write at least one of ${LABEL_LANGUAGES.join(" and ")}`);
  for (const k of LABEL_LANGUAGES) {
    const v = label[k];
    if (v === undefined) continue;
    // eslint-disable-next-line no-control-regex
    if (typeof v !== "string" || v.trim() === "" || [...v].length > MAX_LABEL_CHARS || /[\u0000-\u001f\u007f-\u009f]/.test(v)) {
      problems.push(`${path}.${k}: use 1 to ${MAX_LABEL_CHARS} characters without line breaks`);
    }
  }
}
const ASYNC_HOOKS = ["afterSave", "afterPublish", "afterUnpublish"];

/** 関数の宣言の検査。kind は、外部への送信を許すか（非同期のフック）と、ホスト関数を使えるか（変換関数は使えない）。 */
function checkFunction(path: string, f: unknown, kind: "async" | "sync" | "conversion", problems: string[]): void {
  if (!isObject(f)) return;
  const permissions = list(f["permissions"]);
  const hosts = list(f["allowedHosts"]);
  if (kind === "conversion") {
    if (permissions.length > 0 || hosts.length > 0 || list(f["secrets"]).length > 0) problems.push(`${path}.permissions: conversion functions are pure and cannot use host functions`);
    return;
  }
  const fetches = permissions.includes("http.fetch");
  if (fetches && kind !== "async") {
    problems.push(`${path}.permissions: "http.fetch" is only allowed in asynchronous hooks (${ASYNC_HOOKS.join(", ")})`);
  }
  if (fetches && hosts.length === 0) problems.push(`${path}.allowedHosts: list the hosts that "http.fetch" may send to`);
  if (!fetches && hosts.length > 0) problems.push(`${path}.allowedHosts: only for functions with the "http.fetch" permission`);
  const readsSecrets = permissions.includes("secrets.read");
  const secrets = list(f["secrets"]);
  if (readsSecrets && kind !== "async") {
    problems.push(`${path}.permissions: "secrets.read" is only allowed in asynchronous hooks (${ASYNC_HOOKS.join(", ")})`);
  }
  if (readsSecrets && secrets.length === 0) problems.push(`${path}.secrets: list the secrets this function reads`);
  if (!readsSecrets && secrets.length > 0) problems.push(`${path}.secrets: only for functions with the "secrets.read" permission`);
}

/** template.json の関数の宣言を検査し、問題の一覧を返す（空なら問題なし）。 */
export function checkTemplateFunctions(template: Json): string[] {
  const problems: string[] = [];
  const body = isObject(template["body"]) ? template["body"] : {};
  for (const [i, node] of list(body["customNodes"]).entries()) {
    if (!isObject(node)) continue;
    const path = `body.customNodes[${i}]`;
    if (node["toMarkdown"] === undefined || node["toMarkdown"] === null) {
      problems.push(`${path}.toMarkdown: a Markdown conversion function is required for every custom node (create one with: yomi node scaffold ${String(node["name"] ?? "<name>")})`);
    }
    checkFunction(`${path}.toMarkdown`, node["toMarkdown"], "conversion", problems);
    checkFunction(`${path}.toHtml`, node["toHtml"], "conversion", problems);
  }
  for (const [i, ct] of list(template["contentTypes"]).entries()) {
    if (!isObject(ct)) continue;
    checkLabel(`contentTypes[${i}].label`, ct["label"], problems);
    for (const [j, f] of list(ct["fields"]).entries()) {
      if (isObject(f)) checkLabel(`contentTypes[${i}].fields[${j}].label`, f["label"], problems);
    }
    // 検索・質問応答の対象にできるのは text と richtext だけ（crates/schema/src/manifest.rs と同じ規則）
    for (const [j, f] of list(ct["fields"]).entries()) {
      if (isObject(f) && f["searchable"] === true && f["type"] !== "text" && f["type"] !== "richtext") {
        problems.push(`contentTypes[${i}].fields[${j}].searchable: only text and richtext fields can be searchable`);
      }
    }
    // 循環しない参照にできるのは、自分のコンテンツタイプを指す単数の参照だけ（グループの中は不可。crates/schema/src/manifest.rs と同じ規則）
    for (const [j, f] of list(ct["fields"]).entries()) {
      if (!isObject(f)) continue;
      const path = `contentTypes[${i}].fields[${j}]`;
      if (f["acyclic"] === true && !(f["type"] === "reference" && f["multiple"] !== true && f["referenceTo"] === ct["name"])) {
        problems.push(`${path}.acyclic: only a single reference to its own content type can be acyclic`);
      }
      for (const [k, inner] of list(f["fields"]).entries()) {
        if (isObject(inner) && inner["acyclic"] === true) {
          problems.push(`${path}.fields[${k}].acyclic: only a single reference to its own content type can be acyclic`);
        }
      }
    }
    // 記事のタイトルと要約のフィールド（執筆支援の案を当てる先）は、text のフィールドで、同じフィールドではないこと
    const isText = (name: unknown) => list(ct["fields"]).some((f) => isObject(f) && f["name"] === name && f["type"] === "text");
    for (const key of ["titleField", "summaryField"]) {
      if (typeof ct[key] === "string" && !isText(ct[key])) problems.push(`contentTypes[${i}].${key}: must name a text field`);
    }
    if (typeof ct["summaryField"] === "string" && ct["summaryField"] === ct["titleField"]) {
      problems.push(`contentTypes[${i}].summaryField: must not be the same field as titleField`);
    }
    checkFunction(`contentTypes[${i}].urlFunction`, ct["urlFunction"], "sync", problems);
    const hooks = isObject(ct["hooks"]) ? ct["hooks"] : {};
    for (const k of SYNC_HOOKS) checkFunction(`contentTypes[${i}].hooks.${k}`, hooks[k], "sync", problems);
    for (const k of ASYNC_HOOKS) checkFunction(`contentTypes[${i}].hooks.${k}`, hooks[k], "async", problems);
  }
  return problems;
}
