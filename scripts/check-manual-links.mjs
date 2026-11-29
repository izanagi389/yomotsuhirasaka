#!/usr/bin/env node
// マニュアル（docs/manual）の中のリンクが切れていないことを確かめる。
// 確かめるのは、リポジトリの中へのリンク（ファイルがあるか）と、`#見出し`（リンク先にその見出しがあるか）だけ。
// 外部のサイト（https: など）は確かめない（CI がネットワークや外部のサイトの都合で止まらないように）。
// 見出しの名前は GitHub と同じ規則で作る（小文字にし、記号を消し、空白をハイフンにし、同じ見出しの2つ目からは -1 などを付ける）。
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";

const ROOT = "docs/manual";

function markdownFiles(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return markdownFiles(path);
    return path.endsWith(".md") ? [path] : [];
  });
}

// コードブロックの外の行を、行番号つきで返す。
function proseLines(file) {
  let inFence = false;
  return readFileSync(file, "utf8")
    .split("\n")
    .map((text, index) => ({ text, number: index + 1 }))
    .filter(({ text }) => {
      if (/^\s*```/.test(text)) {
        inFence = !inFence;
        return false;
      }
      return !inFence;
    });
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
      const heading = /^#{1,6}\s+(.*)$/.exec(text);
      if (!heading) continue;
      const base = headingSlug(heading[1]);
      const n = counts.get(base) ?? 0;
      counts.set(base, n + 1);
      anchors.add(n === 0 ? base : `${base}-${n}`);
    }
    anchorCache.set(file, anchors);
  }
  return anchorCache.get(file);
}

const problems = [];
for (const file of markdownFiles(ROOT)) {
  for (const { text, number } of proseLines(file)) {
    // `…` の中はリンクではない
    for (const [, target] of text.replace(/`[^`]*`/g, "").matchAll(/\]\(([^)\s]+)\)/g)) {
      if (/^[a-z][a-z0-9+.-]*:/i.test(target)) continue;
      const [path, hash] = target.split("#");
      const dest = path ? resolve(dirname(file), decodeURIComponent(path)) : resolve(file);
      const where = `${relative(".", file)}:${number}`;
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
