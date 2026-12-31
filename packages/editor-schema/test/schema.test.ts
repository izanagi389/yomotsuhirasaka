import { type JSONContent, getSchema } from "@tiptap/core";
import { describe, expect, it } from "vitest";

import { anchorFixes, bodyDefinition, customNodeExtensions, forManifest, sanitize, standardExtensions, unknownTypes } from "../src/index.ts";
import type { ManifestBody } from "../src/index.ts";

/** テストの blog テンプレートと同じ形のマニフェストの本文（標準の一部だけ）。 */
const blogBody: ManifestBody = {
  nodes: [
    { name: "doc", children: ["paragraph", "heading", "bulletList", "image", "embed"] },
    { name: "paragraph", children: ["text"], marks: true },
    { name: "heading", children: ["text"], attrs: ["level"], marks: true },
    { name: "bulletList", children: ["listItem"] },
    { name: "listItem", children: ["paragraph", "bulletList"] },
    { name: "text" },
    { name: "image", attrs: ["mediaId", "alt", "decorative"] },
    { name: "embed", attrs: ["src"] },
  ],
  marks: [{ name: "bold" }, { name: "link", attrs: ["href", "target", "rel"] }],
  embedProviders: ["www.youtube.com"],
};

describe("bodyDefinition", () => {
  const def = bodyDefinition(standardExtensions());
  const node = (name: string) => def.nodes.find((n) => n.name === name);

  it("標準のノードとマークを書き出す", () => {
    expect(def.nodes.map((n) => n.name).sort()).toEqual(
      ["blockquote", "bulletList", "codeBlock", "doc", "embed", "hardBreak", "heading", "horizontalRule", "image", "listItem", "orderedList", "paragraph", "text"].sort(),
    );
    expect(def.marks.map((m) => m.name).sort()).toEqual(["bold", "code", "italic", "link", "strike"]);
  });

  it("CMSが意味を知っているノードは、サーバーが要る属性を持つ", () => {
    expect(node("image")?.attrs).toEqual(["mediaId", "alt", "decorative"]);
    expect(node("embed")?.attrs).toEqual(["src"]);
    // アンカーIDはサーバーが扱うので、定義には書かない
    expect(node("heading")?.attrs).toEqual(["level"]);
  });

  it("content式を子の一覧に簡略化する（Q142）", () => {
    const blocks = ["paragraph", "blockquote", "bulletList", "codeBlock", "heading", "horizontalRule", "listItem", "orderedList", "image", "embed"];
    expect(new Set(node("doc")?.children)).toEqual(new Set(blocks.filter((b) => b !== "listItem")));
    expect(node("bulletList")?.children).toEqual(["listItem"]);
    expect(node("listItem")?.children).toContain("paragraph");
    expect(node("paragraph")?.children.sort()).toEqual(["hardBreak", "text"]);
    expect(node("image")?.children).toEqual([]);
  });

  it("マークを付けられるかを書き出す", () => {
    expect(node("paragraph")?.marks).toBe(true);
    expect(node("heading")?.marks).toBe(true);
    expect(node("codeBlock")?.marks).toBe(false);
    expect(node("doc")?.marks).toBe(false);
  });
});

describe("forManifest", () => {
  it("マニフェストにあるノードとマークだけに絞る", () => {
    const narrowed = forManifest(standardExtensions(), blogBody);
    expect(narrowed.editable).toBe(true);
    expect(narrowed.unsupported).toEqual([]);
    const def = bodyDefinition(narrowed.extensions);
    expect(def.nodes.map((n) => n.name).sort()).toEqual(["bulletList", "doc", "embed", "heading", "image", "listItem", "paragraph", "text"]);
    expect(def.marks.map((m) => m.name).sort()).toEqual(["bold", "link"]);
  });

  it("知らないノードを知らせ、必須のノードがなければ編集させない", () => {
    const narrowed = forManifest(standardExtensions(), {
      nodes: [{ name: "doc", children: ["callout"] }, { name: "callout" }, { name: "text" }],
      marks: [{ name: "highlight" }],
    });
    expect(narrowed.unsupported).toEqual(["callout", "highlight"]);
    expect(narrowed.editable).toBe(false);
  });
});

describe("unknownTypes", () => {
  it("拡張機能が知らないノードとマークを返す", () => {
    const { extensions } = forManifest(standardExtensions(), blogBody);
    const doc = {
      type: "doc",
      content: [
        { type: "paragraph", content: [{ type: "text", text: "x", marks: [{ type: "italic" }] }] },
        { type: "callout" },
      ],
    };
    expect(unknownTypes(doc, extensions).sort()).toEqual(["callout", "italic"]);
  });
});

