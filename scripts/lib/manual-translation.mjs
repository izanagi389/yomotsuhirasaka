// 日本語版（正本）と英語版の手順書の対応（docs/decisions/14-release.md「手順書」）。
import { join, relative } from "node:path";

export const MANUAL = "docs/manual";
export const MANUAL_EN = "docs/manual/en";

// まだ英語版のないファイル（日本語版の `docs/manual/` からの位置）。訳したら行を消す。増やさない。
export const UNTRANSLATED = [
  "operator/README.md",
  "operator/backup.md",
  "operator/config.md",
  "operator/incident.md",
  "operator/install.md",
  "operator/llm.md",
  "operator/monitoring.md",
  "operator/organizations.md",
  "operator/scaling.md",
  "operator/update.md",
  "operator/workspaces.md",
  "developer/README.md",
  "developer/answer-api.md",
  "developer/api-only.md",
  "developer/delivery-api.md",
  "developer/functions.md",
  "developer/getting-started.md",
  "developer/mcp.md",
  "developer/nuxt-module.md",
  "developer/signing.md",
  "developer/templates-and-cli.md",
  "developer/webhooks.md",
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
