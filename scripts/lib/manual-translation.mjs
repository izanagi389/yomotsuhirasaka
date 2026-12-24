// 日本語版（正本）と英語版の手順書の対応（docs/decisions/14-release.md「手順書」）。
import { join, relative } from "node:path";

export const MANUAL = "docs/manual";
export const MANUAL_EN = "docs/manual/en";

// まだ英語版のないファイル（日本語版の `docs/manual/` からの位置）。訳したら行を消す。増やさない。
export const UNTRANSLATED = [
  "developer/answer-api.md",
  "developer/api-only.md",
  "developer/delivery-api.md",
  "developer/mcp.md",
  "developer/signing.md",
  "editor/README.md",
  "editor/editor.md",
  "editor/organization-admin.md",
  "editor/workspace-admin.md",
];

export function isEnglish(file) {
  return !relative(MANUAL_EN, file).startsWith("..");
}

// 英語版のファイルに対する、日本語版のファイル。
export function japaneseOf(englishFile) {
  return join(MANUAL, relative(MANUAL_EN, englishFile));
}

// まだ訳していないページへの、英語版の中からのリンクか（訳すまでのあいだ、リンク切れとして扱わない）。
export function isAwaitingTranslation(file) {
  return isEnglish(file) && UNTRANSLATED.includes(relative(MANUAL_EN, file));
}
