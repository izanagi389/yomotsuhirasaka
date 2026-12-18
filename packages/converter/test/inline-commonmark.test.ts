// 配信用の Markdown の行の中（強調・リンク・コード）が、ふつうの CommonMark の読み手（markdown-it）でも、
// 変換器が意図したとおりに読まれることを、乱数で作った段落で確かめる。
import MarkdownIt from "markdown-it";
import { describe, expect, test } from "vitest";

import { type Node, convert, escapeMarkdown, settleInline } from "../src/index.ts";

const md = new MarkdownIt({ html: false, linkify: false, typographer: false });

/** 1文字ごとの、テキストと書式。コードは中身全体で1つ。 */
interface Unit {
  text: string;
  marks: string;
}

const key = (marks: Iterable<string>) => [...marks].sort().join(",");

/** 変換器が意図した形（settleInline の結果）。同じ書式で隣り合うコードは、変換器が1つにまとめて書く。 */
function intended(content: Node[]): Unit[] {
  const units: (Unit & { code?: boolean })[] = [];
  for (const unit of settled(content)) {
    const prev = units.at(-1);
    if (unit.code && prev?.code && prev.marks === unit.marks) prev.text += unit.text;
    else units.push(unit);
  }
  return units.map(({ text, marks }) => ({ text, marks }));
}

function settled(content: Node[]): (Unit & { code?: boolean })[] {
  return settleInline(content, "paragraph").content.flatMap((n): (Unit & { code?: boolean })[] => {
    if (n.type === "hardBreak") return [{ text: "\n", marks: "" }];
    const marks = (n.marks ?? []).map((m) => (m.type === "link" ? `link:${String(m.attrs?.["href"])}` : m.type));
    const code = marks.includes("code");
    return code ? [{ text: n.text ?? "", marks: key(marks), code }] : Array.from(n.text ?? "", (text) => ({ text, marks: key(marks) }));
  });
}

/** markdown-it が読んだ形。 */
function parsed(markdown: string): Unit[] {
  const tokens = md.parse(markdown, {});
  if (tokens.length === 0) return [];
  expect(tokens.map((t) => t.type)).toEqual(["paragraph_open", "inline", "paragraph_close"]);
  const open = new Set<string>();
  const units: Unit[] = [];
  const NAMES: Record<string, string> = { strong: "bold", em: "italic", s: "strike" };
  for (const t of tokens[1]!.children ?? []) {
    const [, name, side] = /^(strong|em|s|link)_(open|close)$/.exec(t.type) ?? [];
    if (name) {
      if (name === "link") {
        // 閉じる印にはリンク先が付かないので、開いているリンクを消す
        if (side === "open") open.add(`link:${t.attrGet("href")}`);
        else for (const m of open) if (m.startsWith("link:")) open.delete(m);
      } else if (side === "open") open.add(NAMES[name]!);
      else open.delete(NAMES[name]!);
    } else if (t.type === "text") units.push(...Array.from(t.content, (text) => ({ text, marks: key(open) })));
    else if (t.type === "code_inline") units.push({ text: t.content, marks: key([...open, "code"]) });
    else if (t.type === "hardbreak") units.push({ text: "\n", marks: "" });
    else throw new Error(`unexpected token ${t.type} in ${JSON.stringify(markdown)}`);
  }
  return units;
}

/** 決まった種から作る乱数（テストを毎回同じにする）。 */
function random(seed: number): () => number {
  let s = seed;
  return () => {
    s = (s * 1103515245 + 12345) & 0x7fffffff;
    return s / 0x80000000;
  };
}

const CHARS = ["a", "1", " ", "前", "字", "。", "「", "」", "(", ")", "*", "_", "~", "-", "&", "\u3000", "!", "'", "#", "\\", "`", "[", "]", "<", "\u00a0", "😀", "\n", "\r"];
const MARKS = ["bold", "italic", "strike"];

function paragraph(next: () => number): Node[] {
  const pick = <T>(xs: T[]): T => xs[Math.floor(next() * xs.length)]!;
  const nodes: Node[] = [];
  const count = 1 + Math.floor(next() * 6);
  for (let i = 0; i < count; i++) {
    if (next() < 0.05) {
      nodes.push({ type: "hardBreak" });
      continue;
    }
    const text = Array.from({ length: 1 + Math.floor(next() * 4) }, () => pick(CHARS)).join("");
    const marks = MARKS.filter(() => next() < 0.4).map((type) => ({ type }));
    if (next() < 0.1) marks.splice(Math.floor(next() * (marks.length + 1)), 0, { type: "code" });
    if (next() < 0.25) marks.push({ type: "link", attrs: { href: pick(["https://e.test/a", "https://e.test/b"]) } } as never);
    nodes.push({ type: "text", text, ...(marks.length > 0 ? { marks } : {}) });
  }
  return nodes;
}

describe("delivered Markdown is read by CommonMark as intended", () => {
  test("random paragraphs", { timeout: 60_000 }, () => {
    const next = random(20261218);
    for (let i = 0; i < 20000; i++) {
      const content = paragraph(next);
      const markdown = convert({ type: "doc", content: [{ type: "paragraph", content }] }, "markdown");
      expect(parsed(markdown), JSON.stringify({ markdown, content })).toEqual(intended(content));
    }
  });
});

describe("line endings never change the block structure", () => {
  const types = (markdown: string) => md.parse(markdown, {}).map((t) => t.type);
  const code = [{ type: "code" }];

  test("in text and code", () => {
    for (const text of ["x\n# y\n<script>alert(1)</script>", "\n<div onmouseover=x>", "a\n\n    code", "a\r===", "a\r\n- b", "a\r1. b"]) {
      for (const marks of [undefined, code]) {
        const markdown = convert({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text, ...(marks ? { marks } : {}) }] }] }, "markdown");
        expect(types(markdown), markdown).toEqual(["paragraph_open", "inline", "paragraph_close"]);
        expect(md.parse(markdown, {})[1]!.children!.map((t) => t.type), markdown).not.toContain("html_inline");
      }
    }
  });

  test("in headings", () => {
    const markdown = convert({ type: "doc", content: [{ type: "heading", attrs: { level: 2 }, content: [{ type: "text", text: "a" }, { type: "hardBreak" }, { type: "text", text: "- b" }] }] }, "markdown");
    expect(types(markdown)).toEqual(["heading_open", "inline", "heading_close"]);
  });
});

test("escapeMarkdown skips only strings that need no escape", () => {
  // 省かない場合（置き換えをすべて行う）と同じ結果になること
  const full = (s: string) =>
    s
      .replace(/[\\`*_{}[\]()<>#+!|~]/g, "\\$&")
      .replace(/&(?=[A-Za-z0-9]+;)/g, "\\&")
      .replace(/^(\s*)([-=])/gm, "$1\\$2")
      .replace(/^(\s*)(\d+)\./gm, "$1$2\\.");
  const chars = ["a", "-", "=", "1", ".", " ", "\t", "\n", "\r", "\u2028", "\u2029", "&", ";", "*", "\u3000"];
  const strings = [""];
  for (let length = 0; length < 4; length++) for (const s of strings.filter((x) => x.length === length)) strings.push(...chars.map((c) => s + c));
  for (const s of strings) expect(escapeMarkdown(s), JSON.stringify(s)).toBe(full(s));
});
