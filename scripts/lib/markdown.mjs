// マニュアルの検査（check-manual-links.mjs と check-manual-translation.mjs）で共に使う、Markdown の読み取り。
import { readdirSync, statSync } from "node:fs";
import { join } from "node:path";

export function markdownFiles(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return markdownFiles(path);
    return path.endsWith(".md") ? [path] : [];
  });
}

// 文章の行（コードブロックの外）と、コードブロック（言語・始まりの行・行数）に分ける。行番号は1から。
export function parseMarkdown(source) {
  const prose = [];
  const codeBlocks = [];
  let open = null;
  source.split("\n").forEach((text, index) => {
    const number = index + 1;
    const fence = /^\s*```(.*)$/.exec(text);
    if (fence && open) {
      codeBlocks.push(open);
      open = null;
    } else if (fence) {
      open = { language: fence[1].trim(), number, lines: 0 };
    } else if (open) {
      open.lines += 1;
    } else {
      prose.push({ text, number });
    }
  });
  if (open) codeBlocks.push(open);
  return { prose, codeBlocks };
}

// 見出しの行なら、段（1〜6）と文を返す。
export function parseHeading(text) {
  const heading = /^(#{1,6})\s+(.*)$/.exec(text);
  return heading ? { level: heading[1].length, title: heading[2] } : null;
}
