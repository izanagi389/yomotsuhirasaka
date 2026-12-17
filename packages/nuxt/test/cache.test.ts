import { beforeEach, describe, expect, it } from "vitest";

import { TTL_MS, cached, clearAll } from "../src/runtime/server/cache.ts";

/** 終わらせる時を選べる load。 */
function manual<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((ok, ng) => {
    resolve = ok;
    reject = ng;
  });
  return { load: () => promise, resolve, reject };
}

describe("cached", () => {
  beforeEach(clearAll);

  it("保持する時間のあいだは取り直さない。過ぎたら取り直し、失敗したら古い値を返す", async () => {
    expect(await cached("k", async () => "a", 0)).toBe("a");
    expect(await cached("k", async () => "b", TTL_MS - 1)).toBe("a");
    expect(await cached("k", () => Promise.reject(new Error("x")), TTL_MS)).toBe("a");
    expect(await cached("k", async () => "b", TTL_MS)).toBe("b");
    await expect(cached("none", () => Promise.reject(new Error("x")))).rejects.toThrow("x");
  });

  it("同時に呼ばれても1回だけ取る。失敗は覚えない", async () => {
    let calls = 0;
    const slow = manual<string>();
    const load = () => {
      calls += 1;
      return slow.load();
    };
    const both = [cached("k", load), cached("k", load)];
    slow.reject(new Error("x"));
    for (const r of await Promise.allSettled(both)) expect(r.status).toBe("rejected");
    expect(calls).toBe(1);
    expect(await cached("k", async () => "a")).toBe("a");
  });

  it("取っている途中に消されたら、その結果を残さない。消した後の呼び出しは取り直す", async () => {
    const old = manual<string>();
    const fresh = manual<string>();
    const first = cached("k", old.load);
    clearAll();
    const second = cached("k", fresh.load);
    old.resolve("old");
    expect(await first).toBe("old");
    // 先の取得が終わっても、消した後に始まった取得を共有し続ける
    const third = cached("k", async () => "another");
    fresh.resolve("new");
    expect(await Promise.all([second, third])).toEqual(["new", "new"]);
    expect(await cached("k", async () => "another")).toBe("new");
  });
});
