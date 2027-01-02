import { createServer, get } from "node:http";
import type { AddressInfo } from "node:net";

import { createApp, createRouter, toNodeListener, toWebHandler } from "h3";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { queryVisitor } from "../src/runtime/server/search-core.ts";

const query = vi.hoisted(() => ({ perMinute: 2, ipHeader: "x-real-ip" }));
vi.mock("nitropack/runtime", () => ({
  useRuntimeConfig: () => ({ yomi: { url: "https://cms.example", workspaceId: "w", readKey: "read", query } }),
}));
vi.mock("#yomi/queries", () => ({ default: { posts: "q-posts" } }));

describe("queryVisitor", () => {
  it("ヘッダーを設定していなければ数えない", () => {
    expect(queryVisitor({ "x-real-ip": "203.0.113.1" }, "10.0.0.1", "")).toBeNull();
  });

  it("設定したヘッダーの訪問者を数え、なければ接続元を数える", () => {
    expect(queryVisitor({ "x-real-ip": "203.0.113.1" }, "10.0.0.1", "X-Real-IP")).toBe("203.0.113.1");
    expect(queryVisitor({}, "10.0.0.1", "x-real-ip")).toBe("10.0.0.1");
  });

  it("接続元のない、サーバーの中からの呼び出しは、引き継いだヘッダーがあっても数えない", () => {
    expect(queryVisitor({ "x-real-ip": "203.0.113.1" }, undefined, "x-real-ip")).toBeNull();
  });
});

describe("クエリのルート", () => {
  const cms = vi.fn(async () => Response.json({ data: { posts: [] } }));

  beforeEach(() => {
    vi.resetModules();
    cms.mockClear();
    vi.stubGlobal("fetch", cms);
    query.ipHeader = "x-real-ip";
  });
  afterEach(() => vi.unstubAllGlobals());

  async function site() {
    const { default: handler } = await import("../src/runtime/server/query.ts");
    return createApp().use(createRouter().get("/_yomi/q/:name", handler));
  }

  /** 本物の接続で受けるサーバーを立て、`x-real-ip` を変えて呼ぶ関数を渡す。 */
  async function listening(use: (get: (ip: string) => Promise<number>) => Promise<void>) {
    const server = createServer(toNodeListener(await site()));
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const { port } = server.address() as AddressInfo;
    try {
      await use(
        (ip) =>
          new Promise((resolve, reject) => {
            get({ host: "127.0.0.1", port, path: "/_yomi/q/posts", headers: { "x-real-ip": ip } }, (res) => {
              res.resume();
              resolve(res.statusCode ?? 0);
            }).on("error", reject);
          }),
      );
    } finally {
      await new Promise((resolve) => server.close(resolve));
    }
  }

  it("訪問者ごとに上限まで通し、超えたら 429 で CMS を呼ばない", async () => {
    await listening(async (request) => {
      const statuses = [];
      for (const ip of ["203.0.113.1", "203.0.113.1", "203.0.113.1", "203.0.113.2"]) statuses.push(await request(ip));
      expect(statuses).toEqual([200, 200, 429, 200]);
    });
    expect(cms).toHaveBeenCalledTimes(3);
  });

  it("ヘッダーを設定していなければ制限しない", async () => {
    query.ipHeader = "";
    await listening(async (request) => {
      for (let i = 0; i < 5; i++) expect(await request("203.0.113.1")).toBe(200);
    });
  });

  it("接続を通らない、サーバーの中からの呼び出しは制限しない", async () => {
    const handle = toWebHandler(await site());
    for (let i = 0; i < 5; i++) {
      const res = await handle(new Request("https://site.example/_yomi/q/posts", { headers: { "x-real-ip": "203.0.113.1" } }));
      expect(res.status).toBe(200);
    }
  });
});
