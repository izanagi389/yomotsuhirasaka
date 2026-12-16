// 公開の終了の予約の約束: INV-PUB-07（M5、03-content-and-editing.md「公開の終了の予約」）
//
// - 舞台は専用のインスタンス（support/world.ts の createAnswerWorld）。検索・回答・関連記事・AI向け素材・サイトマップを、
//   同じ記事で確かめるため、本文を検索の対象にし、Markdown版に関係の相手も載せるテンプレートを使う。
// - 「非公開にする処理を待たずに」は、終了の日時の直後に送ったリクエストの応答で確かめる。ジョブの取り出しには最大で1秒ほど
//   かかるので、ジョブだけに頼る実装では、日時の直後の応答に記事が残ることがある。1回だけでは、たまたまジョブが間に合うことが
//   あるので、終了の日時を少しずつずらした複数の記事で確かめ、記事ごとに、先に確かめる口を変える。それでも必ず見つかるとは
//   限らないので、ジョブをまったく動かさない確認を、サーバーの結合テスト（server/tests/）で必ず行う。
// - 回答は、記事が1件だけのワークスペースを記事の数だけ作って確かめる。回答キャッシュは、根拠として渡した記事のどれかが
//   非公開になれば捨てられるので、1つのワークスペースに並べると、先に終わった記事のために捨てられ、残りを確かめられない。
// - 日時を過ぎた後の応答には、記事のID、URLに入るスラッグ、タイトルと本文の目印のどれも含まれないことを確かめる。
// - 質問文は外部に送る前にマスクされるので、検索語には数字を含めない（wordMarker）。

import { randomUUID } from "node:crypto";
import { afterAll, expect } from "vitest";
import { inv } from "./support/inv.js";
import { asSession, type AnswerResult, type RegisteredQuery } from "./support/driver.js";
import { expectSuccess } from "./support/assert.js";
import { doc, paragraph } from "./support/body.js";
import { chatRequests, mockLlm } from "./support/mock-llm.js";
import { SEARCHABLE_TEMPLATE, cloneTemplate, postType } from "./support/template.js";
import { createAnswerWorld, marker, sleep, type AnswerWorkspace, type AnswerWorld } from "./support/world.js";

const TEMPLATE = cloneTemplate("inv-pub07", (t) => {
  t.contentTypes = structuredClone(SEARCHABLE_TEMPLATE.contentTypes);
  const post = postType(t);
  post.listLimit = 20;
  post.aiMarkdown = { title: "title", fields: ["body"], relations: ["related"] };
});

let worldPromise: Promise<AnswerWorld> | null = null;
const world = (): Promise<AnswerWorld> => (worldPromise ??= createAnswerWorld({ template: TEMPLATE }));
afterAll(async () => {
  if (worldPromise) await (await worldPromise).stop();
});

/** 数字を含まない一意な目印（マスクで変わらないようにする）。 */
const wordMarker = (label: string): string => marker(label).replace(/\d/g, (d) => "ghijklmnop"[Number(d)]!);
const sleepUntil = (at: number): Promise<void> => sleep(Math.max(0, at - Date.now()) / 1000);

/** 検索用データ・回答・関連記事ができるまで待つ上限。 */
const READY_TIMEOUT_MS = 120_000;
/** 終了の日時までの時間。予約した後も、日時までは出続けることを確かめる時間を含む。 */
const UNTIL_FIRST_END_MS = 30_000;
/** 同時に送るリクエストの数。配信APIの、ワークスペースごとの同時実行の数（既定は6）より小さくし、待たされないようにする。 */
const PARALLEL = 5;
/** 回答を確かめるワークスペース（記事）の数。 */
const ANSWER_TARGETS = 4;
/** 記事ごとの終了の日時の間隔。ジョブを取り出す間隔（1秒）の倍数にしない。 */
const END_INTERVAL_MS = 1_300;
/** 終了の日時から、最初のリクエストまでの間（テストとDBの時計のわずかな差の分）。 */
const CLOCK_MARGIN_MS = 100;

