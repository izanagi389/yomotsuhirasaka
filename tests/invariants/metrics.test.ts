// メトリクスの約束: INV-MET-01（01-architecture.md「実行構成」、13-security.md「メトリクス」）
//
// 擬似LLMにつないだ専用のインスタンスを、メトリクスを有効にして起動する。記事の本文・質問文・秘密の値が通る操作を
// 一通り行った後で、メトリクスにそれらが含まれないことと、公開するポートからメトリクスが返らないことを確かめる。

import { expect } from "vitest";
import { inv } from "./support/inv.js";
import { driver } from "./support/driver.js";
import { expectSuccess, expectTextNotLeaked } from "./support/assert.js";
import { simpleBody } from "./support/body.js";
import { toHttpResponse } from "./support/http.js";
import { createAnswerWorld, marker } from "./support/world.js";

inv("inv_met_01", "メトリクスは管理用のポートからだけ返り、配信APIと管理APIのポートからは返らない。メトリクスには記事の本文、質問文、秘密の値が含まれない", async () => {
  const w = await createAnswerWorld({ metrics: true });
  try {
    const { yomi } = w;
    const ws = await w.workspace("met01");
    // 記事の本文（管理APIで保存して公開し、配信APIで読む）
    const bodyMarker = marker("met01-body");
    const entry = await yomi.createEntry(ws.editorSession, ws.id, { title: marker("met01-title"), body: simpleBody(`本文 ${bodyMarker}`) });
    await yomi.publishEntry(ws.editorSession, ws.id, entry.id);
    await yomi.search(ws.id, ws.readKey.secret, ws.searchQuery, { text: bodyMarker });
    // 質問文（回答の成否は問わない）
    const questionMarker = marker("met01-question");
    await yomi.answerRaw(ws.id, ws.answerKey.secret, ws.answerQuery, { question: `質問 ${questionMarker}` });
    // 秘密の値の通る失敗（間違ったキー、間違ったパスワード）も、数えられる側に入れる
    const wrongKey = marker("met01-wrong-key");
    await yomi.deliveryRaw(ws.id, wrongKey, ws.searchQuery);
    const wrongPassword = marker("met01-wrong-password");
    await yomi.loginRaw({ ...ws.editor, password: wrongPassword });

    // 管理用のポートからは返る
    const scraped = await driver.metrics.scrape(w.server);
    expectSuccess(scraped, "管理用のポートのメトリクス");
    const names = driver.metrics.sampleNames(scraped.text);
    expect(names.length, "管理用のポートの応答にメトリクスがない").toBeGreaterThan(0);

    const secrets: [string, string][] = [
      [bodyMarker, "記事の本文"],
      [questionMarker, "質問文"],
      [ws.readKey.secret, "配信APIのキー"],
      [ws.answerKey.secret, "回答APIのキー"],
      [wrongKey, "間違ったキー"],
      [ws.editor.password, "パスワード"],
      [wrongPassword, "間違ったパスワード"],
      [ws.editor.email, "利用者のメールアドレス"],
      ...[...ws.editorSession.cookies.values()].map((v): [string, string] => [v, "セッションのCookie"]),
      [ws.editorSession.csrfToken, "CSRFトークン"],
    ];
    for (const [value, what] of secrets) expectTextNotLeaked(scraped.text, value, `メトリクスの中の${what}`);

    // 公開するポート（配信APIと管理API）からは返らない
    for (const url of driver.metrics.publicCandidates(yomi.baseUrl)) {
      const res = await toHttpResponse(await fetch(url));
      const leaked = driver.metrics.sampleNames(res.text).filter((n) => names.includes(n));
      expect(leaked, `公開するポートの ${new URL(url).pathname} がメトリクスを返した`).toEqual([]);
    }
  } finally {
    await w.stop();
  }
}, 300_000);
