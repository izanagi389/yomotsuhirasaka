// Markdown を、本文（Tiptap の構造化JSON）に変換する（markdown-it で解析する）。
//
// - CLI の取り込み（`cli/src/import/markdown.ts`）と、サーバーの MCP の下書き（`body-from-markdown.ts`）が同じものを使う
//   （07-ai-delivery.md「MCP」、原則2）。
// - ノードとマークの名前は Tiptap の標準（StarterKit と Link）と、CMSの画像（image）。
// - テンプレートの本文で使えないノードやマーク、表や生のHTMLがあれば、問題として返す（呼び出し側が、保存の前に止める）。
// - 画像は段落の外に出し、ブロックの画像にする。代替テキストのない画像は「飾り」として扱い、警告を出す。
// - 画像の mediaId は空で返す。呼び出し側が、書いてあった参照先（`images`）から決める。

import MarkdownIt from "markdown-it";
import type { Token } from "markdown-it";

import type { Node as BodyNode } from "./index.ts";

/** 見出しのアンカーIDの属性。 */
const ANCHOR_ATTR = "id";

export interface ImageRef {
  /** 書いてあったとおりの参照先。 */
  src: string;
  line: number;
  node: BodyNode;
}

/** 本文で使えるノードとマークの名前。 */
export interface BodyRules {
  nodes: ReadonlySet<string>;
  marks: ReadonlySet<string>;
}

/** 利用者に知らせること（行は1から。行を決められないときは null）。 */
export interface Note {
  line: number | null;
  message: string;
}

export interface Parsed {
  doc: BodyNode;
  images: ImageRef[];
  problems: Note[];
  warnings: Note[];
}

/** 取り込みの独自部品の始まりと終わりの印（HTMLのコメント。`cli/src/import/components.ts`）。 */
export type Marker =
  | { kind: "open"; index: number; line: number; type: string | undefined; attrs: Record<string, unknown> }
  | { kind: "close"; index: number };

export interface ParseOptions {
  rules: BodyRules;
  /** 各行（0から）が、元のファイルの何行目か。省略すると、渡した Markdown の行番号をそのまま使う。 */
  lineOf?: readonly number[];
  /** HTMLのブロックが独自部品の印なら、その意味を返す。 */
  marker?: (html: string) => Marker | undefined;
  /**
   * 変換器（`index.ts`）が書いた Markdown の書き方を、元の値のまま読む。
   * 見出しの終わりの `{#id}` をアンカーIDとし、URLをエンコードし直さず、日本語の句読点の隣の `**` も強調の記号と読む。
   * 本文に残せないもの（リンクと画像の題、画像に付けたリンク）は、黙って捨てずに問題として返す。
   */
  ownFormat?: boolean;
}

type Mark = NonNullable<BodyNode["marks"]>[number];

const CJK = /[　-ヿ㐀-鿿豈-﫿＀-￯]/;
const CJK_OPENING = /[（「『【〈《〔［｛]/;
const CJK_CLOSING = /[）」』】〉》〕］｝、。，．！？：；]/;

const md = new MarkdownIt("default", { html: true, linkify: false, typographer: false });
const ownFormatMd = ownFormatParser();