/** 終了を予約する記事の本文。似すぎた記事は関連記事で1つにまとめられるので、記事ごとに内容を変える（related.test.ts と同じ）。 */
const TOPICS = [
  "春の庭で育てるトマトとバジルの話をします。",
  "夏の畑で育てるキュウリとナスの話をします。",
  "秋の庭で育てるカボチャとサツマイモの話をします。",
  "ベランダで育てるハーブとミニトマトの話をします。",
  "冬の温室で育てるイチゴとレタスの話をします。",
  "初夏の庭で育てるピーマンとシソの話をします。",
  "窓辺の棚で育てるサボテンとアロエの話をします。",
  "池のまわりで育てるスイレンとハスの話をします。",
];

interface Target {
  id: string;
  groupId: string;
  url: string;
  slug: string;
  word: string;
  /** 応答に含まれてはいけない値（ID、変える前と後のスラッグ、タイトルと本文の目印）。検索語に入れる語は含めない。 */
  secrets: string[];
  proof: string;
  endsAt: Date;
}

/** 回答を確かめる記事。記事ごとに別のワークスペースに置く。 */
interface AnswerTarget {
  ws: AnswerWorkspace;
  id: string;
  word: string;
  proof: string;
  endsAt: Date;
}

const contains = (text: string, secrets: string[]): boolean => secrets.some((v) => text.includes(v));

