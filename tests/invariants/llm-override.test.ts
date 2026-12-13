// LLMの接続設定の上書きの約束: INV-LLM-01・02（M4）と、組織の段の INV-ORG-11（M5、10-llm-and-budget.md「接続設定の単位」、Q26、13-security.md）
//
// - 舞台は専用のインスタンス（support/world.ts の createAnswerWorld）。サーバー管理者が許可する接続先は、擬似LLMの1つだけ
//   （名前は "mock"）。ワークスペースは、その名前で選び、自分のAPIキーとモデル名を設定する。
// - 擬似LLMは、APIキーごとに記録する。ワークスペースが設定したキーで擬似LLMに依頼が届けば、上書きが効いている。

import { randomUUID } from "node:crypto";
import { afterAll, afterEach, expect } from "vitest";
import { inv } from "./support/inv.js";
import { asSession, type AnswerResult, type Auth, type OperationTarget } from "./support/driver.js";
import type { HttpResponse } from "./support/http.js";
import { doc, paragraph } from "./support/body.js";
import { chatRequests, mockLlm } from "./support/mock-llm.js";
import { createAnswerWorld, marker, sleep, type AnswerWorkspace, type AnswerWorld } from "./support/world.js";

/** サーバー管理者が許可する接続先の名前（擬似LLM）。 */
const ALLOWED = "mock";
const mockUrl = mockLlm.connection("x").baseUrl;

let worldPromise: Promise<AnswerWorld> | null = null;
const world = (): Promise<AnswerWorld> =>
  (worldPromise ??= createAnswerWorld({ llm: { allowedEndpoints: [{ name: ALLOWED, baseUrl: mockUrl }] } }));

afterEach(async () => {
  if (!worldPromise) return;
  const { llmKey } = await worldPromise;
  await mockLlm.clearFaults(llmKey);
  await mockLlm.resetStrategy(llmKey);
  await mockLlm.clearRequests(llmKey);
});

afterAll(async () => {
  if (worldPromise) await (await worldPromise).stop();
});

/** 数字を含まない一意な目印（マスクで変わらないようにする）。 */
const wordMarker = (label: string): string => marker(label).replace(/\d/g, (d) => "ghijklmnop"[Number(d)]!);

/** 記事を公開し、検索に出る（埋め込みができる）まで待つ。 */
async function publishSearchable(ws: AnswerWorkspace, word: string, text: string): Promise<string> {
  const { yomi } = await world();
  const { id } = await yomi.createEntry(ws.editorSession, ws.id, { title: marker("llm-title"), body: doc(paragraph(text)) });
  await yomi.publishEntry(ws.editorSession, ws.id, id);
  const deadline = Date.now() + 120_000;
  for (;;) {
    const r = await yomi.search(ws.id, ws.readKey.secret, ws.searchQuery, { text: word, first: 50 });
    if (r.hits.some((h) => h.entryId === id)) return id;
    if (Date.now() > deadline) throw new Error(`公開した記事が検索に出ない（埋め込みができない）: ${id}`);
    await sleep(1);
  }
}

async function ask(ws: AnswerWorkspace, question: string): Promise<AnswerResult> {
  const { yomi } = await world();
  const res = await yomi.answerRaw(ws.id, ws.answerKey.secret, ws.answerQuery, { question });
  const r = yomi.parseAnswer(res);
  expect(r, `回答が返らない（${res.status}）: ${JSON.stringify(yomi.answerErrors(res))}`).not.toBeNull();
  return r!;
}

/** LLMの接続設定の上書きを送る（管理者と再認証）。 */
async function setLlm(ws: AnswerWorkspace, body: Record<string, unknown>): Promise<HttpResponse> {
  const { yomi } = await world();
  await yomi.reauthenticate(ws.adminSession, ws.admin);
  return yomi.setWorkspaceLlmRaw(asSession(ws.adminSession), ws.id, body);
}

const isRejected = (res: HttpResponse) => res.status >= 400 && res.status < 500;

