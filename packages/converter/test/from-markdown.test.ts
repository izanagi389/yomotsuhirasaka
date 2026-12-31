// MCP の Markdown から本文を作る処理のテスト（07-ai-delivery.md「MCP」、INV-MCP-08）。
// 取り込みと共通の変換の細かい規則は、cli/src/import/convert.test.ts が確かめる。
import { describe, expect, test } from "vitest";

import { type Output, bodyFromMarkdown } from "../src/body-from-markdown.ts";
import { type Node, convert } from "../src/index.ts";

const NODES = ["doc", "paragraph", "text", "heading", "bulletList", "orderedList", "listItem", "blockquote", "codeBlock", "horizontalRule", "hardBreak", "image", "embed", "callout"];
const MARKS = ["bold", "italic", "strike", "code", "link"];
const MEDIA = "0b4f6a52-6f5c-4d3e-9a51-0d7f1f3a9c11";

const from = (markdown: string, current: Node | null = null): Output => bodyFromMarkdown({ markdown, nodes: NODES, marks: MARKS, current });
const t = (text: string, ...marks: string[]): Node => ({ type: "text", text, ...(marks.length > 0 ? { marks: marks.map((type) => ({ type })) } : {}) });
const p = (...content: Node[]): Node => ({ type: "paragraph", content });
const doc = (...content: Node[]): Node => ({ type: "doc", content });
const h = (text: string, id?: string, level = 2): Node => ({ type: "heading", attrs: { level, ...(id ? { id } : {}) }, content: [t(text)] });

/** Markdown で表せる、いろいろな内容の本文。 */
const rich = doc(
  h("最初の見出し", "h-first"),
  p(t("普通の文と "), t("太字", "bold"), t(" と "), { type: "text", text: "リンク", marks: [{ type: "link", attrs: { href: "https://example.com/日本語?a=1&b=2" } }] }),
  p(t("記号 *_[]{}#`<> と "), t("a `b` c", "code"), { type: "hardBreak" }, t("次の行")),
  { type: "bulletList", content: [{ type: "listItem", content: [p(t("一")), { type: "bulletList", content: [{ type: "listItem", content: [p(t("子"))] }] }] }] },
  { type: "orderedList", attrs: { start: 3 }, content: [{ type: "listItem", content: [p(t("三"))] }] },
  { type: "blockquote", content: [p(t("引用"))] },
  { type: "codeBlock", attrs: { language: "ts" }, content: [t("const a = `x`;\n\n# b")] },
  { type: "horizontalRule" },
  { type: "image", attrs: { mediaId: MEDIA, alt: "猫" } },
  { type: "image", attrs: { mediaId: MEDIA, decorative: true } },
);

describe("content that Markdown can express", () => {
  test("is read back as it was", () => {
    expect(from(convert(rich, "markdown"), rich)).toEqual({ doc: rich });
  });

  test("keeps the rest of the body when text is added", () => {
    const out = from(`${convert(rich, "markdown")}\n\n書き足し\n`, rich);
    expect(out).toEqual({ doc: doc(...rich.content!, p(t("書き足し"))) });
  });

  test("does not depend on default attributes, mark order, split text or empty paragraphs", () => {
    const stored = doc(
      { type: "orderedList", attrs: { start: 1, type: null }, content: [{ type: "listItem", content: [p(t("一"))] }] },
      p(t("あ"), t("い"), t("う", "italic", "bold")),
      { type: "image", attrs: { mediaId: MEDIA, alt: "猫", decorative: false, title: null } },
      { type: "paragraph" },
    );
    expect(from("新しい本文", stored)).toEqual({ doc: doc(p(t("新しい本文"))) });
  });
});

describe("Japanese text", () => {
  const bold: [string, Node[]][] = [
    ["**重要。**次の文", [t("重要。", "bold"), t("次の文")]],
    ["前**「太字」**と**「二つ目」**後", [t("前"), t("「太字」", "bold"), t("と"), t("「二つ目」", "bold"), t("後")]],
    ["注（**重要**）です", [t("注（"), t("重要", "bold"), t("）です")]],
    ["価格は100円（*1）、送料は別（*2）です。*3 と *4", [t("価格は100円（*1）、送料は別（*2）です。*3 と *4")]],
    ["（**2 の倍数）と（**3 の倍数）", [t("（**2 の倍数）と（**3 の倍数）")]],
    ["掛け算は 3 ** 4 と書く", [t("掛け算は 3 ** 4 と書く")]],
  ];
  test.each(bold)("emphasis next to punctuation: %s", (markdown, content) => {
    expect(from(markdown)).toEqual({ doc: doc(p(...content)) });
  });

  test("drafts with such emphasis, or with spaces around a paragraph, can be rewritten", () => {
    for (const [, content] of bold) expect(from("新しい本文", doc(p(...content)))).toHaveProperty("doc");
    expect(from("新しい本文", doc(p(t(" 字下げ ")), p(t("　全角の字下げ")), p(t("　"))))).toHaveProperty("doc");
  });
});

