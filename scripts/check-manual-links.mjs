#!/usr/bin/env node
// マニュアル（docs/manual）と README の中のリンクが切れていないことを確かめる。
// 確かめるのは、リポジトリの中へのリンク（ファイルがあるか）と、`#見出し`（リンク先にその見出しがあるか）だけ。
// 外部のサイト（https: など）は確かめない（CI がネットワークや外部のサイトの都合で止まらないように）。
// 見出しの名前は GitHub と同じ規則で作る（小文字にし、記号を消し、空白をハイフンにし、同じ見出しの2つ目からは -1 などを付ける）。
import { existsSync, readFileSync } from "node:fs";
import { dirname, relative, resolve } from "node:path";
import { markdownFiles, parseHeading, parseMarkdown } from "./lib/markdown.mjs";
import { MANUAL, isAwaitingTranslation } from "./lib/manual-translation.mjs";

const FILES = ["README.md", "README.en.md", ...markdownFiles(MANUAL)];

function proseLines(file) {
  return parseMarkdown(readFileSync(file, "utf8")).prose;
}

function headingSlug(heading) {
  return heading
    .replace(/`/g, "")
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\p{M}\- _]/gu, "")
    .replace(/ /g, "-");
}

const anchorCache = new Map();
function anchorsOf(file) {
  if (!anchorCache.has(file)) {
    const counts = new Map();
    const anchors = new Set();
    for (const { text } of proseLines(file)) {
      const heading = parseHeading(text);
      if (!heading) continue;
      const base = headingSlug(heading.title);
      const n = counts.get(base) ?? 0;
      counts.set(base, n + 1);
      anchors.add(n === 0 ? base : `${base}-${n}`);
    }
    anchorCache.set(file, anchors);
  }
  return anchorCache.get(file);
}

const problems = [];
for (const file of FILES) {
  for (const { text, number } of proseLines(file)) {
    // `…` の中はリンクではない
    for (const [, target] of text.replace(/`[^`]*`/g, "").matchAll(/\]\(([^)\s]+)\)/g)) {
      if (/^[a-z][a-z0-9+.-]*:/i.test(target)) continue;
      const [path, hash] = target.split("#");
      const dest = path ? resolve(dirname(file), decodeURIComponent(path)) : resolve(file);
      const where = `${relative(".", file)}:${number}`;
      if (isAwaitingTranslation(dest)) continue;
      if (!existsSync(dest)) {
        problems.push(`${where}: no such file: ${target}`);
      } else if (hash && dest.endsWith(".md") && !anchorsOf(dest).has(decodeURIComponent(hash).toLowerCase())) {
        problems.push(`${where}: no such heading: ${target}`);
      }
    }
  }
}

if (problems.length > 0) {
  for (const p of problems) console.error(p);
  process.exit(1);
}
console.log("manual links are fine");