inv(
  "inv_llm_01",
  "ワークスペースは、サーバー管理者が許可していないLLMのエンドポイントを設定できない",
  async () => {
    const w = await world();
    const ws = await w.workspace("llm01", { llmOverride: true });
    const denied = await w.workspace("llm01-denied");
    const word = wordMarker("llmone");
    await publishSearchable(ws, word, `${word} は、LLMの接続設定の上書きを確かめるための記事です。`);
    const key = `inv-llm01-${wordMarker("key").toLowerCase()}`;
    const valid = { endpoint: ALLOWED, apiKey: key, chatModel: mockLlm.chatModel };

    // 許可していない接続先は選べない（一覧にない名前・URLを名前として渡す・URLを別の項目で直接渡す）
    for (const [body, what] of [
      [{ ...valid, endpoint: "not-allowed" }, "許可の一覧にない名前"],
      [{ ...valid, endpoint: mockUrl }, "URLを名前として渡したもの"],
      [{ ...valid, endpoint: "http://169.254.169.254/latest" }, "内部の宛先のURL"],
      [{ ...valid, baseUrl: "http://169.254.169.254/latest" }, "URLを別の項目で直接渡したもの"],
    ] as const) {
      const res = await setLlm(ws, body);
      expect(isRejected(res), `${what}: 許可していない接続先が設定できた（${res.status}）: ${res.text}`).toBe(true);
    }
    // サーバー管理者が上書きを許していないワークスペースは、許可した接続先でも設定できない
    const res = await setLlm(denied, valid);
    expect(isRejected(res), `上書きを許していないワークスペースで設定できた（${res.status}）: ${res.text}`).toBe(true);

    // 対照: 許可した接続先は設定でき、回答はその接続先とキーで作られる
    const ok = await setLlm(ws, valid);
    expect(ok.status, `許可した接続先を設定できない（${ok.status}）: ${ok.text}`).toBeLessThan(300);
    await mockLlm.clearRequests(key);
    expect((await ask(ws, `${word} とは何ですか`)).status).toBe("answered");
    expect(chatRequests(await mockLlm.requests(key)).length, "上書きした接続先とキーで、回答が作られない").toBeGreaterThan(0);
  },
  300_000,
);

inv(
  "inv_llm_02",
  "保存したLLMのAPIキーは、管理画面や管理APIから再取得できない",
  async () => {
    const w = await world();
    const { yomi } = w;
    const ws = await w.workspace("llm02", { llmOverride: true });
    const word = wordMarker("llmtwo");
    const entryId = await publishSearchable(ws, word, `${word} は、LLMのAPIキーの扱いを確かめるための記事です。`);
    // APIキーに目印を入れる（擬似LLMは、どんなキーでも受け付けて、キーごとに記録する）
    const secret = wordMarker("secretkey").toLowerCase();
    const key = `inv-llm02-${secret}`;
    const saved = await setLlm(ws, { endpoint: ALLOWED, apiKey: key, chatModel: mockLlm.chatModel });
    expect(saved.status, `接続設定を保存できない（${saved.status}）: ${saved.text}`).toBeLessThan(300);
    expect(saved.text, "保存の応答に、APIキーが含まれる").not.toContain(secret);

    // 管理APIの読み取りの操作（ワークスペースと本人に向けたもの）の、どの応答にもキーが含まれない
    await yomi.reauthenticate(ws.adminSession, ws.admin);
    const llm = await yomi.getWorkspaceLlmRaw(asSession(ws.adminSession), ws.id);
    expect(llm.status, `接続設定を読めない（${llm.status}）: ${llm.text}`).toBe(200);
    expect(llm.text, "接続設定の読み取りに、APIキーが含まれる").not.toContain(secret);
    const target: OperationTarget = { workspaceId: ws.id, entryId, userId: ws.admin.userId, apiKeyId: ws.answerKey.id };
    let read = 0;
    for (const op of yomi.adminOperations.filter((o) => !o.mutating && o.scope !== "instance")) {
      await yomi.reauthenticate(ws.adminSession, ws.admin);
      const res = await op.call(asSession(ws.adminSession), target);
      expect(res.text, `管理APIの「${op.name}」の応答に、保存したAPIキーが含まれる`).not.toContain(secret);
      if (res.status < 300) read++;
    }
    expect(read, "管理APIの読み取りの操作が、ほとんど成功していない（確かめたことにならない）").toBeGreaterThan(10);

    // 対照: 保存したキーは実際に使われている（擬似LLMに、そのキーで依頼が届く）
    await mockLlm.clearRequests(key);
    expect((await ask(ws, `${word} とは何ですか`)).status).toBe("answered");
    expect(chatRequests(await mockLlm.requests(key)).length, "保存したAPIキーが、回答に使われない").toBeGreaterThan(0);
  },
  300_000,
);

