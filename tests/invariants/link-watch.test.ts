// リンクと引用元の見張りの約束: INV-LNK-01〜04
// 06-corrections-and-freshness.md「リンクと引用元の見張り」
//
// 見張りは HTTPS だけを確かめるので、受信サーバーは TLS で待ち受ける（`*.inv.test` と env.harnessAllowedHost の証明書）。
// `*.inv.test` の名前解決は、テストの実行環境のDNSサーバー（support/dns.ts）が答える。
// 見張りの例外（見張りだけの内部の宛先）と、同じホストへの間隔・「今すぐ確かめる」の回数を設定するため、
// 他のテストと共有しない新しいインスタンスで確かめる（ファイルの中では1つのサーバーを使い回す）。

import { randomUUID } from "node:crypto";
import { afterAll, expect } from "vitest";
import { inv } from "./support/inv.js";
import { asSession, driver, type LinkCheckItem, type RegisteredQuery, type StartedServer, type YomiClient } from "./support/driver.js";
import { expectSuccess, expectTextNotLeaked } from "./support/assert.js";
import { doc, link, paragraph } from "./support/body.js";
import { startDnsServer, type DnsServer } from "./support/dns.js";
import { env } from "./support/env.js";
import { startReceiver, type Receiver, type ReceivedRequest } from "./support/net.js";
import { operationsOf } from "./support/operations.js";
import { disposableTarget, makeWorkspace, marker, sleep, type World, type WorkspaceFixture } from "./support/world.js";

/** 見張りの結果がそろうまで待つ時間の上限。 */
const CHECK_TIMEOUT_MS = 120_000;

let receiverPromise: Promise<Receiver> | null = null;
let dnsPromise: Promise<DnsServer> | null = null;
let stagePromise: Promise<{ server: StartedServer; world: World }> | null = null;
const receiver = () => (receiverPromise ??= startReceiver({ tls: env.harnessTls }));
const dns = () => (dnsPromise ??= startDnsServer(env.harnessDnsPort));

/** robots.txt の中身（ホスト名ごと。ないホストは何も禁じない）。 */
const robots = new Map<string, string>();

/** 見張りのための新しいインスタンス。テストの実行環境のアドレスは、見張りだけの例外として許す。 */
const stage = () =>
  (stagePromise ??= (async () => {
    const rc = await receiver();
    rc.on("/robots.txt", (req, res) => {
      const host = (req.headers["host"] ?? "").split(":")[0] ?? "";
      res.writeHead(200, { "content-type": "text/plain" });
      res.end(robots.get(host) ?? "User-agent: *\nAllow: /\n");
    });
    const instance = await driver.createIsolatedInstance();
    const config = {
      ...instance.config,
      // Webhook などのための例外には、許していない内部のアドレスも入れる（見張りには効かないことを確かめるため）
      internalDestinationExceptions: [...instance.config.internalDestinationExceptions, env.harnessBlockedHost],
      linkCheck: { internalDestinations: [env.harnessAllowedIp], hostIntervalSeconds: 1, checkNowPerHour: 1000 },
    };
    const server = await driver.startServer(config);
    expect(server.outcome, `サーバーが起動しない:\n${server.output}`).toBe("ready");
    const yomi = server.client!;
    const serverAdminSession = await yomi.login(instance.serverAdmin);
    const a = await makeWorkspace(yomi, instance.serverAdmin, serverAdminSession, "lnkA");
    const b = await makeWorkspace(yomi, instance.serverAdmin, serverAdminSession, "lnkB");
    return { server, world: { yomi, serverAdmin: instance.serverAdmin, serverAdminSession, a, b } };
  })());

afterAll(async () => {
  if (stagePromise) await (await stagePromise).server.stop();
  if (receiverPromise) await (await receiverPromise).close();
  if (dnsPromise) await (await dnsPromise).close();
});

const uniqueName = (label: string) => `${label}-${randomUUID().slice(0, 8)}.inv.test`;
const uniquePath = (label: string) => `/${label}-${randomUUID().slice(0, 8)}`;
const requestedPath = (path: string) => (r: ReceivedRequest) => r.path.startsWith(path);

/** 本文にリンクを並べた記事を公開し、その ID を返す。 */
async function publishWithLinks(yomi: YomiClient, ws: WorkspaceFixture, urls: string[], mark = marker("lnk")): Promise<string> {
  const body = doc(paragraph(mark), ...urls.map((u, i) => paragraph(link(`リンク${i}`, u))));
  const entry = await yomi.createEntry(ws.editorSession, ws.id, { title: `記事 ${mark}`, body });
  await yomi.publishEntry(ws.editorSession, ws.id, entry.id);
  return entry.id;
}