inv(
  "inv_pub_07",
  "公開の終了の日時を過ぎた記事は、非公開にする処理を待たずに、配信API・検索・回答・AI向け素材・サイトマップの一覧・関連記事に含まれない",
  async () => {
    const w = await world();
    const { yomi } = w;
    const ws = await w.workspace("pub07");
    const s = ws.editorSession;
    await yomi.reauthenticate(ws.adminSession, ws.admin);
    const registerKey = await yomi.createApiKey(ws.adminSession, ws.id, ["register"]);
    const register = (spec: Parameters<typeof yomi.registerQuery>[2]): Promise<RegisteredQuery> => yomi.registerQuery(ws.id, registerKey.secret, spec);
    const queries = {
      byId: await register({ kind: "byId", fields: ["id", "title", "slug", "url"], include: ["body", "alternates", "aiMarkdown"] }),
      references: await register({ kind: "byId", fields: ["id"], include: ["related"] }),
      markdown: await register({ kind: "byId", fields: ["id"], include: ["aiMarkdown"] }),
      bySlug: await register({ kind: "bySlug", fields: ["id", "title", "slug", "url"] }),
      list: await register({ kind: "list", fields: ["id", "title", "slug", "url"] }),
      corrections: await register({ kind: "correctionFeed" }),
      redirects: await register({ kind: "redirects" }),
      catalog: await register({ kind: "aiCatalog" }),
      markdownByUrl: await register({ kind: "aiMarkdownByUrl" }),
      trainingOptOuts: await register({ kind: "text", text: "{ aiTrainingOptOuts }" }),
      sitemap: await register({ kind: "sitemap" }),
      related: await register({ kind: "relatedEntries" }),
    };
    const deliver = async (query: RegisteredQuery, variables: Record<string, unknown>, what: string): Promise<string> => {
      const res = await yomi.deliveryRaw(ws.id, ws.readKey.secret, query, variables);
      expectSuccess(res, what);
      return res.text;
    };
    const waitFor = async (what: string, ready: () => Promise<boolean>): Promise<void> => {
      const deadline = Date.now() + READY_TIMEOUT_MS;
      while (!(await ready())) {
        if (Date.now() > deadline) throw new Error(`${what}を待ったが、そうならない`);
        await sleep(1);
      }
    };

    // 1. 終了を予約する記事。リダイレクトの一覧と訂正フィードにも出るように、スラッグを変えて公開し直し、「訂正として公開」もする
    const targets: Target[] = [];
    for (const topic of TOPICS) {
      const [title, proof, word] = [marker("pub07-title"), wordMarker("pubsevenproof"), wordMarker("pubseven")];
      const [oldSlug, slug] = [`pub07-old-${randomUUID().slice(0, 8)}`, `pub07-${randomUUID().slice(0, 8)}`];
      const { id } = await yomi.createEntry(s, ws.id, { title, slug: oldSlug, body: doc(paragraph(`${word} は、${topic}`)) });
      await yomi.publishEntry(s, ws.id, id);
      await yomi.saveDraft(s, ws.id, id, { slug });
      await yomi.publishEntry(s, ws.id, id);
      await yomi.saveDraft(s, ws.id, id, { body: doc(paragraph(`${word} は、${topic}目印は ${proof} です。`)) });
      await yomi.publishEntry(s, ws.id, id, { correction: true, note: "訂正" });
      expectSuccess(await yomi.setPublishSettingsRaw(asSession(ws.adminSession), ws.id, id, { optOutOfAiTraining: true }), "学習への利用の拒否");
      const read = JSON.parse(await deliver(queries.byId, { id, locale: "ja" }, "記事の取得")) as { data: Record<string, { url: string } | null> };
      const url = Object.values(read.data)[0]!.url;
      targets.push({ id, groupId: await yomi.translationGroupId(s, ws.id, id), url, slug, word, secrets: [id, oldSlug, slug, title, proof], proof, endsAt: new Date(0) });
    }
    // 最初の記事の翻訳（公開したまま）。他のロケールへのリンクに、最初の記事が出る
    const translation = await yomi.createTranslation(s, ws.id, targets[0]!.id, "en");
    await yomi.saveDraft(s, ws.id, translation.id, { title: marker("pub07-en"), slug: `pub07-en-${randomUUID().slice(0, 8)}`, body: doc(paragraph("翻訳した記事")) });
    await yomi.publishEntry(s, ws.id, translation.id);
    await waitFor("公開した記事が検索に出ること", async () => {
      const r = await yomi.search(ws.id, ws.readKey.secret, ws.searchQuery, { text: "育てる", first: 50 });
      return targets.every((t) => r.hits.some((h) => h.entryId === t.id && h.excerpt.includes(t.proof)));
    });

    // 2. 公開したままの記事。全部の記事を参照し、関連記事に、はじめの4件を固定する（残りは計算で選ばれる）
    const keptWord = wordMarker("pubsevenkept");
    const { id: keptId } = await yomi.createEntry(s, ws.id, {
      title: marker("pub07-kept"),
      body: doc(paragraph(`${keptWord} は、春の鉢で育てるトマトとパセリの話をします。`)),
      fields: { related: targets.map((t) => t.groupId) },
    });
    await yomi.publishEntry(s, ws.id, keptId);
    expectSuccess(
      await yomi.setRelatedRaw(asSession(ws.adminSession), ws.id, keptId, { pinned: targets.slice(0, 4).map((t) => t.groupId), excluded: [] }),
      "関連記事の固定",
    );
    const keptRead = JSON.parse(await deliver(queries.byId, { id: keptId, locale: "ja" }, "記事の取得")) as { data: Record<string, { url: string } | null> };
    const keptUrl = Object.values(keptRead.data)[0]!.url;

    /**
     * 対象の記事が出うる、すべての口の応答（名前 → 応答の文字列）。PARALLEL 本ずつ送る。
     * 終了の日時の直後に送れるのは先頭のほうだけなので、記事ごとに順番をずらし、どの口も一度は先頭のほうで確かめる。
     */
    const surfaces = async (t: Target): Promise<Map<string, string>> => {
      const ja = { locale: "ja" };
      const requests: [string, () => Promise<string>][] = [
        ["配信API（id）", () => deliver(queries.byId, { id: t.id, ...ja }, "配信API（id）")],
        ["検索", () => yomi.search(ws.id, ws.readKey.secret, ws.searchQuery, { text: t.word, first: 50 }).then((r) => JSON.stringify(r))],
        ["サイトマップの一覧", () => yomi.sitemap(ws.id, ws.readKey.secret, queries.sitemap).then((r) => JSON.stringify(r))],
        ["関連記事", () => yomi.relatedEntries(ws.id, ws.readKey.secret, queries.related, { id: keptId, first: 10 }).then((r) => JSON.stringify(r))],
        ["AI向け素材（目録）", () => deliver(queries.catalog, { ...ja, limit: 1000 }, "AI向け素材（目録）")],
        ["配信API（一覧）", () => deliver(queries.list, { ...ja, limit: 20 }, "配信API（一覧）")],
        ["配信API（スラッグ）", () => deliver(queries.bySlug, { slug: t.slug, ...ja }, "配信API（スラッグ）")],
        ["配信API（参照している記事）", () => deliver(queries.references, { id: keptId, ...ja }, "参照している記事")],
        ["配信API（訂正フィード）", () => deliver(queries.corrections, { ...ja, limit: 100 }, "配信API（訂正フィード）")],
        ["配信API（リダイレクトの一覧）", () => deliver(queries.redirects, {}, "配信API（リダイレクトの一覧）")],
        ["AI向け素材（URLで取るMarkdown版）", () => deliver(queries.markdownByUrl, { url: t.url }, "AI向け素材（URLで取るMarkdown版）")],
        ["AI向け素材（参照している記事のMarkdown版）", () => deliver(queries.markdown, { id: keptId, ...ja }, "参照している記事のMarkdown版")],
        ["AI向け素材（学習への利用を拒否した記事の一覧）", () => deliver(queries.trainingOptOuts, {}, "学習への利用を拒否した記事の一覧")],
      ];
      if (t === targets[0]) requests.push(["配信API（他のロケールへのリンク）", () => deliver(queries.byId, { id: translation.id, locale: "en" }, "翻訳の取得")]);
      const start = (targets.indexOf(t) * PARALLEL) % requests.length;
      const queue = [...requests.slice(start), ...requests.slice(0, start)];
      const found = new Map<string, string>();
      const worker = async (): Promise<void> => {
        for (let next = queue.shift(); next; next = queue.shift()) found.set(next[0], await next[1]());
      };
      await Promise.all(Array.from({ length: PARALLEL }, worker));
      return found;
    };
    /** 記事が出ていない口の名前。 */
    const missing = async (t: Target): Promise<string[]> => [...(await surfaces(t))].filter(([, text]) => !contains(text, t.secrets)).map(([name]) => name);

    // 3. 回答を確かめる記事。公開し、回答キャッシュに入る（同じ質問がキャッシュから返る）まで待つ
    const questionOf = (t: AnswerTarget): string => `${t.word} とは何ですか`;
    const ask = async (t: AnswerTarget, question: string): Promise<AnswerResult> => {
      const res = await yomi.answerRaw(t.ws.id, t.ws.answerKey.secret, t.ws.answerQuery, { question });
      const r = yomi.parseAnswer(res);
      expect(r, `回答が返らない（${res.status}）: ${JSON.stringify(yomi.answerErrors(res))}`).not.toBeNull();
      return r!;
    };
    const askStream = async (t: AnswerTarget, question: string): Promise<string> => {
      const res = await yomi.answerRaw(t.ws.id, t.ws.answerKey.secret, t.ws.answerStreamQuery, { question });
      expect(yomi.answerErrors(res), `ストリーミングの回答がエラーになった（${res.status}）`).toEqual([]);
      return JSON.stringify(yomi.parseAnswerStream(res));
    };
    const waitCached = (t: AnswerTarget): Promise<void> =>
      waitFor("記事を出典にした回答が、キャッシュから返ること", async () => {
        const r = await ask(t, questionOf(t));
        return r.cached === true && r.sources.some((source) => source.entryId === t.id);
      });
    const answerable = async (answerWs: AnswerWorkspace): Promise<AnswerTarget> => {
      const [word, proof] = [wordMarker("pubsevenqa"), wordMarker("pubsevenproof")];
      const { id } = await yomi.createEntry(answerWs.editorSession, answerWs.id, { title: marker("pub07-qa"), body: doc(paragraph(`${word} は、公開の終了を確かめるための記事です。目印は ${proof} です。`)) });
      await yomi.publishEntry(answerWs.editorSession, answerWs.id, id);
      return { ws: answerWs, id, word, proof, endsAt: new Date(0) };
    };
    const answerTargets: AnswerTarget[] = [];
    for (let i = 0; i < ANSWER_TARGETS; i += 1) answerTargets.push(await answerable(await w.workspace(`pub07-qa${i}`, { cached: true })));
    for (const t of answerTargets) await waitCached(t);
    /** 擬似LLMに届いたチャットの依頼のうち、終了を予約した記事の本文が入ったものの数。 */
    const promptsWithProof = async (): Promise<number> =>
      chatRequests(await mockLlm.requests(w.llmKey)).filter((r) => contains(JSON.stringify(r), answerTargets.map((t) => t.proof))).length;

    // 4. 対照: 予約する前は、どの記事もすべての口に出る（関連記事は、計算が終わるまで待つ）
    await waitFor("関連記事に全部の記事が出ること", async () => {
      const related = (await yomi.relatedEntries(ws.id, ws.readKey.secret, queries.related, { id: keptId, first: 10 })).map((r) => r.id);
      return targets.every((t) => related.includes(t.id));
    });
    for (const t of targets) expect(await missing(t), "対照: 公開中の記事が出ない口がある").toEqual([]);

    // 5. 終了を、少しずつずらした日時に予約する。予約しても、日時までは出続ける
    const firstEnd = Date.now() + UNTIL_FIRST_END_MS;
    const endOf = (i: number): Date => new Date(firstEnd + i * END_INTERVAL_MS);
    for (const [i, t] of targets.entries()) {
      t.endsAt = endOf(i);
      await yomi.scheduleUnpublish(s, ws.id, t.id, t.endsAt);
    }
    for (const [i, t] of answerTargets.entries()) {
      t.endsAt = endOf(i);
      await yomi.scheduleUnpublish(t.ws.editorSession, t.ws.id, t.id, t.endsAt);
    }
    for (const t of targets) expect(await missing(t), "終了の日時より前に、出なくなった口がある").toEqual([]);
    for (const t of answerTargets) expect((await ask(t, questionOf(t))).sources.map((source) => source.entryId), "終了の日時より前に、回答の出典にならなくなった").toContain(t.id);
    const promptsBefore = await promptsWithProof();
    expect(promptsBefore, "対照: 記事の本文が、一度もLLMに渡っていない").toBeGreaterThan(0);
    expect(Date.now(), "テストの前提: 終了の日時より前に確かめる").toBeLessThan(firstEnd);

    // 6. 日時を過ぎた直後に送ったリクエストの、どの応答にも含まれない
    const expectGone = async (t: Target, when: string): Promise<void> => {
      for (const [name, text] of await surfaces(t)) expect(contains(text, t.secrets), `${name}に、終了の日時を過ぎた記事が含まれる（${when}）`).toBe(false);
    };
    const expectNotAnswered = async (t: AnswerTarget, when: string): Promise<void> => {
      const answers = await Promise.all([
        ask(t, questionOf(t)).then((r) => JSON.stringify(r)),
        askStream(t, questionOf(t)),
        ask(t, `${t.word} について教えてください（${when}）`).then((r) => JSON.stringify(r)),
      ]);
      for (const text of answers) expect(contains(text, [t.id, t.proof]), `回答に、終了の日時を過ぎた記事が含まれる（${when}）`).toBe(false);
    };
    await Promise.all([
      ...targets.map(async (t) => {
        await sleepUntil(t.endsAt.getTime() + CLOCK_MARGIN_MS);
        await expectGone(t, "日時の直後");
      }),
      ...answerTargets.map(async (t) => {
        await sleepUntil(t.endsAt.getTime() + CLOCK_MARGIN_MS);
        await expectNotAnswered(t, "日時の直後");
      }),
    ]);
    // 少し間をおいても（非公開にする処理の後も）含まれない
    await sleep(5);
    for (const t of targets) await expectGone(t, "しばらく後");
    for (const t of answerTargets) await expectNotAnswered(t, "しばらく後");
    expect(await promptsWithProof(), "終了の日時を過ぎた記事の本文が、LLMに渡った").toBe(promptsBefore);

    // 7. 対照: 公開したままの記事は、どの口にも出る
    const kept = await surfaces(targets[1]!);
    for (const name of ["配信API（一覧）", "AI向け素材（目録）", "サイトマップの一覧", "検索"]) {
      expect(kept.get(name), `対照: ${name}に、公開したままの記事が出ない`).toContain(keptId);
    }
    expect(await deliver(queries.markdownByUrl, { url: keptUrl }, "Markdown版"), "対照: 公開したままの記事のMarkdown版が返らない").toContain(keptWord);
    // 記事が終了したワークスペースでも、あとから公開した記事を出典にした回答は返る
    await waitCached(await answerable(answerTargets[0]!.ws));
  },
  600_000,
);