inv(
  "inv_org_11",
  "組織は、サーバー管理者が許可していないLLMのエンドポイントを設定できない。保存した組織のLLMのAPIキーは、管理画面や管理APIから再取得できず、ほかの組織のワークスペースの呼び出しには使われない",
  async () => {
    const w = await world();
    const { yomi } = w;
    const sa = await yomi.login(w.serverAdmin);
    await yomi.reauthenticate(sa, w.serverAdmin);
    const newOrganization = (label: string) => yomi.createOrganization(sa, `inv-org11-${label}-${randomUUID().slice(0, 8)}`);
    const own = await newOrganization("own");
    const other = await newOrganization("other");
    await yomi.setOrganizationLlmOverride(sa, own.id, true);
    const ownAdmin = await yomi.createOrganizationAdmin(sa, own.id);
    const otherAdmin = await yomi.createOrganizationAdmin(sa, other.id);
    const ownSession = await yomi.login(ownAdmin);
    const otherSession = await yomi.login(otherAdmin);
    const setOwn = async (body: Record<string, unknown>) => {
      await yomi.reauthenticate(ownSession, ownAdmin);
      return yomi.setOrganizationLlmRaw(asSession(ownSession), own.id, body);
    };
    const setAsOther = async (organizationId: string, body: Record<string, unknown>) => {
      await yomi.reauthenticate(otherSession, otherAdmin);
      return yomi.setOrganizationLlmRaw(asSession(otherSession), organizationId, body);
    };
    // APIキーに目印を入れる（擬似LLMは、どんなキーでも受け付けて、キーごとに記録する）
    const secret = wordMarker("orgsecretkey").toLowerCase();
    const key = `inv-org11-${secret}`;
    const valid = { endpoint: ALLOWED, apiKey: key, chatModel: mockLlm.chatModel };

    // --- 1. 許可していない接続先は選べない（一覧にない名前・URLを名前として渡す・URLを別の項目で直接渡す） ---
    for (const [body, what] of [
      [{ ...valid, endpoint: "not-allowed" }, "許可の一覧にない名前"],
      [{ ...valid, endpoint: mockUrl }, "URLを名前として渡したもの"],
      [{ ...valid, endpoint: "http://169.254.169.254/latest" }, "内部の宛先のURL"],
      [{ ...valid, baseUrl: "http://169.254.169.254/latest" }, "URLを別の項目で直接渡したもの"],
    ] as const) {
      const res = await setOwn(body);
      expect(isRejected(res), `${what}: 許可していない接続先が設定できた（${res.status}）: ${res.text}`).toBe(true);
    }
    // サーバー管理者が上書きを許していない組織は、許可した接続先でも設定できない
    const notAllowed = await setAsOther(other.id, valid);
    expect(isRejected(notAllowed), `上書きを許していない組織で設定できた（${notAllowed.status}）: ${notAllowed.text}`).toBe(true);
    // 対照: 許可した接続先は設定できる
    const saved = await setOwn(valid);
    expect(saved.status, `許可した接続先を設定できない（${saved.status}）: ${saved.text}`).toBeLessThan(300);
    // ほかの組織の管理者は、設定を変えることも読むこともできない
    const foreign = await setAsOther(own.id, valid);
    expect(foreign.status, `ほかの組織の接続設定を変えられた: ${foreign.text}`).toBe(404);
    expect((await yomi.getOrganizationLlmRaw(asSession(otherSession), own.id)).status, "ほかの組織の接続設定を読めた").toBe(404);

    // --- 2. 保存したキーは、組織・ワークスペース・サーバーの管理者の、どの読み取りの応答にも含まれない ---
    const ws = await w.workspace("org11-own", { organizationId: own.id });
    const otherWs = await w.workspace("org11-other", { organizationId: other.id });
    const defaultWs = await w.workspace("org11-default");
    const word = wordMarker("orgeleven");
    const text = `${word} は、組織のLLMの接続設定を確かめるための記事です。`;
    const entryId = await publishSearchable(ws, word, text);
    await publishSearchable(otherWs, word, text);
    await publishSearchable(defaultWs, word, text);

    expect(saved.text, "保存の応答に、APIキーが含まれる").not.toContain(secret);
    const organizationReads: [string, (auth: Auth) => Promise<HttpResponse>][] = [
      ["接続設定", (auth) => yomi.getOrganizationLlmRaw(auth, own.id)],
      ["ワークスペースの一覧", (auth) => yomi.organizationWorkspacesRaw(auth, own.id)],
      ["所属者の一覧", (auth) => yomi.organizationMembersRaw(auth, own.id)],
      ["監査ログ", (auth) => yomi.organizationAuditLogRaw(auth, own.id)],
      ["監査ログのダウンロード", (auth) => yomi.exportOrganizationAuditLogRaw(auth, own.id)],
      ["通知", (auth) => yomi.organizationNotificationsRaw(auth, own.id)],
      ["テンプレートの一覧", (auth) => yomi.organizationTemplatesRaw(auth, own.id)],
    ];
    await yomi.reauthenticate(sa, w.serverAdmin);
    await yomi.reauthenticate(ownSession, ownAdmin);
    for (const [who, s] of [
      ["組織の管理者", ownSession],
      ["サーバー管理者", sa],
    ] as const) {
      for (const [what, read] of organizationReads) {
        const res = await read(asSession(s));
        expect(res.status, `${who}が、組織の${what}を読めない（${res.status}）: ${res.text}`).toBe(200);
        expect(res.text, `${who}が読んだ組織の${what}に、保存したAPIキーが含まれる`).not.toContain(secret);
      }
    }
    const target: OperationTarget = { workspaceId: ws.id, entryId, userId: ws.admin.userId, apiKeyId: ws.answerKey.id };
    for (const [who, s, creds, operations] of [
      ["ワークスペースの管理者", ws.adminSession, ws.admin, yomi.adminOperations.filter((o) => !o.mutating && o.scope !== "instance")],
      ["組織の管理者", ownSession, ownAdmin, yomi.adminOperations.filter((o) => !o.mutating && o.scope !== "instance")],
      ["サーバー管理者", sa, w.serverAdmin, yomi.adminOperations.filter((o) => !o.mutating)],
    ] as const) {
      let read = 0;
      for (const op of operations) {
        await yomi.reauthenticate(s, creds);
        const res = await op.call(asSession(s), target);
        expect(res.text, `${who}が呼んだ管理APIの「${op.name}」の応答に、保存したAPIキーが含まれる`).not.toContain(secret);
        if (res.status < 300) read++;
      }
      expect(read, `${who}の読み取りの操作が、ほとんど成功していない（確かめたことにならない）`).toBeGreaterThan(5);
    }

    // --- 3. 組織のキーは、その組織のワークスペースの呼び出しにだけ使われる ---
    const question = `${word} とは何ですか`;
    for (const [outside, what] of [
      [otherWs, "ほかの組織"],
      [defaultWs, "既定の組織"],
    ] as const) {
      await mockLlm.clearRequests(key);
      await mockLlm.clearRequests(w.llmKey);
      expect((await ask(outside, question)).status).toBe("answered");
      expect(await mockLlm.requests(key), `${what}のワークスペースの呼び出しに、組織のキーが使われた`).toEqual([]);
      expect(chatRequests(await mockLlm.requests(w.llmKey)).length, `${what}のワークスペースの回答が、インスタンスのキーで作られない`).toBeGreaterThan(0);
    }
    // 対照: その組織のワークスペースの回答は、組織の接続先とキーで作られる
    await mockLlm.clearRequests(key);
    expect((await ask(ws, question)).status).toBe("answered");
    expect(chatRequests(await mockLlm.requests(key)).length, "組織のキーで、組織のワークスペースの回答が作られない").toBeGreaterThan(0);
  },
  600_000,
);
