#!/usr/bin/env node
// 手順書の日本語版（正本）と英語版がそろっていることを確かめる（docs/decisions/14-release.md「手順書」）。
//
// - どの日本語のファイルにも英語版があり、その逆も成り立つこと
// - 見出しの段と並び、コードブロックの言語と行数、表の行数が同じこと
// - 英語版の先頭に書いた日本語版のハッシュが、今の日本語版と同じこと（日本語だけを直して、英語を直し忘れないように）
//
// 訳の正しさは確かめない。日本語版を直したら、英語版も直してから次を実行してハッシュを書き換える:
//   node scripts/check-manual-translation.mjs --update docs/manual/en/<ファイル>...
import { createHash } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join, normalize, relative } from "node:path";
import { markdownFiles, parseHeading, parseMarkdown } from "./lib/markdown.mjs";
import { MANUAL, MANUAL_EN, UNTRANSLATED, isEnglish, japaneseOf } from "./lib/manual-translation.mjs";

const HASH_LINE = /^<!-- source-sha256: ([0-9a-f]{64}) -->\n/;

const pairs = [
  { japanese: "README.md", english: "README.en.md" },
  ...markdownFiles(MANUAL)
    .filter((file) => !isEnglish(file) && !UNTRANSLATED.includes(relative(MANUAL, file)))
    .map((japanese) => ({ japanese, english: join(MANUAL_EN, relative(MANUAL, japanese)) })),
];

function sourceHash(file) {
  return createHash("sha256").update(readFileSync(file)).digest("hex");
}

// 続いた表の行を1つの表とみなし、始まりの行と行数を返す。
function tables(prose) {
  const found = [];
  let last = null;
  for (const { text, number } of prose) {
    if (!text.startsWith("|")) continue;
    if (last && last.number + last.rows === number) last.rows += 1;
    else found.push((last = { number, rows: 1 }));
  }
  return found;
}

// 比べる形: 種類ごとに、行番号と、同じであるべき内容。
function outline(file) {
  const { prose, codeBlocks } = parseMarkdown(readFileSync(file, "utf8"));
  const headings = prose.flatMap(({ text, number }) => {
    const heading = parseHeading(text);
    return heading ? [{ number, shape: `level ${heading.level}` }] : [];
  });
  return {
    heading: headings,
    "code block": codeBlocks.map(({ language, number, lines }) => ({ number, shape: `${language || "plain"}, ${lines} lines` })),
    table: tables(prose).map(({ number, rows }) => ({ number, shape: `${rows} rows` })),
  };
}

// 種類ごとに、最初の食い違いだけを返す（1つ抜けると、後ろがすべてずれるため）。
function structureProblems({ japanese, english }) {
  const source = outline(japanese);
  const translated = outline(english);
  return Object.keys(source).flatMap((kind) => {
    const a = source[kind];
    const b = translated[kind];
    const at = Array.from({ length: Math.max(a.length, b.length) }).findIndex((_, i) => a[i]?.shape !== b[i]?.shape);
    if (at === -1) return [];
    const show = (file, item) => (item ? `${file}:${item.number} (${item.shape})` : `${file} (none)`);
    return [`${kind} ${at + 1} differs: ${show(japanese, a[at])} and ${show(english, b[at])}`];
  });
}

function hashProblems({ japanese, english }) {
  const recorded = HASH_LINE.exec(readFileSync(english, "utf8"))?.[1];
  if (recorded === sourceHash(japanese)) return [];
  const reason = recorded ? `${japanese} has changed since it was translated` : "the first line has no source hash";
  return [`${english}: ${reason}. Update the translation, then run: node scripts/check-manual-translation.mjs --update ${english}`];
}

function update(files) {
  for (const file of files.map(normalize)) {
    const pair = pairs.find(({ english }) => english === file);
    if (!pair || !existsSync(file)) throw new Error(`not an English page of the manual: ${file}`);
    const body = readFileSync(file, "utf8").replace(HASH_LINE, "");
    writeFileSync(file, `<!-- source-sha256: ${sourceHash(pair.japanese)} -->\n${body}`);
    console.log(`updated ${file}`);
  }
}

function check() {
  const problems = pairs.flatMap((pair) =>
    existsSync(pair.english)
      ? [...structureProblems(pair), ...hashProblems(pair)]
      : [`${pair.japanese}: no English page at ${pair.english}`],
  );
  for (const english of markdownFiles(MANUAL_EN)) {
    if (!existsSync(japaneseOf(english))) problems.push(`${english}: no Japanese page at ${japaneseOf(english)}`);
  }
  for (const page of UNTRANSLATED) {
    if (!existsSync(join(MANUAL, page))) problems.push(`UNTRANSLATED lists a page that does not exist: ${page}`);
    if (existsSync(join(MANUAL_EN, page))) problems.push(`${page} is translated. Remove it from UNTRANSLATED`);
  }
  if (problems.length > 0) {
    for (const p of problems) console.error(p);
    process.exit(1);
  }
  console.log(`the English manual matches the Japanese one (${pairs.length} pages, ${UNTRANSLATED.length} not translated yet)`);
}

const [command, ...files] = process.argv.slice(2);
if (command === undefined) check();
else if (command === "--update" && files.length > 0) update(files);
else {
  console.error("usage: check-manual-translation.mjs [--update <English page>...]");
  process.exit(2);
}
