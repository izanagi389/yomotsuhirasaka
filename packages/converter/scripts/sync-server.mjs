// ビルドした変換器を、サーバーに同梱するファイルに書き出す（サーバーのビルドに Node を要らなくするため、書き出したものはコミットする）。
// 最新かどうかは test/server-copy.test.mjs が確かめる。
import { writeFileSync } from "node:fs";

import { serverFiles } from "./server-files.mjs";

for (const { path, text } of await serverFiles()) {
  writeFileSync(path, text);
  console.log(`wrote ${path.pathname}`);
}
