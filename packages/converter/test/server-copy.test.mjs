// サーバーに同梱する変換器のファイルが、ビルドしたものと同じか（JSで書く: 型の検査で Node の型を要らなくするため）。
// 違っていたら `npm run sync:server -w @yomotsuhirasaka/converter` を実行する。
import { readFileSync } from "node:fs";
import { expect, test } from "vitest";

import { serverFiles } from "../scripts/server-files.mjs";

test("the server's copies of the converter are up to date", async () => {
  for (const { path, text } of await serverFiles()) {
    // 長い差分を出さない
    const same = readFileSync(path, "utf8") === text;
    expect(same, `${path.pathname} is outdated: run \`npm run sync:server -w @yomotsuhirasaka/converter\``).toBe(true);
  }
});
