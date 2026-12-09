// 組織の上限の約束: INV-ORG-07（M5、10-llm-and-budget.md「組織の上限」）
//
// サーバー管理者は、組織ごとに、3つの予算（訪問者向けの回答・編集者向けの支援・埋め込みの作成）それぞれの
// トークン数の月ごとの合計の上限を決める。組織の合計が上限に達したら、ワークスペースの予算が残っていても、
// その組織のワークスペースではLLMと埋め込みを呼ばない（尽きたときの扱いは、ワークスペースの予算と同じ）。
// - 擬似LLMの記録はAPIキーごとなので、専用のキーで、他のテストと共有しない新しいインスタンスを起動する（createAnswerWorld）。
// - ワークスペースの予算の天井は十分に大きくし、組織の上限で止まることを確かめる。
// - 埋め込みは、組織の2つのワークスペースで同時に公開し、合計が組織の上限を超えないことを確かめる。
// - 対照: 組織の上限の範囲では呼ばれること、上限のない組織のワークスペースでは回答が返ること。

import { randomUUID } from "node:crypto";
import { expect } from "vitest";
import { inv } from "./support/inv.js";
import type { HttpResponse } from "./support/http.js";
import { doc, paragraph } from "./support/body.js";
import { chatRequests, embeddingInputs, mockLlm, mockUsageTokens } from "./support/mock-llm.js";
import { createAnswerWorld, marker, sleep, type AnswerWorkspace, type AnswerWorld } from "./support/world.js";

/** 組織の埋め込みの上限（トークン数）。1回の公開の量より大きく、まとめて公開する量よりずっと小さくする。 */
const EMBEDDING_CAP = 300;
/** まとめて公開する記事の数（2つのワークスペースの合計）と、1件の本文の文字数。 */
const BURST = 12;
const BODY_CHARS = 120;

/** 指定した文字数の本文（記事ごとに違う文にする）。 */
function filler(chars: number): string {
  const unit = `組織の上限を確かめる本文 ${randomUUID().slice(0, 8)}。`;
  return unit.repeat(Math.ceil(chars / unit.length)).slice(0, chars);
}

async function publish(w: AnswerWorld, ws: AnswerWorkspace, text: string): Promise<string> {
  const { id } = await w.yomi.createEntry(ws.editorSession, ws.id, { title: marker("org07"), body: doc(paragraph(text)) });
  await w.yomi.publishEntry(ws.editorSession, ws.id, id);
  return id;
}

/** 記事を公開し、検索に出る（埋め込みができる）まで待つ。 */
async function publishSearchable(w: AnswerWorld, ws: AnswerWorkspace, word: string, text: string): Promise<void> {
  const id = await publish(w, ws, text);
  const deadline = Date.now() + 120_000;
  for (;;) {
    const r = await w.yomi.search(ws.id, ws.readKey.secret, ws.searchQuery, { text: word, first: 50 });
    if (r.hits.some((h) => h.entryId === id)) return;
    if (Date.now() > deadline) throw new Error(`公開した記事が検索に出ない（埋め込みができない）: ${id}`);
    await sleep(1);
  }
}

const askRaw = (w: AnswerWorld, ws: AnswerWorkspace, question: string): Promise<HttpResponse> =>
  w.yomi.answerRaw(ws.id, ws.answerKey.secret, ws.answerQuery, { question });

inv(
  "inv_org_07",
  "組織のLLMと埋め込みのトークン数の合計が上限に達したら、ワークスペースの予算が残っていても、その組織のワークスペースではLLMと埋め込みのAPIが呼ばれない",
  async () => {
    const w = await createAnswerWorld();
    const { yomi, llmKey } = w;
    try {
      const sa = await yomi.login(w.serverAdmin);
      await yomi.reauthenticate(sa, w.serverAdmin);

      // --- 1. 埋め込み: 組織の2つのワークスペースの合計が、組織の上限を超えない ---
      const embeddingOrg = await yomi.createOrganization(sa, `inv-org07-emb-${randomUUID().slice(0, 8)}`, {
        caps: { embeddingTokensPerMonth: EMBEDDING_CAP },
      });
      const e1 = await w.workspace("org07-emb-1", { organizationId: embeddingOrg.id });
      const e2 = await w.workspace("org07-emb-2", { organizationId: embeddingOrg.id });
      await mockLlm.clearRequests(llmKey);
      // 対照: 組織の上限の範囲では呼ばれる
      await publish(w, e1, filler(40));
      await mockLlm.waitForRequests(llmKey, (r) => embeddingInputs(r).length > 0);
      await Promise.all(Array.from({ length: BURST }, (_, i) => publish(w, i % 2 === 0 ? e1 : e2, filler(BODY_CHARS))));
      const sent = embeddingInputs(await mockLlm.waitUntilQuiet(llmKey));
      expect(mockUsageTokens(sent), "組織の埋め込みの上限を超えて、埋め込みAPIが呼ばれた").toBeLessThanOrEqual(EMBEDDING_CAP);

      // --- 2. 回答: 組織の上限（1トークン）に達していれば、ワークスペースの予算が残っていても LLM は呼ばれない ---
      const answerOrg = await yomi.createOrganization(sa, `inv-org07-ans-${randomUUID().slice(0, 8)}`, { caps: { answerTokensPerMonth: 1 } });
      const freeOrg = await yomi.createOrganization(sa, `inv-org07-free-${randomUUID().slice(0, 8)}`);
      const capped = await w.workspace("org07-capped", { organizationId: answerOrg.id });
      const free = await w.workspace("org07-free", { organizationId: freeOrg.id });
      const word = marker("orgseven").replace(/\d/g, (d) => "ghijklmnop"[Number(d)]!);
      const text = `${word} は、組織の回答の上限を確かめるための記事です。`;
      await publishSearchable(w, capped, word, text);
      await publishSearchable(w, free, word, text);
      const question = `${word} とは何ですか`;

      await mockLlm.clearRequests(llmKey);
      const res = await askRaw(w, capped, question);
      expect(yomi.answerErrors(res).map((e) => e.code), "組織の上限に達したのに、予算切れのエラーコードが返らない").toContain("ANSWER_BUDGET_EXHAUSTED");
      expect(yomi.parseAnswer(res), "組織の上限に達したのに回答が返った").toBeNull();
      expect(chatRequests(await mockLlm.requests(llmKey)), "組織の上限に達しているのに、LLMが呼ばれた").toEqual([]);

      // 対照: 上限のない組織のワークスペースでは、LLMが呼ばれて回答が返る
      const answered = yomi.parseAnswer(await askRaw(w, free, question));
      expect(answered?.status, "上限のない組織のワークスペースで回答が返らない").toBe("answered");
      expect(chatRequests(await mockLlm.requests(llmKey)).length, "上限のない組織なのに、LLMが呼ばれない").toBeGreaterThan(0);
    } finally {
      await w.stop();
    }
  },
  600_000,
);
