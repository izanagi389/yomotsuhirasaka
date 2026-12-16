// サイトマップの一覧の約束: INV-PUB-08（M5、05-urls-and-redirects.md「サイトマップ」）
//
// 一覧は配信APIで取る。専用のワークスペースを使い、一覧の全部の記事が、公開中の記事の全部と同じであることを確かめる
// （「何も返さない」実装でも「何でも返す」実装でも通らない）。1件の中の、他のロケールへのリンクも同じように確かめる。
// 公開の終了の日時を過ぎた記事が含まれないことは、INV-PUB-07（scheduled-unpublish.test.ts）で確かめる。

import { randomUUID } from "node:crypto";
import { expect } from "vitest";
import { inv } from "./support/inv.js";
import { asSession, type SitemapEntry } from "./support/driver.js";
import { expectSuccess } from "./support/assert.js";
import { simpleBody } from "./support/body.js";
import { disposableWorkspace, lazyWorld, marker, sleep } from "./support/world.js";

const world = lazyWorld();
const slug = (label: string) => `${label}-${randomUUID().slice(0, 8)}`;
/** 予約の時刻を過ぎてから、公開されるまで待つ上限。 */
const PUBLISH_TIMEOUT_MS = 30_000;
/** 1回に取る件数。続きの取得も通るように、記事の数より小さくする。 */
const PAGE_SIZE = 2;

inv(
  "inv_pub_08",
  "サイトマップの一覧には公開中の記事だけが含まれ、非公開・削除・予約公開の前の記事は含まれない",
  async () => {
    const w = await world();
    const { yomi } = w;
    const ws = await disposableWorkspace(w, "pub08");
    const s = ws.editorSession;
    const query = await yomi.registerQuery(ws.id, ws.registerKey.secret, { kind: "sitemap" });
    const sitemap = (): Promise<SitemapEntry[]> => yomi.sitemap(ws.id, ws.readKey.secret, query, PAGE_SIZE);
    const ids = (list: SitemapEntry[]): string[] => list.map((e) => e.entryId).sort();
    const entryOf = (list: SitemapEntry[], id: string): SitemapEntry => {
      const found = list.find((e) => e.entryId === id);
      if (!found) throw new Error(`公開中の記事 ${id} がサイトマップの一覧にない`);
      return found;
    };
    const create = async (label: string): Promise<{ id: string; slug: string }> => {
      const value = slug(label);
      const { id } = await yomi.createEntry(s, ws.id, { title: marker(label), slug: value, body: simpleBody("本文") });
      return { id, slug: value };
    };
    const published = async (label: string): Promise<{ id: string; slug: string }> => {
      const entry = await create(label);
      await yomi.publishEntry(s, ws.id, entry.id);
      return entry;
    };
    const translated = async (sourceId: string, locale: string, label: string): Promise<{ id: string; slug: string }> => {
      const value = slug(label);
      const { id } = await yomi.createTranslation(s, ws.id, sourceId, locale);
      await yomi.saveDraft(s, ws.id, id, { title: marker(label), slug: value, body: simpleBody("本文") });
      return { id, slug: value };
    };

    // 1. 公開中の記事と、その翻訳（en は公開、fr は下書きのまま）。ほかに、あとで非公開・削除にする記事
    const kept = await published("pub08-kept");
    const en = await translated(kept.id, "en", "pub08-en");
    await yomi.publishEntry(s, ws.id, en.id);
    const fr = await translated(kept.id, "fr", "pub08-fr");
    const unpublished = await published("pub08-unpublished");
    const deleted = await published("pub08-deleted");
    const restored = await published("pub08-restored");
    // 公開したことのない下書きと、はじめての公開を予約した記事
    await create("pub08-draft");
    const scheduled = await create("pub08-scheduled");
    const at = new Date(Date.now() + 20_000);
    await yomi.schedulePublish(s, ws.id, scheduled.id, at);

    // 対照: 公開中の記事は、取り下げる前は全部含まれる
    const before = await sitemap();
    expect(ids(before), "公開中の記事の全部と、一覧が一致しない").toEqual(
      [ws.entryId, kept.id, en.id, unpublished.id, deleted.id, restored.id].sort(),
    );
    const keptRow = entryOf(before, kept.id);
    const enRow = entryOf(before, en.id);
    expect(keptRow.url, "記事のURLではない").toContain(kept.slug);
    expect(keptRow.locale).toBe("ja");
    expect(enRow.url, "翻訳のURLではない").toContain(en.slug);
    expect(enRow.locale).toBe("en");
    // 他のロケールへのリンクも、公開中の記事だけ（下書きのままの fr は含まれない）
    expect(keptRow.alternates, "他のロケールへのリンク").toEqual([{ locale: "en", url: enRow.url }]);
    expect(enRow.alternates, "他のロケールへのリンク").toEqual([{ locale: "ja", url: keptRow.url }]);
    expect(JSON.stringify(before), "下書きの翻訳のURLが含まれる").not.toContain(fr.slug);

    // 2. 公開中の記事の下書きを変えても、一覧は公開中のURLのまま
    const draftSlug = slug("pub08-draft-slug");
    await yomi.saveDraft(s, ws.id, kept.id, { slug: draftSlug });
    expect(JSON.stringify(await sitemap()), "下書きのURLが含まれる").not.toContain(draftSlug);

    // 3. 非公開・削除にすると、すぐに除かれる。削除した記事は、復元しても公開し直すまで含まれない
    await yomi.unpublishEntry(s, ws.id, unpublished.id);
    await yomi.deleteEntry(s, ws.id, deleted.id);
    await yomi.deleteEntry(s, ws.id, restored.id);
    expectSuccess(await yomi.restoreEntryRaw(asSession(s), ws.id, restored.id), "記事の復元");
    // 翻訳は、en を非公開にし、fr は公開してから削除する
    await yomi.publishEntry(s, ws.id, fr.id);
    expect(entryOf(await sitemap(), kept.id).alternates.map((x) => x.locale).sort(), "対照: 公開した翻訳へのリンク").toEqual(["en", "fr"]);
    await yomi.unpublishEntry(s, ws.id, en.id);
    await yomi.deleteEntry(s, ws.id, fr.id);
    const after = await sitemap();
    expect(Date.now(), "テストの前提: 予約の時刻より前に確かめる").toBeLessThan(at.getTime());
    expect(ids(after), "公開中でない記事が含まれるか、公開中の記事が欠けている").toEqual([ws.entryId, kept.id].sort());
    expect(entryOf(after, kept.id).url, "公開中の記事のURLが変わった").toBe(keptRow.url);
    expect(entryOf(after, kept.id).alternates, "非公開・削除にした翻訳へのリンクが残っている").toEqual([]);

    // 4. 対照: 予約した記事は、公開されると含まれる
    const deadline = at.getTime() + PUBLISH_TIMEOUT_MS;
    while (!(await sitemap()).some((e) => e.entryId === scheduled.id)) {
      if (Date.now() > deadline) throw new Error("予約した記事が、公開の後もサイトマップの一覧に出ない");
      await sleep(0.5);
    }
    expect(ids(await sitemap()), "予約した記事の公開の後の一覧").toEqual([ws.entryId, kept.id, scheduled.id].sort());
  },
  120_000,
);