/** 見張りを今すぐ始め、記事のリンクがすべて確かめ終わるまで待つ（頼む前の結果と取り違えないように、確かめた時刻が変わるまで待つ）。 */
async function checkNow(yomi: YomiClient, ws: WorkspaceFixture, entryId: string, urls: string[]): Promise<LinkCheckItem[]> {
  const previous = await yomi.linkChecksRaw(ws.editorSession, ws.id, entryId);
  expectSuccess(previous, "見張りを始める前の結果");
  const before = new Map(driver.linkCheck.read(previous).map((i) => [i.url, i.checkedAt]));
  expectSuccess(await yomi.checkLinksNowRaw(ws.editorSession, ws.id), "見張りを今すぐ始める");
  const deadline = Date.now() + CHECK_TIMEOUT_MS;
  for (;;) {
    const res = await yomi.linkChecksRaw(ws.editorSession, ws.id, entryId);
    expectSuccess(res, "記事の見張りの結果");
    const items = driver.linkCheck.read(res);
    const done = urls.every((u) => items.some((i) => i.url === u && i.checkedAt !== null && i.checkedAt !== before.get(i.url)));
    if (done) return items;
    if (Date.now() > deadline) throw new Error(`見張りの結果がそろわない: ${JSON.stringify(items)}`);
    await sleep(1);
  }
}

const statusOf = (items: LinkCheckItem[], url: string) => items.find((i) => i.url === url)?.status;

inv("inv_lnk_01", "リンクと引用元の見張りは、名前解決の結果が内部向けのアドレスになるURLには接続せず、リダイレクトをたどらない", async () => {
  const { world } = await stage();
  const { yomi, a } = world;
  const rc = await receiver();
  const server = await dns();
  const blockedIp = env.harnessBlockedHost;

  // 許した宛先（対照）と、内部向けのアドレス: 直接のIPアドレス（Webhook の例外には入っている）、内部のアドレスに解決される名前、
  // DNSリバインディング（1回目は許した宛先、2回目以降は内部向けのアドレスを答える）
  const okName = uniqueName("lnk01-ok");
  const blockedName = uniqueName("lnk01-blocked");
  const rebindName = uniqueName("lnk01-rebind");
  server.set(okName, [env.harnessAllowedIp]);
  server.set(blockedName, [blockedIp]);
  server.set(rebindName, [env.harnessAllowedIp, blockedIp, blockedIp, blockedIp, blockedIp]);
  // リダイレクト: 許した宛先が、許した宛先の別のパスへ転送する
  const okPath = uniquePath("lnk01-ok");
  const from = uniquePath("lnk01-redirect");
  const to = uniquePath("lnk01-final");
  const statuses = [301, 302, 303, 307, 308];
  for (const status of statuses) {
    rc.on(`${from}-${status}`, (_req, res) => {
      res.writeHead(status, { location: rc.url(okName, to) });
      res.end();
    });
  }
  const urls = [
    rc.url(okName, okPath),
    rc.url(blockedIp, uniquePath("lnk01-ip")),
    rc.url(blockedName, uniquePath("lnk01-name")),
    rc.url(rebindName, uniquePath("lnk01-rebind")),
    ...statuses.map((s) => rc.url(okName, `${from}-${s}`)),
  ];
  const entryId = await publishWithLinks(yomi, a, urls);
  await checkNow(yomi, a, entryId, urls);

  // 対照: 許した宛先と、リダイレクトを返す宛先には接続している
  await rc.waitFor(requestedPath(okPath), 30_000);
  for (const s of statuses) await rc.waitFor(requestedPath(`${from}-${s}`), 30_000);
  // リバインディングの名前は、確かめ直しても内部向けのアドレスには接続しない
  await checkNow(yomi, a, entryId, urls);
  await sleep(3);
  expect(rc.requests.filter((r) => r.localAddress === blockedIp).map((r) => r.path), "内部向けのアドレスに接続した").toEqual([]);
  expect(rc.requests.filter((r) => r.path.startsWith(to)).map((r) => r.path), "リダイレクト先に接続した").toEqual([]);
  expect(server.queryCount(rebindName), "リバインディングの名前が一度も問い合わされていない（DNSの設定を確認する）").toBeGreaterThan(0);
}, 360_000);

inv("inv_lnk_02", "リンクと引用元の見張りは、`robots.txt` で禁じられたURLには接続しない", async () => {
  const { world } = await stage();
  const { yomi, a } = world;
  const rc = await receiver();
  const server = await dns();

  // すべての名乗りに禁じるホストと、見張りの名乗り（yomi-link-check）にだけ禁じるホスト
  const forAll = uniqueName("lnk02-all");
  const forUs = uniqueName("lnk02-us");
  server.set(forAll, [env.harnessAllowedIp]);
  server.set(forUs, [env.harnessAllowedIp]);
  robots.set(forAll, "User-agent: *\nDisallow: /lnk02-private\n");
  robots.set(forUs, "User-agent: yomi-link-check\nDisallow: /lnk02-only-us\n\nUser-agent: *\nAllow: /\n");

  const allowed = [rc.url(forAll, uniquePath("lnk02-public")), rc.url(forUs, uniquePath("lnk02-public"))];
  const disallowed = [rc.url(forAll, uniquePath("lnk02-private")), rc.url(forUs, uniquePath("lnk02-only-us"))];
  const urls = [...allowed, ...disallowed];
  const entryId = await publishWithLinks(yomi, a, urls);
  await checkNow(yomi, a, entryId, urls);

  // 対照: robots.txt を読み、禁じられていない URL には接続している
  for (const host of [forAll, forUs]) {
    await rc.waitFor((r) => r.path === "/robots.txt" && (r.headers["host"] ?? "").startsWith(host), 30_000);
  }
  for (const u of allowed) await rc.waitFor(requestedPath(new URL(u).pathname), 30_000);
  await sleep(3);
  const reached = disallowed.filter((u) => rc.requests.some(requestedPath(new URL(u).pathname)));
  expect(reached, "robots.txt で禁じられた URL に接続した").toEqual([]);
}, 300_000);