describe("content that Markdown cannot express stops the save", () => {
  const cases: [string, Node][] = [
    ["embed", { type: "embed", attrs: { src: "https://www.youtube.com/embed/x" } }],
    ["custom node", { type: "callout", attrs: { label: "注意" }, content: [p(t("本文"))] }],
    ["custom node without content", { type: "callout", attrs: { label: "注意" } }],
    ["image attribute", { type: "image", attrs: { mediaId: MEDIA, alt: "猫", caption: "説明" } }],
    ["image without alternative text", { type: "image", attrs: { mediaId: MEDIA } }],
    ["link attribute", p({ type: "text", text: "a", marks: [{ type: "link", attrs: { href: "https://example.com/", title: "題" } }] })],
    ["code block language", { type: "codeBlock", attrs: { language: "c#" }, content: [t("x")] }],
    ["nested in a list", { type: "bulletList", content: [{ type: "listItem", content: [p(t("a")), { type: "embed", attrs: { src: "https://www.youtube.com/embed/x" } }] }] }],
  ];
  test.each(cases)("%s", (_, node) => {
    const current = doc(p(t("前")), node, p(t("後")));
    for (const markdown of [convert(current, "markdown"), "全体を置き換える"]) expect(from(markdown, current)).toEqual({ lossy: true });
  });
});

describe("delivered Markdown is read back as it was", () => {
  const link = { type: "link", attrs: { href: "https://example.com/?a=1&amp;b=\\*" } };
  const cases: [string, Node][] = [
    ["blockquote with several blocks", { type: "blockquote", content: [p(t("一")), p(t("二")), { type: "codeBlock", attrs: { language: "ts" }, content: [t("a\n\nb")] }] }],
    ["blockquote in a list", { type: "bulletList", content: [{ type: "listItem", content: [{ type: "blockquote", content: [p(t("一")), p(t("二"))] }] }] }],
    ["code with a link", p(t("前"), { type: "text", text: "x()", marks: [{ type: "code" }, link] }, t("後"))],
    ["spaces at the edges of bold", p(t("a"), t(" b ", "bold"), t("c"))],
    ["code with spaces at its edges", p(t("前"), t(" x ", "code"), t("後"))],
    ["full-width space before bold at the start", p(t("\u3000強調", "bold"), t("です"))],
    ["code of a space at the start", p(t(" ", "code"), t("a"))],
    ["line break inside a paragraph", p(t("一"), { type: "hardBreak" }, t("二"))],
    ["character references", p({ type: "text", text: "&amp; &#1; &lt;", marks: [link] })],
  ];
  test.each(cases)("%s", (_, node) => {
    const current = doc(node);
    const out = from(convert(current, "markdown"), current);
    expect(out).toHaveProperty("doc");
    expect(convert((out as { doc: Node }).doc, "markdown")).toBe(convert(current, "markdown"));
  });
});

describe("spaces and line breaks at the ends of a paragraph are not a loss", () => {
  // 段落と見出しの両端の空白は Markdown に残らないが、内容ではないので、保存を断らない
  const link = { type: "link", attrs: { href: "https://example.com/" } };
  const cases: [string, Node][] = [
    ["paragraph", p(t(" a", "bold"), t("b"), t("c ", "italic"))],
    ["heading", { type: "heading", attrs: { level: 2 }, content: [t(" 見出し ", "bold")] }],
    ["link", p({ type: "text", text: " b ", marks: [{ type: "bold" }, link] })],
    ["indented paragraph", p(t("    字下げ"))],
    ["paragraph with only a line break", p({ type: "hardBreak" })],
    ["spaces after a line break", p(t("一"), { type: "hardBreak" }, t("  二"))],
    ["line breaks at the end", p(t("a "), { type: "hardBreak" }, t(" "), { type: "hardBreak" })],
  ];
  test.each(cases)("%s", (_, node) => {
    const current = doc(node);
    expect(from(convert(current, "markdown"), current)).toHaveProperty("doc");
  });
});

