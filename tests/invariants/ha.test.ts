// 複数のプロセスでの実行の約束: INV-HA-01〜03（01-architecture.md「実行構成」、13-security.md「複数のプロセス」）
//
// 同じDBにつないだサーバーのプロセスを2つ起動して確かめる。ジョブを扱う約束（02・03）は、テストの舞台のCMSの
// ジョブの取り出し手が混ざらないよう、新しいインスタンス（新しいDB）で確かめる。

import { randomUUID } from "node:crypto";
import type { ServerResponse } from "node:http";
import { afterAll, expect } from "vitest";
import { inv } from "./support/inv.js";
import { asSession, driver, type ServerConfig, type StartedServer, type YomiClient } from "./support/driver.js";
import { expectRateLimited, expectSuccess } from "./support/assert.js";
import { simpleBody } from "./support/body.js";
import { env } from "./support/env.js";
import { isSuccess } from "./support/http.js";
import { startReceiver, type Receiver, type ReceivedRequest } from "./support/net.js";
import { lazyWorld, makeWorkspace, marker, type WorkspaceFixture } from "./support/world.js";

const world = lazyWorld();

let receiverPromise: Promise<Receiver> | null = null;
const receiver = () => (receiverPromise ??= startReceiver());
afterAll(async () => {
  if (receiverPromise) await (await receiverPromise).close();
});

const uniquePath = (label: string) => `/${label}-${randomUUID().slice(0, 8)}`;

/** 起動して、受け付けを始めたことを確かめる。 */
async function started(config: ServerConfig, what: string): Promise<StartedServer & { client: YomiClient }> {
  const server = await driver.startServer(config);
  expect(server.outcome, `${what}が起動しない:\n${server.output}`).toBe("ready");
  return server as StartedServer & { client: YomiClient };
}

/** 届いたWebhookのイベントID（署名に含まれるもの）。 */
const eventIdOf = (r: ReceivedRequest): string => driver.webhook.signing(r.headers, r.body).eventId;

/** 記事を作って公開し、そのIDを返す。 */
async function publishNew(yomi: YomiClient, ws: WorkspaceFixture, label: string): Promise<string> {
  const m = marker(label);
  const e = await yomi.createEntry(ws.editorSession, ws.id, { title: m, body: simpleBody(m) });
  await yomi.publishEntry(ws.editorSession, ws.id, e.id);
  return e.id;
}

const publishedEventFor = (path: string, entryId: string) => (r: ReceivedRequest) => {
  if (!r.path.startsWith(path)) return false;
  const parsed = driver.webhook.parse(r.body);
  return parsed.entryId === entryId && parsed.type === driver.webhook.eventTypes().published;
};

inv("inv_ha_01", "2つのプロセスで動かしても、APIキーごとの回数制限はプロセスをまたいで数えられ、上限を超えたリクエストは拒否される", async () => {
  const { yomi, a } = await world();
  const limit = 10;
  // 他のテストのリクエストが数えられていない、このテストだけのキー
  await yomi.reauthenticate(a.adminSession, a.admin);
  const key = await yomi.createApiKey(a.adminSession, a.id, ["read"]);
  const config: ServerConfig = { ...(await driver.validServerConfig()), rateLimits: { deliveryPerKey: limit } };
  const first = await started(config, "1つ目のプロセス");
  const second = await started(config, "2つ目のプロセス").catch(async (e: unknown) => {
    await first.stop();
    throw e;
  });
  try {
    const servers = [first.client, second.client];
    // 2つのプロセスに交互に送る。プロセスごとに数えると、上限の2倍まで通ってしまう
    let accepted = 0;
    const acceptedBy = [0, 0];
    for (let i = 0; i < limit * 3; i++) {
      const res = await servers[i % 2]!.deliveryRaw(a.id, key.secret, a.listQuery);
      if (isSuccess(res)) {
        accepted += 1;
        acceptedBy[i % 2]! += 1;
      } else {
        expectRateLimited(res, `${i + 1}回目のリクエスト`);
      }
    }
    // 対照: どちらのプロセスも、上限の内側のリクエストは受け付けている
    expect(acceptedBy[0], "1つ目のプロセスが、上限の内側のリクエストを受け付けない").toBeGreaterThan(0);
    expect(acceptedBy[1], "2つ目のプロセスが、上限の内側のリクエストを受け付けない").toBeGreaterThan(0);
    expect(accepted, "2つのプロセスを合わせて、上限より多くのリクエストが通った").toBeLessThanOrEqual(limit);
    // 上限を超えた後は、どちらのプロセスでも拒否される
    for (const [i, client] of servers.entries()) {
      expectRateLimited(await client.deliveryRaw(a.id, key.secret, a.listQuery), `上限を超えた後の、${i + 1}つ目のプロセスへのリクエスト`);
    }
  } finally {
    await Promise.all([first.stop(), second.stop()]);
  }
}, 180_000);