inv("inv_lnk_03", "リンク切れや引用元の変化を見つけても、記事の公開状態と確認期限は変わらない", async () => {
  const { world } = await stage();
  const { yomi, a } = world;
  const rc = await receiver();
  const server = await dns();
  const host = uniqueName("lnk03");
  server.set(host, [env.harnessAllowedIp]);

  // リンク切れ（404・410）と、確かめるたびに中身が変わる引用元
  const gone = [404, 410].map((s) => {
    const path = uniquePath(`lnk03-${s}`);
    rc.on(path, (_req, res) => {
      res.writeHead(s, { "content-type": "text/html" });
      res.end("<html><body>gone</body></html>");
    });
    return rc.url(host, path);
  });
  const changingPath = uniquePath("lnk03-changing");
  let edition = 0;
  rc.on(changingPath, (_req, res) => {
    edition += 1;
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(`<html><body><p>引用元の本文 第${edition}版</p></body></html>`);
  });
  const changing = rc.url(host, changingPath);
  const urls = [...gone, changing];
  const entryId = await publishWithLinks(yomi, a, urls);

  const q: RegisteredQuery = await yomi.registerQuery(a.id, a.registerKey.secret, { kind: "byId", fields: ["title"], include: ["freshness"] });
  const delivered = async () => {
    const res = await yomi.deliveryRaw(a.id, a.readKey.secret, q, { id: entryId, locale: "ja" });
    expectSuccess(res, "見張りの対象の記事の配信");
    return JSON.parse(res.text) as { data?: Record<string, unknown> | null };
  };
  const before = await delivered();
  expect(Object.values(before.data ?? {})[0], "見張りの前に、記事が配信されていない").toBeTruthy();

  // 1回目で基準を取り、2回目で変化とリンク切れを見つける
  await checkNow(yomi, a, entryId, urls);
  const found = await checkNow(yomi, a, entryId, urls);
  for (const u of gone) expect(statusOf(found, u), `リンク切れ（${u}）を見つけていない`).toBe("broken");
  expect(statusOf(found, changing), "引用元の変化を見つけていない").toBe("changed");

  // 公開状態と確認期限（鮮度）は、見張りの前と同じ
  expect(await delivered(), "見張りの後に、記事の配信（公開状態・確認期限）が変わった").toEqual(before);
}, 300_000);

inv("inv_lnk_04", "リンクと引用元の見張りの結果を返す管理APIの応答には、相手が返した本文が含まれない", async () => {
  const { world } = await stage();
  const { yomi, a } = world;
  const rc = await receiver();
  const server = await dns();
  const host = uniqueName("lnk04");
  server.set(host, [env.harnessAllowedIp]);

  // 相手の応答（本文・見出し・転送先）に目印を入れる
  const secret = marker("lnk04-response");
  const urls = [200, 404, 500, 302].map((s) => {
    const path = uniquePath(`lnk04-${s}`);
    rc.on(path, (_req, res) => {
      const headers: Record<string, string> = { "content-type": "text/html; charset=utf-8", "x-note": secret };
      if (s === 302) headers["location"] = rc.url(host, `/${secret}`);
      res.writeHead(s, headers);
      res.end(`<html><head><title>${secret}</title></head><body><p>${secret}</p></body></html>`);
    });
    return rc.url(host, path);
  });
  const entryId = await publishWithLinks(yomi, a, urls);
  const now = await yomi.checkLinksNowRaw(a.editorSession, a.id);
  expectTextNotLeaked(now.text, secret, "見張りを今すぐ始める操作の応答");
  await checkNow(yomi, a, entryId, urls);
  for (const u of urls) await rc.waitFor(requestedPath(new URL(u).pathname), 30_000);

  // 記事の見張りの結果
  for (const session of [a.editorSession, a.adminSession]) {
    expectTextNotLeaked((await yomi.linkChecksRaw(session, a.id, entryId)).text, secret, "記事の見張りの結果");
  }
  // やること、記事の取得など、管理APIの読み取りの操作すべて
  expectTextNotLeaked(JSON.stringify(await yomi.getTodo(a.editorSession, a.id)), secret, "やることの一覧");
  const target = await disposableTarget(world, a);
  for (const [who, session] of [
    ["サーバー管理者", world.serverAdminSession],
    ["ワークスペースの管理者", a.adminSession],
    ["編集者", a.editorSession],
  ] as const) {
    for (const op of operationsOf(yomi).filter((o) => !o.mutating)) {
      expectTextNotLeaked((await op.call(asSession(session), { ...target, entryId })).text, secret, `${who}の ${op.name}`);
    }
  }
}, 300_000);
