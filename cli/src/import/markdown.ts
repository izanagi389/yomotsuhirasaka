// 取り込む Markdown の本文を、Tiptap の構造化JSONに変換する。
//
// - 変換そのものは、サーバーの MCP と共通の `@yomotsuhirasaka/converter/from-markdown`。ここでは、独自部品の印
//   （`components.ts`）の読み替えと、問題と警告にファイル名と行番号を付けることだけを行う。
// - 画像の mediaId は、アップロードの後に埋める（ここでは元のパスを覚えておく）。

import type { Node as BodyNode } from "@yomotsuhirasaka/converter";
import { type BodyRules, type ImageRef, type Marker, type Note, parseMarkdown } from "@yomotsuhirasaka/converter/from-markdown";

import { MARKER, type Component } from "./components.js";

export type { BodyRules, ImageRef };
export type TiptapNode = BodyNode;

export interface Converted {
  doc: TiptapNode;
  images: ImageRef[];
  problems: string[];
  warnings: string[];
}

export function convert(
  file: string,
  text: string,
  lineOf: number[],
  components: Component[],
  componentMap: Record<string, string>,
  rules: BodyRules,
): Converted {
  const marker = (html: string): Marker | undefined => {
    const m = MARKER.exec(html);
    if (!m) return undefined;
    const index = Number(m[2]);
    if (m[1] === "end") return { kind: "close", index };
    const c = components[index]!;
    return { kind: "open", index, line: c.line, type: componentMap[c.name], attrs: c.attrs };
  };
  const parsed = parseMarkdown(text, { rules, lineOf, marker });
  const locate = (n: Note) => `${file}${n.line === null ? "" : `:${n.line}`}: ${n.message}`;
  return { doc: parsed.doc, images: parsed.images, problems: parsed.problems.map(locate), warnings: parsed.warnings.map(locate) };
}