inv("inv_ha_02", "2つのプロセスで動かしても、送信に成功したイベントのWebhookが二重に送られることはない", async () => {
  const rc = await receiver();
  const path = uniquePath("ha02");
  // 応答を少し遅らせ、2つのプロセスの取り出し手が同時に送っている状態を作る
  rc.on(path, (_req, res: ServerResponse) => {
    setTimeout(() => {
      res.writeHead(200, { "content-type": "text/plain" });
      res.end("ok");
    }, 300);
  });
  const instance = await driver.createIsolatedInstance();
  const first = await started(instance.config, "1つ目のプロセス");
  const second = await started(instance.config, "2つ目のプロセス").catch(async (e: unknown) => {
    await first.stop();
    throw e;
  });
  try {
    const yomi = first.client;
    const sa = await yomi.login(instance.serverAdmin);
    const ws = await makeWorkspace(yomi, instance.serverAdmin, sa, "ha02");
    await yomi.reauthenticate(ws.adminSession, ws.admin);
    await yomi.createWebhook(ws.adminSession, ws.id, rc.url(env.harnessAllowedHost, path));
    // 公開の操作も、2つのプロセスに分けて送る
    const entryIds: string[] = [];
    for (let i = 0; i < 20; i++) {
      entryIds.push(await publishNew(i % 2 === 0 ? first.client : second.client, ws, `ha02-${i}`));
    }
    // 対照: どの公開のイベントも届く
    for (const id of entryIds) await rc.waitFor(publishedEventFor(path, id), 120_000);
    // 送り終えた後にもう一度送られていないかを見るため、しばらく待つ
    const delivered = await rc.collect((r) => r.path.startsWith(path), 10_000);
    const counts = new Map<string, number>();
    for (const r of delivered) {
      const id = eventIdOf(r);
      counts.set(id, (counts.get(id) ?? 0) + 1);
    }
    const twice = [...counts].filter(([, n]) => n > 1).map(([id]) => id);
    expect(twice, "同じイベントのWebhookが二重に送られた").toEqual([]);
  } finally {
    await Promise.all([first.stop(), second.stop()]);
  }
}, 300_000);

inv("inv_ha_03", "1つのプロセスを止めても、残りのプロセスで配信APIと管理APIが使え、止めたプロセスが実行していたジョブは後で実行される", async () => {
  const lockSeconds = 30;
  const rc = await receiver();
  const path = uniquePath("ha03");
  // 1通目には応答しない（送っている途中のプロセスを止めるため）。2通目からは受け取る
  let held = 0;
  rc.on(path, (_req, res: ServerResponse) => {
    held += 1;
    if (held === 1) return;
    res.writeHead(200, { "content-type": "text/plain" });
    res.end("ok");
  });
  const instance = await driver.createIsolatedInstance();
  const config: ServerConfig = { ...instance.config, jobLockSeconds: lockSeconds };
  const stopped = await started(config, "止めるプロセス");
  let remaining: (StartedServer & { client: YomiClient }) | null = null;
  try {
    const yomi = stopped.client;
    const sa = await yomi.login(instance.serverAdmin);
    const ws = await makeWorkspace(yomi, instance.serverAdmin, sa, "ha03");
    await yomi.reauthenticate(ws.adminSession, ws.admin);
    await yomi.createWebhook(ws.adminSession, ws.id, rc.url(env.harnessAllowedHost, path));

    // 止めるプロセスだけが動いている間に公開し、そのプロセスがWebhookを送っている途中であることを確かめる
    const entryId = await publishNew(yomi, ws, "ha03");
    const inFlight = await rc.waitFor(publishedEventFor(path, entryId), 60_000);
    remaining = await started(config, "残すプロセス");
    const sentBeforeStop = rc.requests.filter(publishedEventFor(path, entryId)).length;
    expect(sentBeforeStop, `ジョブを隠しておく時間（${lockSeconds}秒）の間に、残すプロセスが同じジョブを始めた（テストの準備の失敗）`).toBe(1);
    // 後始末の機会を与えずに止める（障害で止まったプロセスの代わり）
    await stopped.kill();

    // 残りのプロセスで、配信APIと管理APIが使える
    const other = remaining.client;
    expectSuccess(await other.deliveryRaw(ws.id, ws.readKey.secret, ws.listQuery), "止めた後の、残りのプロセスの配信API");
    expectSuccess(await other.meRaw(asSession(ws.editorSession)), "止めた後の、残りのプロセスの管理API");
    const afterStop = await publishNew(other, ws, "ha03-after");
    await rc.waitFor(publishedEventFor(path, afterStop), 60_000);

    // 止めたプロセスが送っている途中だったイベントは、残りのプロセスが後で送る（同じイベントID）
    const retried = await rc.waitFor((r) => publishedEventFor(path, entryId)(r) && r !== inFlight, (lockSeconds + 90) * 1000);
    expect(eventIdOf(retried), "止めたプロセスが実行していたジョブと、後で送られたWebhookのイベントが違う").toBe(eventIdOf(inFlight));
  } finally {
    await stopped.stop();
    await remaining?.stop();
  }
}, 300_000);
