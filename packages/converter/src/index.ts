// 本文（TiptapのJSON）の変換器（03-content-and-editing.md「本文」、Q56）。
//
// - Markdown と HTML を作る。標準のノードも「最初から登録されている変換関数」として扱う。
// - サーバーでは組み込みJS（QuickJS）で、管理画面では Nuxt で、同じこのファイルを動かす。そのため、ほかのモジュールを
//   import せず、ブラウザや Node の機能（DOM など）にも頼らない。
// - HTMLでは、本文中の文字列と属性の値をすべてエスケープする。カスタムノードの toHtml が返したHTMLはそのまま入れるので、
//   出力は必ず無害化してから使う（サーバーは ammonia で無害化する。INV-CNV-01、13-security.md「本文」）。
// - 画像は `yomi-media:<メディアのID>` を参照先にして出す。配信のときに、その時点のメディアのURLに置き換える
//   （削除したメディアを出さないため。原則3）。

/** 変換器の版。出力が変わる変更をしたら上げる（全記事の作り直しの判定に使う。Q58）。 */
export const VERSION = "2";

/** 画像の参照先の接頭辞。 */
export const MEDIA_SCHEME = "yomi-media:";

export interface Node {
  type: string;
  attrs?: Record<string, unknown>;
  content?: Node[];
  marks?: { type: string; attrs?: Record<string, unknown> }[];
  text?: string;
}

export type Format = "markdown" | "html";

/** カスタムノードの変換関数に渡すもの。 */
export interface Context {
  format: Format;
  /** 子ノードを、同じ形式に変換したもの。 */
  children(): string;
}

export type Convert = (node: Node, ctx: Context) => unknown;

/** カスタムノードの変換関数（toMarkdown は必須、toHtml は任意）。 */
export interface CustomNode {
  toMarkdown: Convert;
  toHtml?: Convert;
  inline?: boolean;
}

export type CustomNodes = Record<string, CustomNode>;

const str = (v: unknown): string => (typeof v === "string" ? v : v === undefined || v === null ? "" : String(v));

// ---------------------------------------------------------------------------
// HTML
// ---------------------------------------------------------------------------

