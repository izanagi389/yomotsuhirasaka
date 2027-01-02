import { createApp, toWebHandler } from "h3";
import { afterEach, describe, expect, it, vi } from "vitest";

import { refusedStatus } from "../src/runtime/server/request-guard.ts";

vi.mock("nitropack/runtime", () => ({
  useRuntimeConfig: () => ({
    yomi: {
      url: "https://cms.example",
      workspaceId: "w",
      readKey: "read",
      answerKey: "answer",
      search: { perMinute: 30, ipHeader: "" },
      answer: { ipHeader: "" },
    },
  }),
}));
vi.mock("#yomi/queries", () => ({ default: { yomiSearch: "q-search", yomiAnswer: "q-answer" } }));

const json = { "content-type": "application/json" };

describe("refusedStatus", () => {
  it("JSON だけを受け付ける（文字コードなどの付け足しと大文字・小文字は問わない）", () => {
    expect(refusedStatus(json)).toBeNull();
    expect(refusedStatus({ "content-type": "Application/JSON; charset=utf-8" })).toBeNull();
    for (const type of [undefined, "", "text/plain", "application/x-www-form-urlencoded", "multipart/form-data; boundary=x", "text/plain; application/json"]) {
      expect(refusedStatus({ "content-type": type })).toBe(415);
    }
  });

  it("ブラウザが同じオリジン以外からと示したら断る。示さなければ通す", () => {
    expect(refusedStatus({ ...json, "sec-fetch-site": "same-origin" })).toBeNull();
    for (const site of ["cross-site", "same-site", "none", ""]) {
      expect(refusedStatus({ ...json, "sec-fetch-site": site })).toBe(403);
    }
  });
});

describe("検索と回答のルート", () => {
  afterEach(() => vi.unstubAllGlobals());

  it.each([
    ["検索", "../src/runtime/server/search.ts", { q: "猫", locale: "ja" }],
    ["回答", "../src/runtime/server/answer.ts", { question: "猫は?", locale: "ja" }],
  ])("%s: 受け付けないリクエストでは CMS を呼ばない", async (name, path, body) => {
    const cms = vi.fn(async () => new Response("{}", { status: 500 }));
    vi.stubGlobal("fetch", cms);
    const { default: handler } = (await import(path)) as { default: Parameters<ReturnType<typeof createApp>["use"]>[0] };
    const site = toWebHandler(createApp().use(handler as never));
    const post = (headers: Record<string, string>) =>
      site(new Request("https://site.example/", { method: "POST", headers, body: JSON.stringify(body) }));

    expect((await post({ "content-type": "text/plain" })).status).toBe(415);
    const refused = await post({ ...json, "sec-fetch-site": "cross-site" });
    expect(refused.status).toBe(403);
    expect(refused.headers.get("cache-control")).toContain("no-store");
    if (name === "回答") expect(await refused.json()).toEqual({ code: "ANSWER_FAILED" });
    expect(cms).not.toHaveBeenCalled();
    await post({ ...json, "sec-fetch-site": "same-origin" });
    expect(cms).toHaveBeenCalledOnce();
  });
});
