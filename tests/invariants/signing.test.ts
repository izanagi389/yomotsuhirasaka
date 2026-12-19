// 公開版の署名（改ざんの検知）の約束: INV-SIG-01, INV-SIG-02, INV-SIG-03
// 06-corrections-and-freshness.md「改ざんの検知」
//
// 署名を確かめるのは、テストの本体（node:crypto の Ed25519）。ドライバーは書式を読んで材料を渡すだけ。

import { verify } from "node:crypto";
import { expect } from "vitest";
import { inv } from "./support/inv.js";
import { asSession, driver, type RegisteredQuery, type ServerConfig, type SignedVersion, type SigningKey, type StartedServer, type YomiClient } from "./support/driver.js";
import { expectSuccess } from "./support/assert.js";
import { operationsOf } from "./support/operations.js";
import { simpleBody } from "./support/body.js";
import { disposableTarget, lazyWorld, makeWorkspace, marker, type WorkspaceFixture } from "./support/world.js";

const world = lazyWorld();

/** 署名と鍵のクエリ（ワークスペースごとに登録する）。 */
interface SigningQueries {
  signed: RegisteredQuery;
  keys: RegisteredQuery;
}

async function registerSigningQueries(yomi: YomiClient, ws: WorkspaceFixture): Promise<SigningQueries> {
  return {
    signed: await yomi.registerQuery(ws.id, ws.registerKey.secret, { kind: "byId", fields: ["title", "url"], include: ["signature"] }),
    keys: await yomi.registerQuery(ws.id, ws.registerKey.secret, { kind: "signingKeys" }),
  };
}

/** 配信APIで、公開版の応答と署名を読む。署名がなければ失敗する。 */
async function signedVersion(yomi: YomiClient, ws: WorkspaceFixture, q: SigningQueries, entryId: string): Promise<{ text: string; sig: SignedVersion }> {
  const res = await yomi.deliveryRaw(ws.id, ws.readKey.secret, q.signed, { id: entryId, locale: "ja" });
  expectSuccess(res, "署名を含む公開版の取得");
  const sig = driver.signature.read(res);
  expect(sig, "配信APIが公開版の署名を返さない").not.toBeNull();
  return { text: res.text, sig: sig! };
}

/** 公開されている公開鍵（`/.well-known/` と配信APIの両方）を読む。 */
async function publishedKeys(yomi: YomiClient, ws: WorkspaceFixture, q: SigningQueries): Promise<{ wellKnown: SigningKey[]; delivery: SigningKey[] }> {
  const wellKnown = await yomi.signingKeysRaw(ws.id);
  expectSuccess(wellKnown, "/.well-known/ の公開鍵の一覧");
  const delivery = await yomi.deliveryRaw(ws.id, ws.readKey.secret, q.keys, {});
  expectSuccess(delivery, "配信APIの公開鍵の一覧");
  return { wellKnown: driver.signature.keys(wellKnown), delivery: driver.signature.keys(delivery) };
}

/** 署名が、公開鍵の一覧のどれかで検証できるか。署名の鍵のIDが一覧にないときも false。 */
function verifiedBy(sig: SignedVersion, keys: SigningKey[]): boolean {
  const input = driver.signature.verificationInput(sig, keys);
  return input !== null && verify(null, input.data, input.publicKey, input.signature);
}

async function started(config: ServerConfig): Promise<StartedServer> {
  const server = await driver.startServer(config);
  expect(server.outcome, `サーバーが起動しない:\n${server.output}`).toBe("ready");
  return server;
}

inv("inv_sig_01", "配信APIが返す公開版の署名は、公開されている公開鍵で検証でき、版の内容を変えると検証に失敗する", async () => {
  const { yomi, a } = await world();
  const q = await registerSigningQueries(yomi, a);
  const { text, sig } = await signedVersion(yomi, a, q, a.entryId);
  const keys = await publishedKeys(yomi, a, q);

  // 公開されている公開鍵で検証できる（/.well-known/ と配信APIのどちらの鍵でも）
  expect(verifiedBy(sig, keys.wellKnown), "公開版の署名が、/.well-known/ の公開鍵で検証できない").toBe(true);
  expect(verifiedBy(sig, keys.delivery), "公開版の署名が、配信APIの公開鍵で検証できない").toBe(true);

  // 署名した内容は、配信APIが返した公開版と同じ記事・同じ値
  const content = driver.signature.content(sig);
  expect(content.workspaceId, "署名した内容のワークスペースが違う").toBe(a.id);
  expect(content.entryId, "署名した内容の記事が違う").toBe(a.entryId);
  expect(content.keyId, "署名した内容の鍵のIDが、署名の鍵のIDと違う").toBe(sig.keyId);
  expect(String(content.fields["title"]), "署名した内容のタイトルに、記事の目印がない").toContain(a.secretMarker);
  expect(text, "署名したタイトルが、配信APIの応答にない").toContain(JSON.stringify(content.fields["title"]));

  // 版の内容を変えると、検証に失敗する（フィールドの値・公開URL・版の番号・記事）
  const tampered: [string, SignedVersion][] = [
    ["タイトル", driver.signature.withContent(sig, (c) => ({ ...c, fields: { ...c.fields, title: `${String(c.fields["title"])}（改）` } }))],
    ["公開URL", driver.signature.withContent(sig, (c) => ({ ...c, url: `${c.url ?? ""}-tampered` }))],
    ["版の番号", driver.signature.withContent(sig, (c) => ({ ...c, version: c.version + 1 }))],
    // どの記事でもない ID（署名した記事と違う値にする）
    ["記事のID", driver.signature.withContent(sig, (c) => ({ ...c, entryId: "00000000-0000-4000-8000-000000000000" }))],
  ];
  for (const [what, t] of tampered) {
    expect(verifiedBy(t, keys.wellKnown), `${what}を変えた内容が、元の署名で検証できてしまう`).toBe(false);
  }

  // 新しく公開した版にも署名が付き、その版の内容で検証できる
  const mark = marker("sig01");
  const entry = await yomi.createEntry(a.editorSession, a.id, { title: `記事 ${mark}`, body: simpleBody(mark) });
  await yomi.publishEntry(a.editorSession, a.id, entry.id);
  const fresh = await signedVersion(yomi, a, q, entry.id);
  expect(verifiedBy(fresh.sig, keys.wellKnown), "新しく公開した版の署名が検証できない").toBe(true);
  expect(String(driver.signature.content(fresh.sig).fields["title"]), "新しく公開した版の署名した内容が、その版のものではない").toContain(mark);
});