/** HTMLの本文と属性の値のエスケープ。 */
export function escapeHtml(s: string): string {
  return s.replace(/[&<>"'`]/g, (c) => `&#${c.charCodeAt(0)};`);
}

const INLINE_HTML_MARKS: Record<string, [string, string]> = {
  bold: ["<strong>", "</strong>"],
  italic: ["<em>", "</em>"],
  strike: ["<s>", "</s>"],
  code: ["<code>", "</code>"],
};

function textHtml(n: Node): string {
  let out = escapeHtml(str(n.text));
  for (const m of n.marks ?? []) {
    if (m.type === "link") {
      out = `<a href="${escapeHtml(str(m.attrs?.["href"]))}">${out}</a>`;
    } else {
      const tags = INLINE_HTML_MARKS[m.type];
      if (tags) out = tags[0] + out + tags[1];
    }
  }
  return out;
}

function html(n: Node, custom: CustomNodes): string {
  const inner = () => (n.content ?? []).map((c) => html(c, custom)).join("");
  switch (n.type) {
    case "doc":
      return (n.content ?? []).map((c) => html(c, custom)).join("\n");
    case "text":
      return textHtml(n);
    case "paragraph":
      return `<p>${inner()}</p>`;
    case "heading": {
      const level = Math.min(6, Math.max(1, Number(n.attrs?.["level"]) || 2));
      const id = str(n.attrs?.["id"]);
      return `<h${level}${id ? ` id="${escapeHtml(id)}"` : ""}>${inner()}</h${level}>`;
    }
    case "bulletList":
      return `<ul>${inner()}</ul>`;
    case "orderedList": {
      const start = Number(n.attrs?.["start"]);
      return `<ol${Number.isInteger(start) && start !== 1 ? ` start="${start}"` : ""}>${inner()}</ol>`;
    }
    case "listItem":
      return `<li>${inner()}</li>`;
    case "blockquote":
      return `<blockquote>${inner()}</blockquote>`;
    case "codeBlock": {
      const lang = str(n.attrs?.["language"]).replace(/[^A-Za-z0-9_+-]/g, "");
      const code = (n.content ?? []).map((c) => escapeHtml(str(c.text))).join("");
      return `<pre><code${lang ? ` class="language-${lang}"` : ""}>${code}</code></pre>`;
    }
    case "horizontalRule":
      return "<hr>";
    case "hardBreak":
      return "<br>";
    case "image": {
      const alt = n.attrs?.["decorative"] === true ? "" : str(n.attrs?.["alt"]);
      return `<img src="${escapeHtml(MEDIA_SCHEME + str(n.attrs?.["mediaId"]))}" alt="${escapeHtml(alt)}">`;
    }
    case "embed": {
      // 埋め込みの見せ方はサイト側に任せ、HTMLではリンクにする（iframe は出さない）
      const src = escapeHtml(str(n.attrs?.["src"]));
      return `<p><a href="${src}">${src}</a></p>`;
    }
    default:
      return customOutput(n, custom, "html");
  }
}

// ---------------------------------------------------------------------------
// Markdown
// ---------------------------------------------------------------------------

/**
 * エスケープの要る文字。行の頭の `-` `=` 数字は改行のあとにも来るので、下の置き換えの `^`（m フラグ）が行の頭と
 * 見なす文字（\n \r U+2028 U+2029）も見る。
 */
const NEEDS_ESCAPE = /[\\`*_{}[\]()<>#+!|~&\n\r\u2028\u2029]|^\s*[-=\d]/;

/** Markdownで意味を持つ文字をエスケープする。 */
export function escapeMarkdown(s: string): string {
  if (!NEEDS_ESCAPE.test(s)) return s;
  return s
    .replace(/[\\`*_{}[\]()<>#+!|~]/g, "\\$&")
    .replace(/&(?=[A-Za-z0-9]+;)/g, "\\&")
    .replace(/^(\s*)([-=])/gm, "$1\\$2")
    .replace(/^(\s*)(\d+)\./gm, "$1$2\\.");
}

/** リンク先（`<…>` の中）のエスケープ。`\` と文字参照は、そのままでは読み替えられてしまう。 */
function escapeHref(href: string): string {
  return href
    .replace(/[<>]/g, encodeURIComponent)
    .replace(/\\/g, "\\\\")
    .replace(/&(?=#?[A-Za-z0-9]+;)/g, "\\&");
}

function codeSpan(text: string): string {
  const fence = "`".repeat(longestRun(text, "`") + 1);
  return `${fence}${codePadding(text) ? ` ${text} ` : text}${fence}`;
}

/**
 * コードの中身の両側に空白を1つずつ足すか。読み手は、両端が空白なら1つずつ除き、端の「`」は区切りと混ざるので、
 * どちらの場合も空白で包めば中身のとおりに読まれる。
 */
function codePadding(text: string): boolean {
  if (text.startsWith("`") || text.endsWith("`")) return true;
  return text.startsWith(" ") && text.endsWith(" ") && text.trim() !== "";
}

function longestRun(s: string, ch: string): number {
  let best = 0;
  let run = 0;
  for (const c of s) {
    run = c === ch ? run + 1 : 0;
    best = Math.max(best, run);
  }
  return best;
}

/** 2行目以降の頭に prefix を付ける。空の行には blank を付ける（リストでは空のまま、引用では `>`）。 */
const indent = (s: string, prefix: string, first = prefix, blank = ""): string =>
  s
    .split("\n")
    .map((line, i) => (i === 0 ? first + line : line === "" ? blank : prefix + line))
    .join("\n");

function blocksMarkdown(nodes: Node[] | undefined, custom: CustomNodes): string {
  return (nodes ?? []).map((c) => markdown(c, custom)).join("\n\n");
}

function markdown(n: Node, custom: CustomNodes): string {
  switch (n.type) {
    case "doc":
      return blocksMarkdown(n.content, custom);
    case "text":
      return inlineMarkdown([n], custom, "inline");
    case "paragraph":
      return inlineMarkdown(n.content, custom, "paragraph");
    case "heading": {
      const level = Math.min(6, Math.max(1, Number(n.attrs?.["level"]) || 2));
      const id = str(n.attrs?.["id"]);
      return `${"#".repeat(level)} ${inlineMarkdown(n.content, custom, "heading")}${id ? ` {#${id}}` : ""}`;
    }
    case "bulletList":
      return (n.content ?? []).map((li) => indent(markdown(li, custom), "  ", "- ")).join("\n");
    case "orderedList": {
      const start = Number(n.attrs?.["start"]);
      const first = Number.isInteger(start) ? start : 1;
      return (n.content ?? [])
        .map((li, i) => {
          const marker = `${first + i}. `;
          return indent(markdown(li, custom), " ".repeat(marker.length), marker);
        })
        .join("\n");
    }
    case "listItem":
      return blocksMarkdown(n.content, custom);
    case "blockquote":
      return indent(blocksMarkdown(n.content, custom), "> ", "> ", ">");
    case "codeBlock": {
      const code = (n.content ?? []).map((c) => str(c.text)).join("");
      const fence = "`".repeat(Math.max(3, longestRun(code, "`") + 1));
      const lang = str(n.attrs?.["language"]).replace(/[^A-Za-z0-9_+-]/g, "");
      return `${fence}${lang}\n${code}\n${fence}`;
    }
    case "horizontalRule":
      return "---";
    case "hardBreak":
      return "\\\n";
    case "image": {
      const alt = n.attrs?.["decorative"] === true ? "" : str(n.attrs?.["alt"]);
      return `![${escapeMarkdown(oneLine(alt))}](${MEDIA_SCHEME}${str(n.attrs?.["mediaId"])})`;
    }
    case "embed": {
      const src = str(n.attrs?.["src"]);
      return `<${src.replace(/[<>]/g, encodeURIComponent)}>`;
    }
    default:
      return customOutput(n, custom, "markdown");
  }
}

// ---------------------------------------------------------------------------
// 行の中（段落・見出し・行の中のカスタムノードの中身）
//
// 強調の記号（`**` など）は、前後の文字によっては区切りとして読まれず、そのまま見えてしまう（CommonMark の
// left-flanking / right-flanking の規則。「前**「太字」**と」の `**` など）。そこで、記号を置いてみて読まれない所があれば、
// 端の空白と句読点を1文字ずつ強調の外に出す（「前「**太字**」と」）。それでも置けない所だけ、強調を落とす。
// MCP の保存の前の比較（body-from-markdown.ts）も、同じ settleInline を使う。
// ---------------------------------------------------------------------------

type Emphasis = "strike" | "bold" | "italic";
/** 強調の種類。同じ所で始まって同じ長さ続くものは、この順に外側に置く。 */
const EMPHASES: readonly Emphasis[] = ["strike", "bold", "italic"];
const MARKERS: Record<Emphasis, string> = { strike: "~~", bold: "**", italic: "*" };
const isEmphasis = (type: string): type is Emphasis => (EMPHASES as readonly string[]).includes(type);
/** 強調の組み合わせを、ビットで表す（長い段落でもメモリを使いすぎないように）。 */
const BITS: Record<Emphasis, number> = { strike: 1, bold: 2, italic: 4 };
const has = (emphasis: number, e: Emphasis) => (emphasis & BITS[e]) !== 0;

/** 記号を直す回数の上限（これを超えたら、区切りの強調をすべて落とす。悪意のある入力でも時間がかからないように）。 */
const MAX_SETTLE_ROUNDS = 16;
/** 区切りごとの手間の上限（単位の数 × 回数）。大きな区切りでは、回数の上限をこれで下げる。 */
const SETTLE_BUDGET = 100_000;

/** 行の中の1単位。テキストは、同じノードの続きの文字（記号を内側へ移すときに、端の文字を切り分ける）。 */
interface Atom {
  node: Node;
  /** テキスト。コードの書式のテキストと、テキスト以外のノードでは undefined。 */
  text: string | undefined;
  /** 強調の組み合わせ（BITS）。 */
  emphasis: number;
  /** リンク先。リンクでなければ undefined。 */
  href: string | undefined;
}

/** 強調の範囲（atoms の [start, end)）。 */
interface Pair {
  emphasis: Emphasis;
  start: number;
  end: number;
}

/** 書き出す1片。pair があるものは強調の記号。 */
type Piece = { out: string; pair?: undefined; link?: "open" | "close" } | { out: string; pair: Pair; open: boolean; link?: undefined };

// markdown-it（CommonMark）と同じ判定。行の頭と終わり（""）は空白として扱う
const WHITESPACE = /^[\t\n\v\f\r    -   　]$/;
const PUNCTUATION = /^[\p{P}\p{S}]$/u;
/** ASCII の句読点（CommonMark の ASCII punctuation。\p{P} と \p{S} の ASCII の範囲と同じ）。 */
const ASCII_PUNCTUATION = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";
/** ASCII 以外の文字の判定の結果（Unicode の正規表現は、組み込みJSでは遅いので、文字ごとに一度だけ調べる）。 */
const CLASSES = new Map<string, "space" | "punct" | "other">();
/** 覚えておく文字の数の上限（いろいろな文字を並べた入力でも、メモリが増え続けないように）。 */
const MAX_CLASSES = 4096;
function classOf(c: string): "space" | "punct" | "other" {
  if (c === "") return "space";
  if (c.charCodeAt(0) < 128) return c === " " || (c >= "\t" && c <= "\r") ? "space" : ASCII_PUNCTUATION.includes(c) ? "punct" : "other";
  let found = CLASSES.get(c);
  if (found === undefined) {
    found = WHITESPACE.test(c) ? "space" : PUNCTUATION.test(c) ? "punct" : "other";
    if (CLASSES.size < MAX_CLASSES) CLASSES.set(c, found);
  }
  return found;
}
const isSpace = (c: string) => classOf(c) === "space";
const isPunct = (c: string) => classOf(c) === "punct";
/** 記号の続きが開けるか（left-flanking）、閉じられるか（right-flanking）。 */
function flanking(prev: string, next: string): { open: boolean; close: boolean } {
  const before = classOf(prev);
  const after = classOf(next);
  return { open: after !== "space" && (after !== "punct" || before !== "other"), close: before !== "space" && (before !== "punct" || after !== "other") };
}

/** 行の中の改行（CommonMark の行の終わり）。テキストやコードの中にあると、続く行がブロック（見出し・HTML など）として読まれる。 */
const LINE_ENDING = /\r\n?|\n/g;
/** 行の中の改行を空白にする（HTML でも空白として表示されるもので、コードの中の改行は読み手も空白にする）。 */
const oneLine = (text: string) => text.replace(LINE_ENDING, " ");

function atomize(nodes: Node[]): Atom[] {
  return nodes.map((n): Atom => {
    if (n.type !== "text") return { node: n, text: undefined, emphasis: 0, href: undefined };
    const marks = n.marks ?? [];
    const link = marks.find((m) => m.type === "link");
    const href = link ? str(link.attrs?.["href"]) : undefined;
    const emphasis = marks.reduce((bits, m) => bits | (isEmphasis(m.type) ? BITS[m.type] : 0), 0);
    const code = marks.some((m) => m.type === "code");
    return { node: code ? { ...n, text: oneLine(str(n.text)) } : n, text: code ? undefined : oneLine(str(n.text)), emphasis, href };
  });
}

/** 段落と見出しの両端の空白（と段落の最後の改行、改行の後の行頭の空白）を除く。どれも読み手が消すもの。 */
function trimAtoms(atoms: Atom[], kind: InlineKind): Atom[] {
  if (kind === "inline") return atoms;
  const out: Atom[] = [];
  for (const original of atoms) {
    // 見出しは1行なので、見出しの中の改行は空白にする
    const atom: Atom = kind === "heading" && original.node.type === "hardBreak" ? { node: { type: "text", text: " " }, text: " ", emphasis: 0, href: undefined } : original;
    const prev = out.at(-1);
    if (atom.text !== undefined && (prev === undefined || (kind === "paragraph" && prev.node.type === "hardBreak"))) {
      atom.text = atom.text.replace(/^[ \t]+/, "");
      if (atom.text === "") continue;
    }
    out.push(atom);
  }
  for (;;) {
    const last = out.at(-1);
    if (last?.text !== undefined) last.text = last.text.replace(/[ \t]+$/, "");
    if (last?.text === "" || (kind === "paragraph" && last?.node.type === "hardBreak")) out.pop();
    else return out;
  }
}

/** i から、同じリンクの中で emphasis が続く文字数。 */
function extent(atoms: Atom[], i: number, emphasis: Emphasis): number {
  let length = 0;
  for (let j = i; j < atoms.length && has(atoms[j]!.emphasis, emphasis) && atoms[j]!.href === atoms[i]!.href; j++) length += atoms[j]!.text?.length ?? 1;
  return length;
}

/**
 * 記号を置く。リンクは一番外側に置き、リンクの境目では強調をいったん閉じる（`**[a](u)**` の `**` は
 * `[` に接して読まれないことがあるため）。
 */
function layout(atoms: Atom[], custom: CustomNodes, escape = true): Piece[] {
  const pieces: Piece[] = [];
  const open: Pair[] = [];
  let href: string | undefined;
  let text = "";
  let code: { index: number; text: string } | undefined;
  /** 開いている強調（open の BITS をまとめたもの）。 */
  let openBits = 0;
  const flush = () => {
    if (text !== "") pieces.push({ out: escape ? escapeMarkdown(text) : text });
    text = "";
  };
  const close = (from: number, at: number) => {
    flush();
    for (const pair of open.splice(from).reverse()) {
      pair.end = at;
      openBits &= ~BITS[pair.emphasis];
      pieces.push({ out: MARKERS[pair.emphasis], pair, open: false });
    }
  };
  atoms.forEach((atom, i) => {
    if (atom.href !== href) {
      close(0, i);
      if (href !== undefined) pieces.push({ out: `](<${escapeHref(href)}>)`, link: "close" });
      if (atom.href !== undefined) pieces.push({ out: "[", link: "open" });
      href = atom.href;
    }
    if ((openBits & ~atom.emphasis) !== 0) {
      close(
        open.findIndex((pair) => !has(atom.emphasis, pair.emphasis)),
        i,
      );
    }
    const starting = (atom.emphasis & ~openBits) === 0 ? [] : EMPHASES.filter((e) => has(atom.emphasis & ~openBits, e)).sort((a, b) => extent(atoms, i, b) - extent(atoms, i, a));
    if (starting.length > 0) flush();
    for (const emphasis of starting) {
      const pair = { emphasis, start: i, end: atoms.length };
      open.push(pair);
      openBits |= BITS[emphasis];
      pieces.push({ out: MARKERS[emphasis], pair, open: true });
    }
    if (atom.text !== undefined) {
      text += atom.text;
    } else if (atom.node.type === "text") {
      flush();
      // 記号やリンクを挟まずにコードが続くと「`」が続いて1つの区切りになるので、1つのコードにまとめる
      if (code?.index === pieces.length - 1) code.text += str(atom.node.text);
      else code = { index: pieces.push({ out: "" }) - 1, text: str(atom.node.text) };
      pieces[code.index] = { out: codeSpan(code.text) };
    } else {
      flush();
      pieces.push({ out: markdown(atom.node, custom) });
    }
  });
  close(0, atoms.length);
  if (href !== undefined) pieces.push({ out: `](<${escapeHref(href)}>)`, link: "close" });
  return pieces;
}

const delimiterChar = (p: Piece | undefined): string | undefined => (p?.pair ? p.out[0] : undefined);

/** pieces[i] より前の、最後の文字（なければ ""）。 */
function charBefore(pieces: Piece[], i: number): string {
  for (let k = i - 1; k >= 0; k--) if (pieces[k]!.out !== "") return charAt(pieces[k]!.out, pieces[k]!.out.length, "end");
  return "";
}

/** pieces[i] から後の、最初の文字（なければ ""）。 */
function charAfter(pieces: Piece[], i: number): string {
  for (let k = i; k < pieces.length; k++) if (pieces[k]!.out !== "") return String.fromCodePoint(pieces[k]!.out.codePointAt(0)!);
  return "";
}

/** 記号の1文字（`~~` は2文字で1つ）。markdown-it の delimiter と同じもの。 */
interface Delimiter {
  piece: Piece & { pair: Pair; open: boolean };
  marker: string;
  /** 記号の続き（delimiter run）の長さ。`~~` では 0（markdown-it と同じ）。 */
  length: number;
  token: number;
  open: boolean;
  close: boolean;
  end: number;
}

/**
 * 記号を、読み手と同じ判定（前後の文字。CommonMark の left/right-flanking）で、1文字ずつの delimiter にする。
 * リンクの中の記号は、外とは別に対応を付ける（markdown-it も別の一覧で扱う）ので、リンクの外と中に分けて返す。
 */
function delimiters(pieces: Piece[]): Delimiter[][] {
  const lists: Delimiter[][] = [[]];
  let out = lists[0]!;
  let token = 0;
  for (let i = 0; i < pieces.length; ) {
    const marker = delimiterChar(pieces[i]);
    if (marker === undefined) {
      const link = pieces[i]!.link;
      if (link === "open") lists.push((out = []));
      if (link === "close") out = lists[0]!;
      i++;
      token++;
      continue;
    }
    let j = i;
    let length = 0;
    while (delimiterChar(pieces[j]) === marker) length += pieces[j++]!.out.length;
    const prev = charBefore(pieces, i);
    const next = charAfter(pieces, j);
    const { open, close } = flanking(prev, next);
    for (let k = i; k < j; k++) {
      const piece = pieces[k] as Delimiter["piece"];
      const count = marker === "~" ? 1 : piece.out.length;
      for (let c = 0; c < count; c++) out.push({ piece, marker, length: marker === "~" ? 0 : length, token: token++, open, close, end: -1 });
    }
    token++;
    i = j;
  }
  return lists;
}

/** 開く記号と閉じる記号の対応を付ける（markdown-it の balance_pairs と同じ手順。CommonMark の process emphasis）。 */
function balance(delims: Delimiter[]): void {
  const bottoms: Record<string, number[]> = {};
  const jumps: number[] = [];
  let header = 0;
  let lastToken = -2;
  delims.forEach((closer, closerIdx) => {
    jumps.push(0);
    if (delims[header]!.marker !== closer.marker || lastToken !== closer.token - 1) header = closerIdx;
    lastToken = closer.token;
    if (!closer.close) return;
    const bottom = (bottoms[closer.marker] ??= [-1, -1, -1, -1, -1, -1]);
    const slot = (closer.open ? 3 : 0) + (closer.length % 3);
    let newBottom = header - jumps[header]! - 1;
    for (let openerIdx = newBottom; openerIdx > bottom[slot]!; openerIdx -= jumps[openerIdx]! + 1) {
      const opener = delims[openerIdx]!;
      if (opener.marker !== closer.marker || !opener.open || opener.end >= 0) continue;
      const odd = (opener.close || closer.open) && (opener.length + closer.length) % 3 === 0 && (opener.length % 3 !== 0 || closer.length % 3 !== 0);
      if (odd) continue;
      const lastJump = openerIdx > 0 && !delims[openerIdx - 1]!.open ? jumps[openerIdx - 1]! + 1 : 0;
      jumps[closerIdx] = closerIdx - openerIdx + lastJump;
      jumps[openerIdx] = lastJump;
      closer.open = false;
      opener.end = closerIdx;
      opener.close = false;
      newBottom = -1;
      lastToken = -2;
      break;
    }
    if (newBottom !== -1) bottom[(closer.open ? 3 : 0) + (closer.length % 3)] = newBottom;
  });
}

const atOf = (d: Delimiter) => (d.piece.open ? d.piece.pair.start : d.piece.pair.end);

/** 読み手が付ける強調を、atoms の位置ごとに read に足す。`*` の対が2つ重なれば太字、1つなら斜体（markdown-it の postProcess と同じ）。 */
function readEmphasis(delims: Delimiter[], read: number[]): void {
  const mark = (from: Delimiter, to: Delimiter, emphasis: Emphasis) => {
    for (let k = atOf(from); k < atOf(to); k++) read[k]! |= BITS[emphasis];
  };
  for (let i = delims.length - 1; i >= 0; i--) {
    const start = delims[i]!;
    if (start.end < 0) continue;
    const end = delims[start.end]!;
    if (start.marker === "~") {
      mark(start, end, "strike");
      continue;
    }
    const outer = delims[i - 1];
    const strong = outer !== undefined && outer.end === start.end + 1 && outer.marker === start.marker && outer.token === start.token - 1 && delims[start.end + 1]!.token === end.token + 1;
    mark(start, end, strong ? "bold" : "italic");
    if (strong) i--;
  }
}

/**
 * 意図どおりに読まれない記号の、強調と端（start か end）。対にならない記号（文字のまま見える）と、意図と違う記号と
 * 対になったものを返す。それでも読まれ方が意図と違えば、違う位置の強調を返す。
 */
function misplaced(pieces: Piece[], atoms: Atom[]): { pair: Pair; side: "start" | "end" }[] {
  const side = (d: Delimiter) => ({ pair: d.piece.pair, side: d.piece.open ? ("start" as const) : ("end" as const) });
  const lone: { pair: Pair; side: "start" | "end" }[] = [];
  const crossed: { pair: Pair; side: "start" | "end" }[] = [];
  if (!pieces.some((p) => p.pair)) return [];
  const read: number[] = atoms.map(() => 0);
  for (const delims of delimiters(pieces)) {
    balance(delims);
    const matched: boolean[] = delims.map(() => false);
    for (const d of delims) if (d.end >= 0) matched[d.end] = true;
    delims.forEach((d, i) => {
      if (d.end < 0 && !matched[i]) lone.push(side(d));
      else if (d.end >= 0 && delims[d.end]!.piece.pair !== d.piece.pair) crossed.push(side(d), side(delims[d.end]!));
    });
    readEmphasis(delims, read);
  }
  const wrong = atoms.findIndex((atom, k) => atom.emphasis !== read[k]);
  if (lone.length > 0) return lone.concat(crossed);
  if (wrong < 0) return [];
  if (crossed.length > 0) return crossed;
  // 読まれ方が違う位置を含む強調を、すべて返す（1回でまとめて直し、回数を増やさないため）
  const pairs = pieces.flatMap((p) => (p.pair && p.open ? [p.pair] : []));
  const differs = (pair: Pair) => {
    for (let k = pair.start; k < pair.end; k++) if (((atoms[k]!.emphasis ^ read[k]!) & BITS[pair.emphasis]) !== 0) return true;
    return false;
  };
  const found = pairs.filter(differs);
  return (found.length > 0 ? found : pairs.slice(0, 1)).map((pair) => ({ pair, side: "start" as const }));
}

/**
 * 読まれない記号を直す。強調もリンクもないテキストで段落を区切り、区切りごとに直す（settleChunk）。
 * 区切りの両側にそのテキストを含めるので、前後の文字の判定は変わらない。区切りの中の記号がすべて対になれば、
 * 後ろの区切りの記号がそれと対になることはない（閉じる記号は前だけを探し、前の開く記号は使い終わっている）。
 */
function settle(atoms: Atom[], custom: CustomNodes): { atoms: Atom[]; pieces: Piece[]; dropped: boolean } {
  const plain = (a: Atom) => a.text !== undefined && a.text !== "" && a.emphasis === 0 && a.href === undefined;
  const settled: Atom[] = [];
  let dropped = false;
  let from = 0;
  for (let i = 0; i <= atoms.length; i++) {
    if (i < atoms.length && !plain(atoms[i]!)) continue;
    const chunk = atoms.slice(from, Math.min(i + 1, atoms.length));
    if (chunk.some((a) => a.emphasis !== 0) && settleChunk(chunk, custom)) dropped = true;
    // 区切りのテキストは前の区切りにも入っているので、2つ目の区切りからは除く
    for (let k = settled.length === 0 ? 0 : 1; k < chunk.length; k++) settled.push(chunk[k]!);
    from = i;
  }
  return { atoms: settled, pieces: layout(settled, custom), dropped };
}

/**
 * 区切りの中の記号を直す。端が空白か句読点の強調があれば、その端を外に出す。なければ、その強調を落とす。
 * 回数が上限を超えたら、区切りの強調をすべて落とす（悪意のある入力でも時間がかからないように。大きな区切りほど
 * 1回の手間が大きいので、上限を下げる）。強調を落としたら true を返す。
 */
function settleChunk(atoms: Atom[], custom: CustomNodes): boolean {
  const limit = Math.max(2, Math.min(MAX_SETTLE_ROUNDS, Math.floor(SETTLE_BUDGET / atoms.length)));
  let dropped = false;
  for (let round = 0; ; round++) {
    // エスケープは句読点の前に「\」を足すだけで、端の文字が空白か句読点かは変わらないので、確かめるときは省く
    const found = misplaced(layout(atoms, custom, false), atoms);
    if (found.length === 0) return dropped;
    if (!moveInward(atoms, found)) dropped = true;
    if (round >= limit) {
      for (const atom of atoms) atom.emphasis = 0;
      return true;
    }
  }
}

/** text の端（start なら位置 from から、end なら位置 from の手前）の1文字。サロゲートペアは1文字として扱う。 */
function charAt(text: string, from: number, side: "start" | "end"): string {
  if (side === "start") return from < text.length ? String.fromCodePoint(text.codePointAt(from)!) : "";
  if (from <= 0) return "";
  const low = text.charCodeAt(from - 1);
  const high = from >= 2 ? text.charCodeAt(from - 2) : 0;
  return low >= 0xdc00 && low <= 0xdfff && high >= 0xd800 && high <= 0xdbff ? text.slice(from - 2, from) : text.slice(from - 1, from);
}

/** 強調の端から外に出す文字（句読点なら1文字、空白なら続く分）。出せなければ ""。長いテキストでも端だけを見る。 */
function movable(text: string, side: "start" | "end"): string {
  const at = (taken: number) => charAt(text, side === "start" ? taken : text.length - taken, side);
  const first = at(0);
  let taken = 0;
  if (isPunct(first) && !isSpace(first)) taken = first.length;
  else if (first !== "" && isSpace(first)) for (let c = first; c !== "" && isSpace(c); c = at(taken)) taken += c.length;
  return side === "start" ? text.slice(0, taken) : text.slice(text.length - taken);
}

/**
 * 端が空白か句読点の強調を、外に出す（テキストの端を切り分けて、その部分から強調を除く）。
 * 出せるものがなければ、見つかった強調をすべて落として false を返す（1つずつ落とすと、回数が段落の大きさに比例する）。
 */
function moveInward(atoms: Atom[], found: { pair: Pair; side: "start" | "end" }[]): boolean {
  const starts = new Map<number, number>();
  const ends = new Map<number, number>();
  for (const { pair, side } of found) {
    const index = side === "start" ? pair.start : pair.end - 1;
    const atom = atoms[index]!;
    if (atom.text === undefined || !has(atom.emphasis, pair.emphasis) || movable(atom.text, side) === "") continue;
    const moves = side === "start" ? starts : ends;
    moves.set(index, (moves.get(index) ?? 0) | BITS[pair.emphasis]);
  }
  if (starts.size === 0 && ends.size === 0) {
    for (const { pair } of found) for (let k = pair.start; k < pair.end; k++) atoms[k]!.emphasis &= ~BITS[pair.emphasis];
    return false;
  }
  const next: Atom[] = [];
  atoms.forEach((atom, i) => {
    const start = starts.get(i) ?? 0;
    const end = ends.get(i) ?? 0;
    const text = atom.text;
    if (text === undefined || (start === 0 && end === 0)) return next.push(atom);
    const head = start !== 0 ? movable(text, "start") : "";
    const tail = end !== 0 ? movable(text, "end") : "";
    if (head.length + tail.length >= text.length) return next.push({ ...atom, emphasis: atom.emphasis & ~(start | end) });
    if (head !== "") next.push({ ...atom, text: head, emphasis: atom.emphasis & ~start });
    next.push({ ...atom, text: text.slice(head.length, text.length - tail.length) });
    if (tail !== "") next.push({ ...atom, text: tail, emphasis: atom.emphasis & ~end });
    return next.length;
  });
  atoms.length = 0;
  for (const atom of next) atoms.push(atom);
  return true;
}

/** 強調を atoms のとおりにしたノードの並び（同じノードから来た、同じ強調のテキストはまとめる）。 */
function toNodes(atoms: Atom[]): Node[] {
  const out: Node[] = [];
  let last: Atom | undefined;
  for (const atom of atoms) {
    const node: Node = { ...atom.node };
    if (atom.node.marks) node.marks = atom.node.marks.filter((m) => !isEmphasis(m.type) || has(atom.emphasis, m.type));
    const prev = out.at(-1);
    const same = prev && last?.text !== undefined && last.node === atom.node && last.emphasis === atom.emphasis;
    if (atom.text === undefined) out.push(node);
    else if (same) prev.text = str(prev.text) + atom.text;
    else out.push({ ...node, text: atom.text });
    last = atom;
  }
  return out;
}

type InlineKind = "paragraph" | "heading" | "inline";

function inlineMarkdown(nodes: Node[] | undefined, custom: CustomNodes, kind: InlineKind): string {
  return settle(trimAtoms(atomize(nodes ?? []), kind), custom)
    .pieces.map((p) => p.out)
    .join("");
}

/**
 * 段落・見出しの中身を、Markdown に書くとおりの形にする（両端の空白を除き、強調の記号を置けない所を直したもの）。
 * dropped は、強調を落とした所があるか（内容が失われる）。
 */
export function settleInline(nodes: Node[], kind: InlineKind): { content: Node[]; dropped: boolean } {
  const { atoms, dropped } = settle(trimAtoms(atomize(nodes), kind), {});
  return { content: toNodes(atoms), dropped };
}

// ---------------------------------------------------------------------------
// カスタムノード
// ---------------------------------------------------------------------------

function customOutput(n: Node, custom: CustomNodes, format: Format): string {
  const def = Object.prototype.hasOwnProperty.call(custom, n.type) ? custom[n.type] : undefined;
  const ctx = (f: Format): Context => ({
    format: f,
    children: () => {
      const kids = n.content ?? [];
      if (f === "html") return kids.map((c) => html(c, custom)).join(def?.inline ? "" : "\n");
      return def?.inline ? inlineMarkdown(kids, custom, "inline") : blocksMarkdown(kids, custom);
    },
  });
  if (!def) {
    // 変換関数のないノード（デプロイの検査で止めるので、ふつうは来ない）は、テキストだけを出す
    const plain = plainText(n);
    return format === "html" ? escapeHtml(plain) : escapeMarkdown(plain);
  }
  if (format === "markdown") return str(def.toMarkdown(n, ctx("markdown")));
  if (def.toHtml) return str(def.toHtml(n, ctx("html")));
  // HTMLへの変換関数がなければ、Markdownへの変換の結果をエスケープして囲む
  const tag = def.inline ? "span" : "div";
  return `<${tag} data-node="${escapeHtml(n.type)}">${escapeHtml(str(def.toMarkdown(n, ctx("markdown"))))}</${tag}>`;
}

/** ノードの中のテキストを、そのまま抜き出す（カスタムノードの変換関数の雛形と同じ考え方）。 */
export function plainText(n: Node): string {
  if (typeof n.text === "string") return n.text;
  return (n.content ?? []).map(plainText).join(n.type === "doc" ? "\n\n" : "");
}

/** 本文を変換する。 */
export function convert(doc: Node, format: Format, custom: CustomNodes = {}): string {
  return format === "html" ? html(doc, custom) : markdown(doc, custom);
}

/** サーバーの組み込みJSの入口: 本文のフィールドごとに、Markdown と HTML を作る。 */
export function renderFields(docs: Record<string, Node>, custom: CustomNodes = {}): Record<string, { markdown: string; html: string }> {
  const out: Record<string, { markdown: string; html: string }> = {};
  for (const [name, doc] of Object.entries(docs)) {
    out[name] = { markdown: convert(doc, "markdown", custom), html: convert(doc, "html", custom) };
  }
  return out;
}
