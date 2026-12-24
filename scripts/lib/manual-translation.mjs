// 日本語版（正本）と英語版の手順書の対応（docs/decisions/14-release.md「手順書」）。
import { join, relative } from "node:path";

export const MANUAL = "docs/manual";
export const MANUAL_EN = "docs/manual/en";

export function isEnglish(file) {
  return !relative(MANUAL_EN, file).startsWith("..");
}

// 英語版のファイルに対する、日本語版のファイル。
export function japaneseOf(englishFile) {
  return join(MANUAL, relative(MANUAL_EN, englishFile));
}