describe("アンカーIDと保存するJSON", () => {
  const schema = getSchema(forManifest(standardExtensions(), blogBody).extensions);
  // エディタと同じく、スキーマを通して既定の属性を補った文書にする
  const parse = (json: JSONContent) => schema.nodeFromJSON(json);

  it("IDのない見出しと、重複した2つ目以降の見出しを振り直す", () => {
    const doc = parse({
      type: "doc",
      content: [
        { type: "heading", attrs: { level: 2, id: "keep" }, content: [{ type: "text", text: "A" }] },
        { type: "heading", attrs: { level: 2, id: "keep" }, content: [{ type: "text", text: "B" }] },
        { type: "heading", attrs: { level: 3 }, content: [{ type: "text", text: "C" }] },
        { type: "heading", attrs: { level: 3, id: "bad id!" }, content: [{ type: "text", text: "D" }] },
        { type: "paragraph", content: [{ type: "text", text: "p" }] },
      ],
    });
    const fixes = anchorFixes(doc);
    expect(fixes.map((f) => f.pos)).toEqual([3, 6, 9]);
    const ids = new Set(["keep", ...fixes.map((f) => f.id)]);
    expect(ids.size).toBe(4);
    for (const f of fixes) expect(f.id).toMatch(/^h-[0-9a-z]{10}$/);
    expect(anchorFixes(parse({ type: "doc", content: [{ type: "heading", attrs: { level: 2, id: "x" } }] }))).toEqual([]);
  });

  it("サイト側の仕組みが使う名前のIDを振り直す", () => {
    const heading = (id: string) => ({ type: "heading", attrs: { level: 2, id } });
    const fixes = anchorFixes(parse({ type: "doc", content: [heading("__NUXT_DATA__"), heading("teleports"), heading("old_blog-1")] }));
    expect(fixes.map((f) => f.pos)).toEqual([0, 2]);
  });

  it("マニフェストにない属性を取り除く", () => {
    const json = parse({
      type: "doc",
      content: [
        { type: "heading", attrs: { level: 2, id: "h-1" }, content: [{ type: "text", text: "A" }] },
        { type: "paragraph", content: [{ type: "text", text: "link", marks: [{ type: "link", attrs: { href: "https://example.com" } }] }] },
        { type: "image", attrs: { mediaId: "0e2f0f7e-8f1b-4c3a-9f0e-111111111111" } },
      ],
    }).toJSON() as JSONContent;
    // スキーマを通すと、Tiptap のリンクは class・title も持つ
    expect(Object.keys(json.content?.[1]?.content?.[0]?.marks?.[0]?.attrs ?? {}).sort()).toEqual(["class", "href", "rel", "target", "title"]);
    const clean = sanitize(json, blogBody);
    expect(clean.content?.[0]?.attrs).toEqual({ level: 2, id: "h-1" });
    // target・rel は既定で null（開き方はサイトが決める）
    expect(clean.content?.[1]?.content?.[0]?.marks).toEqual([{ type: "link", attrs: { href: "https://example.com", target: null, rel: null } }]);
    expect(clean.content?.[2]?.attrs).toEqual({ mediaId: "0e2f0f7e-8f1b-4c3a-9f0e-111111111111", alt: null, decorative: false });
    expect(clean.content?.[1]).not.toHaveProperty("attrs");
  });
});

describe("カスタムノード", () => {
  const decls = [
    { name: "callout", attrs: [{ name: "label", type: "string" as const }, { name: "level", type: "number" as const }] },
    { name: "box", children: ["paragraph"] },
    { name: "badge", inline: true, attrs: [{ name: "on", type: "boolean" as const }] },
  ];
  const extensions = [...standardExtensions(), ...customNodeExtensions(decls)];

  it("宣言から拡張機能を作り、ブロックはブロックを置ける所に、インラインは段落などに置ける", () => {
    const def = bodyDefinition(extensions, { customNodes: decls.map((d) => d.name) });
    const node = (name: string) => def.nodes.find((n) => n.name === name);
    // カスタムノードは nodes に書かない
    expect(def.nodes.some((n) => ["callout", "box", "badge"].includes(n.name))).toBe(false);
    for (const parent of ["doc", "blockquote", "listItem"]) {
      expect(node(parent)?.children, parent).toEqual(expect.arrayContaining(["callout", "box"]));
    }
    expect(node("paragraph")?.children).toContain("badge");
    expect(node("doc")?.children).not.toContain("badge");
    const schema = getSchema(extensions);
    expect(schema.nodes["callout"]?.spec.atom).toBe(true);
    expect(schema.nodes["box"]?.spec.atom).toBe(false);
    expect(schema.nodes["badge"]?.isInline).toBe(true);
  });

  it("forManifest と sanitize は、宣言にあるカスタムノードと属性を残す", () => {
    const body: ManifestBody = { ...blogBody, customNodes: decls };
    const narrowed = forManifest(extensions, body);
    expect(narrowed.unsupported).toEqual([]);
    const doc: JSONContent = { type: "doc", content: [{ type: "callout", attrs: { label: "x", level: 1, extra: "y" } }] };
    expect(sanitize(doc, body).content?.[0]?.attrs).toEqual({ label: "x", level: 1 });
    expect(unknownTypes(doc, narrowed.extensions)).toEqual([]);
  });
});