/** 変換器の書き方を、元の値のまま読む markdown-it。 */
function ownFormatParser() {
  // 入れ子の上限は、本文の上限（50段）を超えたと分かるだけの深さにし、サーバーの組み込みJSのスタックに収める
  const parser = new MarkdownIt("default", { html: true, linkify: false, typographer: false, maxNesting: 60 });
  parser.normalizeLink = (url) => url;
  // 「**重要。**次の文」のように、日本語の句読点やかっこの隣にある `**` は、標準の規則では太字の終わりと見なされない。
  // 日本語の文字の隣では、句読点もふつうの文字と同じに扱う。`（*1）` のような注記の記号を強調にしないように、記号1つのときと、
  // 始めかっこの後で終わる・終わりかっこや句読点の前で始まるときは、標準の規則のままにする
  parser.inline.State = class extends parser.inline.State {
    override scanDelims(start: number, canSplitWord: boolean) {
      const found = super.scanDelims(start, canSplitWord);
      const last = this.src[start - 1] ?? " ";
      const next = this.src[start + found.length] ?? " ";
      if (!canSplitWord || found.length < 2 || !(CJK.test(last) || CJK.test(next))) return found;
      return {
        ...found,
        can_open: found.can_open || !(next.trim() === "" || CJK_CLOSING.test(next)),
        can_close: found.can_close || !(last.trim() === "" || CJK_OPENING.test(last)),
      };
    }
  };
  parser.core.ruler.before("inline", "heading_anchor", (state) => {
    state.tokens.forEach((t, i) => {
      const content = state.tokens[i + 1];
      if (t.type !== "heading_open" || !content) return;
      // 本文の文字としての `{` は、変換器が `\{` と書く
      const found = /(?:^|[ \t])\{#([A-Za-z0-9_-]{1,64})\}$/.exec(content.content);
      if (!found) return;
      t.attrSet(ANCHOR_ATTR, found[1]!);
      content.content = content.content.slice(0, found.index);
    });
  });
  return parser;
}

/** インラインのトークンの中の文字だけをつなぐ。 */
function plainInline(tokens: Token[]): string {
  return tokens.map((t) => (t.type === "softbreak" || t.type === "hardbreak" ? " " : t.children ? plainInline(t.children) : t.content)).join("");
}

export function parseMarkdown(text: string, options: ParseOptions): Parsed {
  const { lineOf, ownFormat, rules } = options;
  const problems: Note[] = [];
  const warnings: Note[] = [];
  const images: ImageRef[] = [];
  const usedNodes = new Map<string, number>();
  const usedMarks = new Map<string, number>();
  const tokens = (ownFormat ? ownFormatMd : md).parse(text, {});
  const problem = (line: number | null, message: string) => problems.push({ line, message });
  const at = (t: Token | undefined): number => {
    const l = t?.map?.[0];
    if (!lineOf) return (l ?? 0) + 1;
    return l === undefined ? (lineOf[0] ?? 1) : (lineOf[l] ?? lineOf.at(-1) ?? 1);
  };
  const node = (type: string, line: number, extra: Omit<BodyNode, "type"> = {}): BodyNode => {
    if (!usedNodes.has(type)) usedNodes.set(type, line);
    return { type, ...extra };
  };

  // --- インライン ---
  function inline(children: Token[], line: number): BodyNode[] {
    const out: BodyNode[] = [];
    const marks: Mark[] = [];
    const push = (n: BodyNode) => {
      const last = out.at(-1);
      if (n.type === "text" && last?.type === "text" && JSON.stringify(last.marks ?? []) === JSON.stringify(n.marks ?? [])) {
        last.text = (last.text ?? "") + n.text;
      } else {
        out.push(n);
      }
    };
    const textNode = (t: string, extra: Mark[] = []) => {
      if (t.length === 0) return;
      const all = [...marks, ...extra];
      for (const m of all) if (!usedMarks.has(m.type)) usedMarks.set(m.type, line);
      push(all.length > 0 ? { type: "text", text: t, marks: all.map((m) => ({ ...m })) } : { type: "text", text: t });
    };
    const pop = (type: string) => {
      const i = marks.map((m) => m.type).lastIndexOf(type);
      if (i >= 0) marks.splice(i, 1);
    };
    for (let i = 0; i < children.length; i++) {
      const t = children[i]!;
      switch (t.type) {
        case "text":
          textNode(t.content);
          break;
        case "softbreak": {
          // 改行は空白にする。日本語どうしの間では詰める
          const prev = children[i - 1]?.content.at(-1) ?? "";
          const next = children[i + 1]?.content[0] ?? "";
          if (!(CJK.test(prev) && CJK.test(next))) textNode(" ");
          break;
        }
        case "hardbreak":
          out.push(node("hardBreak", line));
          break;
        case "strong_open":
          marks.push({ type: "bold" });
          break;
        case "strong_close":
          pop("bold");
          break;
        case "em_open":
          marks.push({ type: "italic" });
          break;
        case "em_close":
          pop("italic");
          break;
        case "s_open":
          marks.push({ type: "strike" });
          break;
        case "s_close":
          pop("strike");
          break;
        case "code_inline":
          textNode(t.content, [{ type: "code" }]);
          break;
        case "link_open":
          if (ownFormat && t.attrGet("title")) problem(line, "titles of links are not supported");
          // URLをエンコードし直さないので、`java&Tab;script:` のような、ブラウザが空白を除いて読むURLが残り得る。
          // 使えるスキームは、保存の前の検証（server/src/content/body.rs の valid_href）が決める
          if (ownFormat && /[\s\p{Cc}]/u.test(String(t.attrGet("href") ?? ""))) problem(line, "link targets cannot contain spaces or control characters");
          marks.push({ type: "link", attrs: { href: String(t.attrGet("href") ?? "") } });
          break;
        case "link_close":
          pop("link");
          break;
        case "image": {
          // t.content はエスケープを解く前の文字列なので、解析した後の文字をつなぐ
          const alt = plainInline(t.children ?? []).trim();
          if (ownFormat && marks.some((m) => m.type === "link")) problem(line, "images cannot be links");
          if (ownFormat && t.attrGet("title")) problem(line, "titles of images are not supported");
          const attrs: Record<string, unknown> = alt ? { mediaId: "", alt } : { mediaId: "", decorative: true };
          if (!alt) warnings.push({ line, message: "an image without alternative text was imported as decorative" });
          const n = node("image", line, { attrs });
          images.push({ src: String(t.attrGet("src") ?? ""), line, node: n });
          out.push(n);
          break;
        }
        case "html_inline":
          problem(line, `inline HTML or components (${t.content.trim()}) are not supported`);
          break;
        default:
          problem(line, `unsupported inline markup (${t.type})`);
      }
    }
    return out;
  }

  /** 段落の中の画像を外に出す（画像はブロックのノード）。空の段落は作らない。 */
  function paragraphs(inlines: BodyNode[], line: number): BodyNode[] {
    const out: BodyNode[] = [];
    let run: BodyNode[] = [];
    const flush = () => {
      // 段落の両端の半角の空白とタブだけを除く（CommonMark と同じ。全角の空白は字下げに使うので残す。コードは残す）
      const blank = (n: BodyNode | undefined) => n?.type === "text" && !n.marks?.some((m) => m.type === "code") && /^[ \t]*$/.test(n.text ?? "");
      while (blank(run[0])) run.shift();
      while (blank(run.at(-1))) run.pop();
      if (run.length > 0) out.push(node("paragraph", line, { content: run }));
      run = [];
    };
    for (const n of inlines) {
      if (n.type === "image") {
        flush();
        out.push(n);
      } else {
        run.push(n);
      }
    }
    flush();
    return out;
  }

  // --- ブロック ---
  /** `end` の種類の閉じのトークンまで（または印の終わりまで）を変換する。 */
  function blocks(i: number, end: string | null, endMarker: number | null): [BodyNode[], number] {
    const out: BodyNode[] = [];
    while (i < tokens.length) {
      const t = tokens[i]!;
      const line = at(t);
      if (end !== null && t.type === end) return [out, i + 1];
      switch (t.type) {
        case "paragraph_open": {
          const content = tokens[i + 1]!;
          out.push(...paragraphs(inline(content.children ?? [], line), line));
          i += 3;
          continue;
        }
        case "heading_open": {
          const content = tokens[i + 1]!;
          const level = Number(t.tag.slice(1));
          const kids = inline(content.children ?? [], line);
          const textual = kids.filter((k) => k.type !== "image");
          if (kids.length !== textual.length) problem(line, "images in headings are not supported");
          const id = t.attrGet(ANCHOR_ATTR);
          out.push(node("heading", line, { attrs: { level, ...(id ? { [ANCHOR_ATTR]: String(id) } : {}) }, content: textual }));
          i += 3;
          continue;
        }
        case "bullet_list_open":
        case "ordered_list_open": {
          const ordered = t.type === "ordered_list_open";
          const [items, next] = blocks(i + 1, ordered ? "ordered_list_close" : "bullet_list_close", null);
          const start = Number(t.attrGet("start") ?? "1");
          out.push(node(ordered ? "orderedList" : "bulletList", line, ordered && start !== 1 ? { attrs: { start }, content: items } : { content: items }));
          i = next;
          continue;
        }
        case "list_item_open": {
          const [content, next] = blocks(i + 1, "list_item_close", null);
          // 空の項目にも段落を置く（Tiptap の項目は、段落を1つ以上持つ）
          out.push(node("listItem", line, { content: content.length > 0 ? content : [node("paragraph", line)] }));
          i = next;
          continue;
        }
        case "blockquote_open": {
          const [content, next] = blocks(i + 1, "blockquote_close", null);
          out.push(node("blockquote", line, { content }));
          i = next;
          continue;
        }
        case "fence":
        case "code_block": {
          const code = t.content.replace(/\n$/, "");
          const language = t.type === "fence" ? t.info.trim().split(/\s+/)[0] || null : null;
          out.push(node("codeBlock", line, { attrs: { language }, ...(code ? { content: [{ type: "text", text: code }] } : {}) }));
          i += 1;
          continue;
        }
        case "hr":
          out.push(node("horizontalRule", line));
          i += 1;
          continue;
        case "html_block": {
          const marker = options.marker?.(t.content.trim());
          if (marker?.kind === "open") {
            const [content, next] = blocks(i + 1, null, marker.index);
            if (marker.type) {
              out.push(node(marker.type, marker.line, {
                ...(Object.keys(marker.attrs).length > 0 ? { attrs: marker.attrs } : {}),
                ...(content.length > 0 ? { content } : {}),
              }));
            }
            i = next;
            continue;
          }
          if (marker?.kind === "close") {
            if (endMarker === marker.index) return [out, i + 1];
            problem(line, "a component is closed in the wrong place");
            i += 1;
            continue;
          }
          problem(line, `raw HTML is not supported (${t.content.trim().split("\n")[0]})`);
          i += 1;
          continue;
        }
        case "table_open": {
          problem(line, "tables are not supported");
          while (i < tokens.length && tokens[i]!.type !== "table_close") i++;
          i += 1;
          continue;
        }
        default:
          problem(line, `unsupported markup (${t.type})`);
          i += 1;
      }
    }
    if (endMarker !== null) problem(null, "a component is not closed");
    return [out, i];
  }

  const [content] = blocks(0, null, null);
  for (const [name, line] of usedNodes) {
    if (!rules.nodes.has(name)) problem(line, `the template's body does not allow "${name}"`);
  }
  for (const [name, line] of usedMarks) {
    if (!rules.marks.has(name)) problem(line, `the template's body does not allow the "${name}" mark`);
  }
  return { doc: { type: "doc", content }, images, problems, warnings };
}