inv("inv_sig_02", "署名の秘密鍵は、どのAPIの応答にも含まれない", async () => {
  const w = await world();
  const { yomi, a } = w;
  const q = await registerSigningQueries(yomi, a);
  const { text } = await signedVersion(yomi, a, q, a.entryId);
  const keys = await publishedKeys(yomi, a, q);
  const all = [...keys.wellKnown, ...keys.delivery];
  expect(all.length, "公開鍵が1つも公開されていない").toBeGreaterThan(0);

  const check = (body: string, what: string) => {
    expect(driver.signature.privateKeysIn(body, all), `${what} の応答に署名の秘密鍵が含まれている`).toEqual([]);
  };

  // 配信API（署名と公開鍵の一覧）と /.well-known/
  check(text, "配信APIの署名つきの公開版");
  check((await yomi.signingKeysRaw(a.id)).text, "/.well-known/ の公開鍵の一覧");
  check((await yomi.deliveryRaw(a.id, a.readKey.secret, q.keys, {})).text, "配信APIの公開鍵の一覧");

  // 管理APIの読み取りの操作すべてを、サーバー管理者とワークスペースの管理者で呼ぶ
  const target = await disposableTarget(w, a);
  for (const [who, session] of [
    ["サーバー管理者", w.serverAdminSession],
    ["ワークスペースの管理者", a.adminSession],
  ] as const) {
    for (const op of operationsOf(yomi).filter((o) => !o.mutating)) {
      check((await op.call(asSession(session), target)).text, `${who}の ${op.name}`);
    }
  }
});

inv(
  "inv_sig_03",
  "署名の鍵を入れ替えた後も、入れ替えの前に公開した版の署名を、公開され続ける古い公開鍵で検証できる",
  async () => {
    // 鍵の入れ替えはサーバー上のCLIで行うので、他のテストと共有しない新しいインスタンスで確かめる
    const instance = await driver.createIsolatedInstance();
    const server = await started(instance.config);
    try {
      const yomi = server.client!;
      const sa = await yomi.login(instance.serverAdmin);
      const ws = await makeWorkspace(yomi, instance.serverAdmin, sa, "sig03");
      const q = await registerSigningQueries(yomi, ws);
      const before = await signedVersion(yomi, ws, q, ws.entryId);
      const oldKeyId = before.sig.keyId;

      const rotated = await driver.rotateSigningKeys(instance.config, ws.id);
      expect(rotated.exitCode, `署名の鍵の入れ替えのCLIが失敗した:\n${rotated.output}`).toBe(0);

      // 入れ替えの後に公開した版は、新しい鍵で署名される
      const mark = marker("sig03");
      const entry = await yomi.createEntry(ws.editorSession, ws.id, { title: `記事 ${mark}`, body: simpleBody(mark) });
      await yomi.publishEntry(ws.editorSession, ws.id, entry.id);
      const after = await signedVersion(yomi, ws, q, entry.id);
      expect(after.sig.keyId, "入れ替えの後も、古い鍵で署名している").not.toBe(oldKeyId);

      // 古い公開鍵は、使い終えた日時とともに公開され続け、入れ替えの前の版の署名を検証できる
      const keys = await publishedKeys(yomi, ws, q);
      for (const [where, list] of [
        ["/.well-known/", keys.wellKnown],
        ["配信API", keys.delivery],
      ] as const) {
        const old = list.find((k) => k.keyId === oldKeyId);
        expect(old, `${where} に古い公開鍵がない`).toBeDefined();
        expect(old!.retiredAt, `${where} の古い公開鍵に、使い終えた日時がない`).not.toBeNull();
        const stillServed = await signedVersion(yomi, ws, q, ws.entryId);
        expect(verifiedBy(stillServed.sig, list), `入れ替えの前に公開した版の署名が、${where} の公開鍵で検証できない`).toBe(true);
        expect(verifiedBy(after.sig, list), `入れ替えの後に公開した版の署名が、${where} の公開鍵で検証できない`).toBe(true);
      }
    } finally {
      await server.stop();
    }
  },
  300_000,
);
