// 公開の確認（publish-check）の、サーバーが返す場所と問題の読み取り（server/src/content/publishing.rs の problems・missing_alt と同じ形）。
// 言葉にするのは画面（PublishDialog.vue）。
import type { ContentType, Field } from "~/utils/content";

/** フィールドの場所。グループの中のフィールドは、`group` と何件目か（1から）を持つ。 */
export interface FieldPlace {
  field: Pick<Field, "name" | "label">;
  group?: { field: Pick<Field, "name" | "label">; item: number };
}

/** `fields.<名前>…`、`fields.<グループ>[<件>].<中の名前>…` を読む。`rest` は、そのフィールドの中の場所（本文のノードなど）。 */
export function parseFieldPath(path: string, type: ContentType | undefined): { place: FieldPlace; rest: string } | null {
  const m = /^fields\.([^.[]+)(?:\[(\d+)\](?:\.([^.[]+))?)?(.*)$/.exec(path);
  if (!m?.[1]) return null;
  const [, name, index, inner, rest = ""] = m;
  const outer = type?.fields.find((f) => f.name === name);
  const field = outer ?? { name };
  if (index === undefined || inner === undefined) return { place: { field }, rest };
  return {
    place: { field: outer?.fields?.find((f) => f.name === inner) ?? { name: inner }, group: { field, item: Number(index) + 1 } },
    rest,
  };
}

export type PublishProblem =
  /** 公開に必須のフィールドが空。 */
  | { kind: "required"; place: FieldPlace }
  /** 値がスキーマに合わない（`detail` はサーバーの文）。 */
  | { kind: "invalid"; place: FieldPlace; detail: string }
  | { kind: "parentCycle" }
  | { kind: "parentTooDeep" }
  /** 公開前のフックが断った理由（テンプレートの開発者が書いた文）。 */
  | { kind: "hookReason"; reason: string }
  | { kind: "hookFailed"; detail: string }
  | { kind: "bodyFailed"; detail: string }
  | { kind: "urlFailed"; detail: string }
  | { kind: "other"; text: string };

/** 公開を止める問題の文を読む。知らない形は `other` で、サーバーの文のまま出す。 */
export function parseProblem(text: string, type: ContentType | undefined): PublishProblem {
  const other: PublishProblem = { kind: "other", text };
  const at = text.indexOf(": ");
  if (at < 0) return other;
  const head = text.slice(0, at);
  const detail = text.slice(at + 2);
  const inParentheses = /\((.*)\)$/s.exec(detail)?.[1];
  switch (head) {
    case "reference":
      if (detail === "following the parents leads back to this entry") return { kind: "parentCycle" };
      return detail.startsWith("this entry or an entry under it would have more than") ? { kind: "parentTooDeep" } : other;
    case "hook":
      return inParentheses !== undefined && detail.startsWith("the beforePublish hook failed (")
        ? { kind: "hookFailed", detail: inParentheses }
        : { kind: "hookReason", reason: detail };
    case "body":
      return { kind: "bodyFailed", detail: inParentheses ?? detail };
    case "url":
      return { kind: "urlFailed", detail: inParentheses ?? detail };
  }
  const place = parseFieldPath(head, type)?.place;
  if (!place) return other;
  return detail === "required to publish" ? { kind: "required", place } : { kind: "invalid", place, detail };
}

/** 本文（`doc`）の中の `path`（`.content[2].content[0]`）の画像が、本文の何番目の画像か（1から）。画像が見つからなければ null。 */
export function imageNumber(doc: unknown, path: string): number | null {
  let count = 0;
  const walk = (v: unknown, at: string): number | null => {
    if (!v || typeof v !== "object") return null;
    const node = v as { type?: unknown; content?: unknown };
    if (node.type === "image") {
      count += 1;
      if (at === path) return count;
    }
    if (!Array.isArray(node.content)) return null;
    for (const [i, child] of node.content.entries()) {
      const found = walk(child, `${at}.content[${i}]`);
      if (found !== null) return found;
    }
    return null;
  };
  return walk(doc, "");
}
