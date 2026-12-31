// サーバーの組み込みJSの入口: MCP で送られた Markdown から、本文（Tiptap の JSON）を作る
// （07-ai-delivery.md「MCP」、INV-MCP-08）。
//
// - いまの本文に Markdown で表せない内容（埋め込み、カスタムノード、画像の飾り以外の属性など）があれば、作らずに `lossy` を返す。
//   判定は、いまの本文を Markdown にして読み直し、元と同じになるかで行う。表せるものの一覧を別に持たない（原則2）。
// - 見出しのアンカーIDは、変換器が書いた `{#id}` から読む。書かれていなければ、同じ文の見出しからIDを引き継ぐ。
// - ここでの検査は、直し方を伝えるためのもの。保存してよいかは、サーバーが管理画面からの保存と同じ検証で決める。

import { parseMarkdown } from "./from-markdown.ts";
import { MEDIA_SCHEME, type Node, convert, plainText, settleInline } from "./index.ts";

export interface Input {
  markdown: string;
  /** テンプレートの本文で使えるノードとマークの名前。 */
  nodes: string[];
  marks: string[];
  /** いまの本文（なければ null）。 */
  current: Node | null;
}

export type Output = { doc: Node } | { problems: string[] } | { lossy: true };

/** 一度に知らせる問題の数と、1つの長さの上限。 */
const MAX_PROBLEMS = 20;
const MAX_PROBLEM_CHARS = 200;
/** 入れ子の深さの上限（server/src/content/body.rs の MAX_DEPTH と同じ）。深すぎる結果は、サーバーが JSON として読めない。 */
const MAX_DEPTH = 50;

/** `yomi-media:<ID>` の参照先を mediaId に入れる。ほかの参照先（外部のURLなど）は問題にする。 */
function read(markdown: string, nodes: string[], marks: string[]): { doc: Node; problems: string[] } {
  const parsed = parseMarkdown(markdown, { rules: { nodes: new Set(nodes), marks: new Set(marks) }, ownFormat: true });
  const problems = parsed.problems;
  if (depth(parsed.doc) > MAX_DEPTH) return { doc: { type: "doc" }, problems: ["the body is nested too deeply"] };
  for (const { src, line, node } of parsed.images) {
    if (src.startsWith(MEDIA_SCHEME)) node.attrs = { ...node.attrs, mediaId: src.slice(MEDIA_SCHEME.length) };
    else problems.push({ line, message: `images must refer to media of this workspace (${MEDIA_SCHEME}<media ID>)` });
  }
  return {
    doc: parsed.doc,
    problems: problems.slice(0, MAX_PROBLEMS).map((p) => {
      // 文字の途中（サロゲートペア）で切らない
      const chars = Array.from(p.line === null ? p.message : `line ${p.line}: ${p.message}`);
      return chars.length > MAX_PROBLEM_CHARS ? `${chars.slice(0, MAX_PROBLEM_CHARS).join("")}…` : chars.join("");
    }),
  };
}

const depth = (n: Node): number => 1 + Math.max(0, ...(n.content ?? []).map(depth));

/** 意味の変わらない書き方の違いをなくした属性。 */
function canonicalAttrs(n: { type: string; attrs?: Record<string, unknown> }): [string, unknown][] {
  const attrs = n.attrs ?? {};
  return Object.entries(attrs)
    .filter(([name, value]) => {
      if (value === null || value === undefined) return false;
      if (n.type === "orderedList" && name === "start") return value !== 1;
      if (n.type === "image" && name === "decorative") return value !== false;
      if (n.type === "image" && name === "alt") return !(value === "" && attrs["decorative"] === true);
      return true;
    })
    .sort(([a], [b]) => (a < b ? -1 : 1));
}

/** Markdown に書くと何も残らない段落（空、空白だけ、改行だけなど）。 */
const isBlank = (paragraph: Node) => settleInline(paragraph.content ?? [], "paragraph").content.length === 0;

/**
 * 比べるための形。既定の値の属性、マークの並び順、テキストの分かれ方、空の段落の違いをなくす。
 * 段落と見出しの中身は、変換器が Markdown に書くとおりの形にしてから比べる（settleInline）。両端の空白や、
 * 句読点の外に出した強調は、Markdown に残らないか形が変わるだけなので、失われたとは見なさない。
 * 強調を落とした所があれば、印を付けて、読み直したものと一致しないようにする。
 */
function canonical(n: Node): unknown {
  let children = n.content ?? [];
  let dropped = false;
  if (n.type === "paragraph" || n.type === "heading") ({ content: children, dropped } = settleInline(children, n.type));
  const content: unknown[] = [];
  let run: Run | undefined;
  for (const child of children) {
    if (child.type === "text") {
      const marks = JSON.stringify((child.marks ?? []).map((m) => [m.type, canonicalAttrs(m)]).sort((a, b) => (String(a[0]) < String(b[0]) ? -1 : 1)));
      if (run?.marks === marks) run.text += child.text ?? "";
      else content.push((run = { marks, text: child.text ?? "" }));
      continue;
    }
    run = undefined;
    if (child.type === "paragraph" && isBlank(child)) continue;
    content.push(canonical(child));
  }
  return [n.type, canonicalAttrs(n), content, ...(dropped ? ["dropped emphasis"] : [])];
}

/** 同じマークが続くテキスト。 */
interface Run {
  marks: string;
  text: string;
}

const same = (a: Node, b: Node) => JSON.stringify(canonical(a)) === JSON.stringify(canonical(b));

function headings(n: Node): Node[] {
  return n.type === "heading" ? [n] : (n.content ?? []).flatMap(headings);
}

/** サイト側の仕組みが使う名前か（server/src/content/body.rs の reserved_id と同じ規則）。サーバーは保存のときに新しいIDに替える。 */
const isReservedId = (id: unknown) => typeof id === "string" && (id.startsWith("_") || id === "teleports");

/** IDの書かれていない見出しに、いまの本文の同じ文の見出しのIDを付ける（まだ使われていないものを、出てきた順に）。 */
function keepAnchors(doc: Node, current: Node): void {
  const next = headings(doc);
  const used = new Set<unknown>();
  for (const h of next) {
    const id = h.attrs?.["id"];
    // 同じIDを2つの見出しに書いたら、2つ目からは書かれていないものとして扱う。使えない名前も同じ（保存のたびに新しい
    // IDに替わらないよう、前に付いたIDを引き継ぐ）
    if (id && (used.has(id) || isReservedId(id))) delete h.attrs!["id"];
    used.add(id);
  }
  const rest = headings(current).filter((h) => h.attrs?.["id"] && !used.has(h.attrs["id"]) && !isReservedId(h.attrs["id"]));
  const text = (h: Node) => plainText(h).trim();
  for (const h of next) {
    if (h.attrs?.["id"]) continue;
    const i = rest.findIndex((old) => text(old) === text(h));
    if (i >= 0) h.attrs = { ...h.attrs, id: rest.splice(i, 1)[0]!.attrs!["id"] };
  }
}

export function bodyFromMarkdown({ markdown, nodes, marks, current }: Input): Output {
  if (current) {
    const reread = read(convert(current, "markdown"), nodes, marks);
    if (reread.problems.length > 0 || !same(reread.doc, current)) return { lossy: true };
  }
  const { doc, problems } = read(markdown, nodes, marks);
  if (problems.length > 0) return { problems };
  if (current) keepAnchors(doc, current);
  return { doc };
}