describe("emphasis next to punctuation", () => {
  test("moving the markers inside punctuation is not a loss", () => {
    const current = doc(p(t("前"), t("「太字」", "bold"), t("と")), p(t("a"), t("(b)", "italic"), t("c")));
    expect(convert(current, "markdown")).toBe("前「**太字**」と\n\na\\(*b*\\)c");
    expect(from(convert(current, "markdown"), current)).toHaveProperty("doc");
  });

  test("emphasis that cannot be written stops the save", () => {
    const current = doc(p(t("前"), t("強調", "bold", "strike"), t("後")));
    for (const markdown of [convert(current, "markdown"), "全体を置き換える"]) expect(from(markdown, current)).toEqual({ lossy: true });
  });
});

test("alternative text with symbols is read back as it was", () => {
  const image: Node = { type: "image", attrs: { mediaId: MEDIA, alt: "猫(黒) screen_1 [x]" } };
  expect(from(convert(doc(image), "markdown"), doc(image))).toEqual({ doc: doc(image) });
});

describe("heading anchors", () => {
  const ids = (out: Output) => ("doc" in out ? (out.doc.content ?? []).filter((n) => n.type === "heading").map((n) => n.attrs?.["id"]) : out);

  test("are read from `{#id}` and kept for headings with the same text", () => {
    const current = doc(h("同じ", "h-1"), h("同じ", "h-2"), h("消える", "h-3"));
    expect(ids(from("## 同じ\n\n## 新しい\n\n## 同じ", current))).toEqual(["h-1", undefined, "h-2"]);
    expect(ids(from("## 同じ {#h-2}\n\n## 同じ", current))).toEqual(["h-2", "h-1"]);
    expect(ids(from("## 変えた見出し {#h-3}", current))).toEqual(["h-3"]);
    expect(ids(from("## 同じ {#h-1}\n\n## 同じ {#h-1}", current))).toEqual(["h-1", "h-2"]);
    expect(ids(from("## 見出し", doc(h("見出し ", "h-1"))))).toEqual(["h-1"]);
  });

  test("names used by site frameworks count as not written", () => {
    expect(ids(from("## 見出し {#_intro}\n\n## 別 {#teleports}", doc(h("見出し", "h-1"))))).toEqual(["h-1", undefined]);
    // 前の版で保存した名前は引き継がない（サーバーが新しいIDを付ける）
    expect(ids(from("## 見出し", doc(h("見出し", "_intro"))))).toEqual([undefined]);
  });

  test("escaped braces and invalid IDs stay as text", () => {
    expect(from("## 見出し \\{#x\\}")).toEqual({ doc: doc(h("見出し {#x}")) });
    expect(from("## 見出し {#日本語}")).toEqual({ doc: doc(h("見出し {#日本語}")) });
  });
});

test("markup that the body cannot hold is refused with its line", () => {
  const problems = (markdown: string, marks = MARKS) => {
    const out = bodyFromMarkdown({ markdown, nodes: NODES, marks, current: null });
    return "problems" in out ? out.problems : out;
  };
  expect(problems("ok\n\n| a |\n|---|\n| 1 |")).toEqual(["line 3: tables are not supported"]);
  expect(problems("<iframe src=x></iframe>\n\na <b>b</b>")).toHaveLength(3);
  expect(problems("*a*", ["bold"])).toEqual(['line 1: the template\'s body does not allow the "italic" mark']);
  expect(problems("![猫](https://example.com/cat.png)")).toEqual(["line 1: images must refer to media of this workspace (yomi-media:<media ID>)"]);
  expect(problems("<a>\n\n".repeat(100))).toHaveLength(20);
  expect(problems('[a](https://example.com/ "題")')).toEqual(["line 1: titles of links are not supported"]);
  expect(problems(`[![猫](yomi-media:${MEDIA} "題")](https://example.com/)`)).toHaveLength(2);
  expect(problems(`${"> ".repeat(70)}a`)).toEqual(["the body is nested too deeply"]);
  expect(problems(`<div>${"😀".repeat(300)}`)).toEqual([expect.stringMatching(/😀…$/u)]);
});

test("links that could run scripts are not made", () => {
  expect(from("[a](javascript:alert(1))")).toEqual({ doc: doc(p(t("[a](javascript:alert(1))"))) });
  for (const url of ["java&Tab;script:alert(1)", "java&NewLine;script:alert(1)", "<java\tscript:alert(1)>"]) {
    expect(from(`[a](${url})`)).toEqual({ problems: ["line 1: link targets cannot contain spaces or control characters"] });
  }
});

test("an empty list item has a paragraph", () => {
  expect(from("- ")).toEqual({ doc: doc({ type: "bulletList", content: [{ type: "listItem", content: [{ type: "paragraph" }] }] }) });
});

test("an empty text gives an empty body", () => {
  expect(from("")).toEqual({ doc: doc() });
});
