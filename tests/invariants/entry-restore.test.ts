// 削除した記事の復元の約束: INV-DEL-01〜03（2026-12-11、03-content-and-editing.md「記事の削除と復元」）
//
// 配信は byId・一覧・リダイレクト一覧で確かめる。一覧には同じワークスペースの他のテストの記事も入るので、
// このテストで作った記事の目印とURLだけを見る。

import { randomUUID } from "node:crypto";
import { expect } from "vitest";
import { inv } from "./support/inv.js";
import { asSession, driver, type RedirectRule } from "./support/driver.js";
import { expectRefused, expectRejected, expectSuccess } from "./support/assert.js";
import { simpleBody } from "./support/body.js";
import { BASE_TEMPLATE, postType } from "./support/template.js";
import { lazyWorld, marker, type World, type WorkspaceFixture } from "./support/world.js";

const world = lazyWorld();
const slug = (label: string) => `${label}-${randomUUID().slice(0, 8)}`;

/** 配信APIの byId と一覧の応答。 */
async function delivered(w: World, ws: WorkspaceFixture, entryId: string): Promise<string> {
  const byId = await w.yomi.deliveryRaw(ws.id, ws.readKey.secret, ws.byIdQuery, { id: entryId, locale: "ja" });
  const list = await w.yomi.deliveryRaw(ws.id, ws.readKey.secret, ws.listQuery, { locale: "ja", limit: postType(BASE_TEMPLATE).listLimit });
  return byId.text + list.text;
}

async function redirects(w: World, ws: WorkspaceFixture): Promise<RedirectRule[]> {
  const query = await w.yomi.registerQuery(ws.id, ws.registerKey.secret, { kind: "redirects" });
  const res = await w.yomi.deliveryRaw(ws.id, ws.readKey.secret, query);
  expectSuccess(res, "リダイレクト一覧の取得");
  return driver.redirects.parse(res.text);
}

/** 記事を作って公開する。公開したURLは、スラッグを変えて公開し直したときの変更履歴から読む（URLの組み立て方に依存しない）。 */
async function publishedWithUrl(w: World, ws: WorkspaceFixture, mark: string, first: string): Promise<{ id: string; url: string }> {
  const s = ws.editorSession;
  const { id } = await w.yomi.createEntry(s, ws.id, { title: mark, slug: slug("tmp"), body: simpleBody(mark) });
  await w.yomi.publishEntry(s, ws.id, id);
  await w.yomi.saveDraft(s, ws.id, id, { slug: first });
  await w.yomi.publishEntry(s, ws.id, id);
  const history = await w.yomi.getUrlHistory(s, ws.id, id);
  return { id, url: history[history.length - 1]!.to };
}

const ruleFor = (rules: RedirectRule[], from: string) => rules.filter((r) => r.from === from);

inv(
  "inv_del_01",
  "削除した記事は、復元しても公開し直すまでは配信APIから返らず、URLは「消えた（410）」のまま",
  async () => {
    const w = await world();
    const { yomi, a } = w;
    const mark = marker("del01");
    const { id, url } = await publishedWithUrl(w, a, mark, slug("del01"));
    expect((await delivered(w, a, id)).includes(mark), "削除する前に配信されていない").toBe(true);

    await yomi.deleteEntry(a.editorSession, a.id, id);
    expectSuccess(await yomi.restoreEntryRaw(asSession(a.editorSession), a.id, id), "編集者による復元");

    // 復元しても、公開し直すまでは配信されず、URLは「消えた（410）」のまま
    expect((await delivered(w, a, id)).includes(mark), "復元しただけの記事が配信された").toBe(false);
    expect(ruleFor(await redirects(w, a), url), "復元しただけの記事のURL").toEqual([{ from: url, to: null, status: 410 }]);
    // 復元した記事は下書きとして編集者に見える
    expect((await yomi.listEntries(a.editorSession, a.id)).some((e) => e.id === id), "復元した記事が記事の一覧にない").toBe(true);

    // 対照: 公開し直すと配信され、URLは「消えた」ではなくなる
    await yomi.publishEntry(a.editorSession, a.id, id);
    expect((await delivered(w, a, id)).includes(mark), "公開し直した記事が配信されない").toBe(true);
    expect(ruleFor(await redirects(w, a), url), "公開し直した記事のURL").toEqual([]);
  },
);

inv("inv_del_02", "執筆者と閲覧者のロールでは、削除した記事を復元できない", async () => {
  const w = await world();
  const { yomi, a } = w;
  const mark = marker("del02");
  const { id } = await publishedWithUrl(w, a, mark, slug("del02"));
  await yomi.deleteEntry(a.editorSession, a.id, id);

  for (const role of ["author", "viewer"] as const) {
    const member = await yomi.createMember(a.adminSession, a.id, role);
    const session = await yomi.login(member);
    const res = await yomi.restoreEntryRaw(asSession(session), a.id, id);
    expectRejected(res, `${role} による復元`);
    // 拒否された後も、記事は削除されたまま
    expect((await yomi.listEntries(a.editorSession, a.id)).some((e) => e.id === id), `${role} の復元の後に記事が戻った`).toBe(false);
  }
  // 対照: 編集者は復元できる
  expectSuccess(await yomi.restoreEntryRaw(asSession(a.editorSession), a.id, id), "編集者による復元");
});

inv("inv_del_03", "同じURLを別の記事が使っているとき、削除した記事は復元されず、どちらの記事も変わらない", async () => {
  const w = await world();
  const { yomi, a } = w;
  const shared = slug("del03");
  const oldMark = marker("del03-old");
  const newMark = marker("del03-new");
  const old = await publishedWithUrl(w, a, oldMark, shared);
  await yomi.deleteEntry(a.editorSession, a.id, old.id);
  // 削除した記事のURLを、別の記事が使って公開する
  const now = await publishedWithUrl(w, a, newMark, shared);
  expect(now.url, "同じスラッグなのにURLが違う（テストの前提）").toBe(old.url);

  const res = await yomi.restoreEntryRaw(asSession(a.editorSession), a.id, old.id);
  expectRefused(res, "同じURLを別の記事が使っているときの復元");

  // 削除した記事は戻らず、URLを使っている記事はそのまま配信される
  const entries = await yomi.listEntries(a.editorSession, a.id);
  expect(entries.some((e) => e.id === old.id), "復元を止めたのに、削除した記事が戻った").toBe(false);
  expect(entries.find((e) => e.id === now.id)?.slug, "URLを使っている記事のスラッグが変わった").toBe(shared);
  const d = await delivered(w, a, now.id);
  expect(d.includes(newMark), "URLを使っている記事が配信されなくなった").toBe(true);
  expect(d.includes(oldMark), "削除した記事の内容が配信された").toBe(false);
  expect(ruleFor(await redirects(w, a), now.url), "URLを使っている記事のURL").toEqual([]);
});
