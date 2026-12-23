// 組織の約束: INV-ORG-01〜06, 08〜10, 12, 13（M5、11-permissions-and-audit.md「組織」。07 は organization-budget.test.ts）
//
// 舞台: テスト環境のCMSに、組織 X・Y を作る。それぞれに組織の管理者（ワークスペースのロールを持たない）と、
// 組織の中のワークスペース（舞台の A・B と同じ作り。公開記事に一意な目印を持つ）を置く。
// 組織の管理者どうしは互いに信頼しない（13-security.md の脅威モデル）。拒否の確認には、必ず対照を付ける。

import { randomBytes, randomUUID } from "node:crypto";
import { expect } from "vitest";
import { inv } from "./support/inv.js";
import { asBearer, asSession, driver, type Session } from "./support/driver.js";
import { expectNotLeaked, expectRefused, expectRejected, expectSuccess, expectTextNotLeaked } from "./support/assert.js";
import { simpleBody } from "./support/body.js";
import { expectIndistinguishable } from "./support/compare.js";
import { env } from "./support/env.js";
import { mailCursor, newMailWithin, waitForToken } from "./support/mail.js";
import { startReceiver } from "./support/net.js";
import { startOidcIdp, type MockIdp } from "./support/oidc-idp.js";
import { operationsOf } from "./support/operations.js";
import { cloneTemplate, postType, type TemplateSpec } from "./support/template.js";
import { lazyWorld, makeOrganization, makeWorkspace, marker, sleep, uniqueIp, type OrganizationFixture, type World } from "./support/world.js";

const world = lazyWorld();

/** 組織 X・Y（ファイルごとに1つ）。 */
let orgs: Promise<{ w: World; x: OrganizationFixture; y: OrganizationFixture }> | undefined;
function organizations(): Promise<{ w: World; x: OrganizationFixture; y: OrganizationFixture }> {
  orgs ??= (async () => {
    const w = await world();
    return { w, x: await makeOrganization(w, "X"), y: await makeOrganization(w, "Y") };
  })();
  return orgs;
}

/**
 * 記事の中身や訪問者の質問に触れる操作（管理APIの操作の一覧の名前）。組織の管理者は、自分にロールを付けない限り
 * これらを扱えない（11-permissions-and-audit.md「組織」。プレビュー・取り込み・質問ログ・訂正・削除を含む）。
 */
const CONTENT_OPERATIONS = new Set([
  "listEntries",
  "getEntry",
  "createEntry",
  "saveDraft",
  "publishEntry",
  "publishAsCorrection",
  "unpublishEntry",
  "scheduleUnpublish",
  "cancelUnpublishSchedule",
  "getEntryLinkChecks",
  "confirmLinkCheck",
  "excludeLink",
  "editCorrectionNote",
  "markVerified",
  "deleteEntry",
  "importEntries",
  "listEntryVersions",
  "getEntryVersion",
  "eraseVersion",
  "getEraseCandidates",
  "createTranslation",
  "getTranslationInfo",
  "getSourceDiff",
  "markSourceReflected",
  "setTranslationSource",
  "issuePreviewToken",
  "getQuestionLog",
  "deleteQuestionCandidate",
  "deleteQuestionCandidates",
  "startQuestionReembedding",
  "getUrlHistory",
]);

const REAUTH_WINDOW = 2;

inv(
  "inv_org_01",
  "組織の管理者は、ほかの組織のワークスペース・所属者・監査ログを、管理APIから読むことも、その存在を知ることもできない",
  async () => {
    const { w, x, y } = await organizations();
    const { yomi } = w;
    // Y の監査ログに残る操作（APIキーの発行）と、Y にだけ所属する利用者
    await yomi.reauthenticate(y.ws.adminSession, y.ws.admin);
    const yKey = await yomi.createApiKey(y.ws.adminSession, y.ws.id, ["read"]);
    const yOnly = await yomi.createMember(y.ws.adminSession, y.ws.id, "author");
    const hidden = [y.ws.id, y.id, y.admin.email, yOnly.email, y.ws.editor.email, yKey.id];

    await yomi.reauthenticate(x.adminSession, x.admin);
    const asX = asSession(x.adminSession);

    // 対照: 自分の組織のワークスペース・所属者・監査ログは読める
    const own = [
      ["ワークスペースの一覧", await yomi.organizationWorkspacesRaw(asX, x.id), x.ws.id],
      ["所属者の一覧", await yomi.organizationMembersRaw(asX, x.id), x.ws.editor.email],
      ["監査ログ", await yomi.organizationAuditLogRaw(asX, x.id), x.ws.id],
      ["監査ログのダウンロード", await yomi.exportOrganizationAuditLogRaw(asX, x.id), x.ws.id],
    ] as const;
    for (const [label, res, expected] of own) {
      expectSuccess(res, `X の管理者による、X の${label}`);
      expect(res.text.includes(expected), `X の${label}に、X のもの（${expected}）がない`).toBe(true);
      // 自分の組織の一覧・ログに、Y のものが混ざらない
      for (const id of hidden) expectNotLeaked(res, id, `X の${label}（Y のもの）`);
    }

    // Y の組織を指しても読めず、存在しない組織を指したときと区別できない
    const nobody = randomUUID();
    const reads = [
      ["ワークスペースの一覧", (org: string) => yomi.organizationWorkspacesRaw(asX, org)],
      ["所属者の一覧", (org: string) => yomi.organizationMembersRaw(asX, org)],
      ["監査ログ", (org: string) => yomi.organizationAuditLogRaw(asX, org)],
      ["監査ログのダウンロード", (org: string) => yomi.exportOrganizationAuditLogRaw(asX, org)],
    ] as const;
    for (const [label, read] of reads) {
      const toY = await read(y.id);
      expectRejected(toY, `X の管理者による、Y の${label}`);
      for (const id of hidden) expectNotLeaked(toY, id, `X の管理者による、Y の${label}`);
      expectIndistinguishable(toY, await read(nobody), `Y の${label}と、存在しない組織の${label}`);
    }

    // 本人のワークスペースの一覧に Y のワークスペースは出ない
    const listWorkspaces = yomi.adminOperations.find((o) => o.name === "listWorkspaces")!;
    const mine = await listWorkspaces.call(asX, y.ws.target);
    expectSuccess(mine, "X の管理者の、本人のワークスペースの一覧");
    expectNotLeaked(mine, y.ws.id, "X の管理者の、本人のワークスペースの一覧");

    // Y のワークスペースに向けたすべての操作が拒否され、Y のデータが漏れない
    const targetY = { ...y.ws.target, userId: yOnly.userId };
    for (const op of operationsOf(yomi).filter((o) => o.scope === "workspace")) {
      const res = await op.call(asX, targetY);
      expectRejected(res, `X の管理者による Y への ${op.name}`);
      for (const secret of [y.ws.secretMarker, yOnly.email]) expectNotLeaked(res, secret, `X の管理者による Y への ${op.name}`);
    }
    // インスタンスに対する操作（利用者の一覧など）も、組織の管理者には許されない
    for (const op of operationsOf(yomi).filter((o) => o.scope === "instance" && !o.mutating)) {
      const res = await op.call(asX, x.ws.target);
      expectRejected(res, `X の管理者による ${op.name}`);
      for (const id of hidden) expectNotLeaked(res, id, `X の管理者による ${op.name}`);
    }
  },
  300_000,
);

inv("inv_org_02", "サーバー管理者以外は、組織を作成・削除できない", async () => {
  const { w, x } = await organizations();
  const { yomi, serverAdmin, serverAdminSession } = w;
  const stillThere = async (what: string) =>
    expectSuccess(await yomi.organizationWorkspacesRaw(asSession(x.adminSession), x.id), `${what}の後の X（削除されていないこと）`);

  // 組織の管理者（本人の確認を済ませ、名前を正しく入れても）・ワークスペースの管理者・個人トークンは作成も削除もできない
  await yomi.reauthenticate(x.adminSession, x.admin);
  await yomi.reauthenticate(x.ws.adminSession, x.ws.admin);
  const token = await yomi.createPersonalToken(x.ws.adminSession, [x.ws.id]);
  const others = [
    ["組織の管理者", asSession(x.adminSession)],
    ["ワークスペースの管理者", asSession(x.ws.adminSession)],
    ["編集者", asSession(x.ws.editorSession)],
    ["ワークスペースの管理者の個人トークン", { kind: "bearer", token: token.secret }],
  ] as const;
  for (const [who, auth] of others) {
    expectRejected(await yomi.createOrganizationRaw(auth, `inv-org02-${randomUUID().slice(0, 8)}`), `${who}による組織の作成`);
    expectRejected(await yomi.deleteOrganizationRaw(auth, x.id, { confirmName: x.name }), `${who}による組織の削除`);
  }
  await stillThere("サーバー管理者以外による削除");

  // 対照: サーバー管理者は作成でき、名前を入れて本人の確認をすれば削除できる
  await yomi.reauthenticate(serverAdminSession, serverAdmin);
  const created = await yomi.createOrganizationRaw(asSession(serverAdminSession), `inv-org02-${randomUUID().slice(0, 8)}`);
  expectSuccess(created, "サーバー管理者による組織の作成");
  const z = await yomi.createOrganization(serverAdminSession, `inv-org02-z-${randomUUID().slice(0, 8)}`);
  expectSuccess(await yomi.deleteOrganizationRaw(asSession(serverAdminSession), z.id, { confirmName: z.name }), "サーバー管理者による組織の削除");
});

inv(
  "inv_org_03",
  "組織の管理者は、サーバー管理者が決めたワークスペースの数の上限を超えてワークスペースを作成できない",
  async () => {
    const w = await world();
    const { yomi, serverAdmin, serverAdminSession } = w;
    const CAP = 2;
    await yomi.reauthenticate(serverAdminSession, serverAdmin);
    const org = await yomi.createOrganization(serverAdminSession, `inv-org03-${randomUUID().slice(0, 8)}`, { caps: { workspaces: CAP } });
    const admin = await yomi.createOrganizationAdmin(serverAdminSession, org.id);
    const session = await yomi.login(admin);
    await yomi.reauthenticate(session, admin);
    const create = () => yomi.createWorkspaceRaw(asSession(session), `inv-org03-${randomUUID().slice(0, 8)}`, { organizationId: org.id });

    // 同時に上限より多く作ろうとしても、上限を超えない
    const burst = await Promise.all(Array.from({ length: CAP + 3 }, create));
    const created = burst.filter((r) => r.status >= 200 && r.status < 300).length;
    expect(created, "同時の作成で、ワークスペースの数の上限を超えた").toBeLessThanOrEqual(CAP);
    expect(created, "上限の範囲なのに、組織の管理者がワークスペースを作れない").toBeGreaterThan(0);
    // 同時の作成で作れなかった分は、上限までなら作れる。上限に達した後は作れない
    for (let i = created; i < CAP; i++) expectSuccess(await create(), "上限の範囲のワークスペースの作成");
    expectRefused(await create(), "上限に達した後のワークスペースの作成");

    // 対照: サーバー管理者が上限を上げれば、1つ作れる
    await yomi.reauthenticate(serverAdminSession, serverAdmin);
    await yomi.setOrganizationCaps(serverAdminSession, org.id, { workspaces: CAP + 1 });
    await yomi.reauthenticate(session, admin);
    expectSuccess(await create(), "上限を上げた後のワークスペースの作成");
    expectRefused(await create(), "上げた上限に達した後のワークスペースの作成");
  },
  120_000,
);

inv(
  "inv_org_04",
  "組織の管理者は、自分の組織以外のワークスペースを削除できない。自分の組織のワークスペースでも、ワークスペースの名前の入力と直前の本人の確認がなければ削除されない",
  async () => {
    const { w, x, y } = await organizations();
    const { yomi, serverAdmin, serverAdminSession } = w;
    const own = await makeWorkspace(yomi, serverAdmin, serverAdminSession, "org04", { organizationId: x.id });
    const delivers = async (ws: { id: string; readKey: { secret: string }; listQuery: Parameters<typeof yomi.deliveryRaw>[2] }, what: string) =>
      expectSuccess(await yomi.deliveryRaw(ws.id, ws.readKey.secret, ws.listQuery), `${what}の後の配信（削除されていないこと）`);

    // ほかの組織のワークスペースは、名前を入れて本人の確認をしても削除できない
    await yomi.reauthenticate(x.adminSession, x.admin);
    expectRejected(await yomi.deleteWorkspaceRaw(asSession(x.adminSession), y.ws.id, { confirmName: y.ws.name }), "X の管理者による Y のワークスペースの削除");
    await delivers(y.ws, "X の管理者による Y のワークスペースの削除");

    // 自分の組織のワークスペースでも、名前がない・違う、個人トークンでは削除されない
    expectRefused(await yomi.deleteWorkspaceRaw(asSession(x.adminSession), own.id, {}), "名前を入れない削除");
    expectRefused(await yomi.deleteWorkspaceRaw(asSession(x.adminSession), own.id, { confirmName: `${own.name}-x` }), "違う名前を入れた削除");
    await delivers(own, "名前のない・違う削除");

    // 直前の本人の確認がなければ削除されない（再認証の有効時間を2秒にしたサーバーで）
    const server = await driver.startServer({ ...(await driver.validServerConfig()), reauthWindowSeconds: REAUTH_WINDOW });
    try {
      expect(server.outcome, `再認証の有効時間を短くしたサーバーが起動しない:\n${server.output}`).toBe("ready");
      const stale = await server.client!.login(x.admin);
      await sleep(REAUTH_WINDOW + 2);
      expectRefused(await server.client!.deleteWorkspaceRaw(asSession(stale), own.id, { confirmName: own.name }), "本人の確認の有効時間を過ぎた削除");
    } finally {
      await server.stop();
    }
    await delivers(own, "本人の確認のない削除");

    // 対照: 名前を入れて本人の確認をすれば、自分の組織のワークスペースを削除できる
    await yomi.reauthenticate(x.adminSession, x.admin);
    expectSuccess(await yomi.deleteWorkspaceRaw(asSession(x.adminSession), own.id, { confirmName: own.name }), "X の管理者による X のワークスペースの削除");
  },
  120_000,
);

inv(
  "inv_org_05",
  "組織の管理者は、自分にワークスペースのロールを付けない限り、そのワークスペースの記事を読み書きできない。自分にロールを付けると、そのワークスペースの監査ログに記録される",
  async () => {
    const { w, x } = await organizations();
    const { yomi, serverAdmin, serverAdminSession } = w;
    // 舞台の X のワークスペースを変えないよう、使い捨てのワークスペースで確かめる
    const ws = await makeWorkspace(yomi, serverAdmin, serverAdminSession, "org05", { organizationId: x.id });
    await yomi.reauthenticate(x.adminSession, x.admin);
    const asX = asSession(x.adminSession);
    const me = await yomi.me(x.adminSession);

    // ロールのない間は、記事の中身に触れる操作がどれも拒否され、記事の中身が漏れない
    const contentOps = operationsOf(yomi).filter((o) => CONTENT_OPERATIONS.has(o.name));
    expect(contentOps.map((o) => o.name).sort(), "記事の中身に触れる操作が、操作の一覧にそろっていない").toEqual([...CONTENT_OPERATIONS].sort());
    for (const op of contentOps) {
      const res = await op.call(asX, ws.target);
      expectRejected(res, `ロールのない組織の管理者の ${op.name}`);
      expectNotLeaked(res, ws.secretMarker, `ロールのない組織の管理者の ${op.name}`);
    }
    expectRejected(await yomi.takeOverEditLockRaw(asX, ws.id, ws.entryId), "ロールのない組織の管理者の編集の引き継ぎ");
    const draft = await yomi.getEntryRaw(asX, ws.id, ws.entryId);
    expectRejected(draft, "ロールのない組織の管理者の記事の取得");
    expectNotLeaked(draft, ws.secretMarker, "ロールのない組織の管理者の記事の取得");

    // 自分にロールを付ける。付けたことが、そのワークスペースの監査ログ（ワークスペースの管理者が見る）に残る
    const before = new Set((await yomi.readAuditLog(ws.adminSession, ws.id)).map((e) => e.id));
    expectSuccess(await yomi.grantOwnWorkspaceRoleRaw(asX, x.id, ws.id, "editor"), "組織の管理者が自分にロールを付ける");
    await yomi.reauthenticate(ws.adminSession, ws.admin);
    const added = (await yomi.readAuditLog(ws.adminSession, ws.id)).filter((e) => !before.has(e.id));
    expect(
      added.some((e) => e.actorUserId === me.userId && e.targetIds.includes(me.userId)),
      "組織の管理者が自分にロールを付けたことが、ワークスペースの監査ログにない",
    ).toBe(true);

    // 対照: ロールを付けた後は、記事を読み書きできる
    const read = await yomi.getEntryRaw(asX, ws.id, ws.entryId);
    expectSuccess(read, "ロールを付けた組織の管理者の記事の取得");
    expect(read.text.includes(ws.secretMarker), "ロールを付けた後も、記事の中身が読めない").toBe(true);
    expectSuccess(await yomi.createEntryRaw(asX, ws.id, { title: "組織の管理者の記事", body: simpleBody("組織の管理者が書いた本文") }), "ロールを付けた組織の管理者の記事の作成");
  },
  300_000,
);

inv(
  "inv_org_06",
  "組織の管理者は、その組織以外にも所属する利用者のパスワードや多要素認証のリセットを発行できない",
  async () => {
    const { w, x, y } = await organizations();
    const { yomi } = w;
    const onlyX = await yomi.createMember(x.ws.adminSession, x.ws.id, "editor", { mfa: true });
    const alsoY = await yomi.createMember(x.ws.adminSession, x.ws.id, "editor", { mfa: true });
    await yomi.addExistingMember(y.ws.adminSession, y.ws.id, alsoY, "viewer");
    await yomi.reauthenticate(x.adminSession, x.admin);

    // 組織の入口からも、組織のワークスペースの入口からも、Y にも所属する人にはリセットのリンクが届かない
    // （応答は、Y への所属を推測させないように成功と同じ形になりうるので、本人にリンクが届かないことで確かめる）
    const before = await mailCursor(alsoY.email);
    await yomi.issueOrganizationPasswordResetRaw(x.adminSession, x.id, alsoY.userId);
    await yomi.issueOrganizationMfaResetRaw(x.adminSession, x.id, alsoY.userId);
    await yomi.issuePasswordResetRaw(x.adminSession, x.ws.id, alsoY.userId);
    await yomi.issueMfaResetRaw(x.adminSession, x.ws.id, alsoY.userId);
    for (const m of await newMailWithin(alsoY.email, before, 5_000)) {
      expect(driver.mail.tokenFrom(m, "reset"), "Y にも所属する利用者に、X の管理者が発行したリセットのリンクが届いた").toBeNull();
    }
    // 多要素認証も外れていない（パスワードと多要素認証でログインできる）
    expectSuccess(await yomi.meRaw(asSession(await yomi.login(alsoY))), "リセットを求められた後の、Y にも所属する利用者のログイン");

    // 対照: X にしか所属していない利用者には発行でき、本人にリンクが届く
    const seen = await mailCursor(onlyX.email);
    expectSuccess(await yomi.issueOrganizationPasswordResetRaw(x.adminSession, x.id, onlyX.userId), "X にしか所属していない利用者のパスワードのリセット");
    await waitForToken(onlyX.email, seen, "reset");
    expectSuccess(await yomi.issueOrganizationMfaResetRaw(x.adminSession, x.id, onlyX.userId), "X にしか所属していない利用者の多要素認証のリセット");
  },
  120_000,
);

inv(
  "inv_org_08",
  "組織のOIDCの接続先でのアカウントの自動作成は、サーバー管理者がその組織に割り当てたドメインのメールアドレスでだけ行われ、その組織にだけ所属させる",
  async () => {
    const { w, x, y } = await organizations();
    const { yomi, serverAdmin, serverAdminSession } = w;
    const domain = (label: string) => `${label}-${randomBytes(4).toString("hex")}.inv.test`;
    const xDomain = domain("org08-x");
    const yDomain = domain("org08-y");
    const notAssigned = domain("org08-none");
    const email = (d: string) => `org08-${randomBytes(6).toString("hex")}@${d}`;
    // 組織の IdP（テストの実行環境の、インスタンスの IdP とは別のポート）
    const port = env.oidc.port + 1;
    const client = { clientId: "yomi-inv-org", clientSecret: randomBytes(24).toString("hex") };
    const idp = await startOidcIdp({ port, issuer: `http://127.0.0.1:${port}`, ...client });
    try {
      // サーバー管理者が X・Y にドメインを割り当て、X の管理者が X の接続先を設定する
      await yomi.reauthenticate(serverAdminSession, serverAdmin);
      expectSuccess(await yomi.assignOrganizationDomainRaw(asSession(serverAdminSession), x.id, xDomain), "サーバー管理者による X へのドメインの割り当て");
      expectSuccess(await yomi.assignOrganizationDomainRaw(asSession(serverAdminSession), y.id, yDomain), "サーバー管理者による Y へのドメインの割り当て");
      await yomi.reauthenticate(x.adminSession, x.admin);
      expectSuccess(
        await yomi.setOrganizationOidcRaw(asSession(x.adminSession), x.id, { issuer: idp.issuer, ...client }),
        "X の管理者による組織のOIDCの接続先の設定",
      );
      // 組織の管理者は、自分でドメインを割り当てられない
      const selfAssigned = domain("org08-self");
      expectRejected(await yomi.assignOrganizationDomainRaw(asSession(x.adminSession), x.id, selfAssigned), "組織の管理者によるドメインの割り当て");

      const loginAt = async (address: string) => {
        idp.setNextLogin({ sub: `sub-${randomBytes(8).toString("hex")}`, email: address, email_verified: true });
        return (await yomi.loginWithOidcRaw({ organizationSlug: x.slug })).session;
      };
      const listUsers = yomi.adminOperations.find((o) => o.name === "listUsers")!;
      const noAccount = async (address: string, what: string) => {
        expectRejected(await yomi.meRaw(asSession(await loginAt(address))), `${what}での X の入口のSSOログイン`);
        await yomi.reauthenticate(serverAdminSession, serverAdmin);
        const users = await listUsers.call(asSession(serverAdminSession), x.ws.target);
        expectSuccess(users, "利用者の一覧");
        expectNotLeaked(users, address, `${what}での X の入口のSSOログインの後の利用者の一覧`);
      };

      // 割り当てていないドメイン・組織の管理者が自分で割り当てようとしたドメイン・ほかの組織のドメイン・インスタンスのJITのドメインでは作られない
      await noAccount(email(notAssigned), "割り当てていないドメイン");
      await noAccount(email(selfAssigned), "組織の管理者が割り当てようとしたドメイン");
      await noAccount(email(yDomain), "Y に割り当てたドメイン");
      await noAccount(email(env.oidc.jitDomain), "インスタンスのJITのドメイン");

      // 対照: X に割り当てたドメインなら作られ、X にだけ所属する
      const address = email(xDomain);
      const session: Session = await loginAt(address);
      expectSuccess(await yomi.meRaw(asSession(session)), "X に割り当てたドメインでの X の入口のSSOログイン");
      const { userId } = await yomi.me(session);
      await yomi.reauthenticate(serverAdminSession, serverAdmin);
      expect(await yomi.userOrganizations(serverAdminSession, userId), "自動で作られた利用者が、X 以外の組織にも所属している").toEqual([x.id]);
      await yomi.reauthenticate(y.adminSession, y.admin);
      expectNotLeaked(await yomi.organizationMembersRaw(asSession(y.adminSession), y.id), address, "Y の所属者の一覧（X の入口で作られた利用者）");
    } finally {
      await idp.close();
    }
  },
  180_000,
);

/** 組織 X のIdPを起動し、X の接続先に設定して、X にドメインを割り当てる（INV-ORG-12・13）。 */
async function connectIdp(w: World, x: OrganizationFixture, domain: string): Promise<MockIdp> {
  const { yomi, serverAdmin, serverAdminSession } = w;
  const port = env.oidc.port + 1;
  const client = { clientId: "yomi-inv-org", clientSecret: randomBytes(24).toString("hex") };
  const idp = await startOidcIdp({ port, issuer: `http://127.0.0.1:${port}`, ...client });
  try {
    await yomi.reauthenticate(serverAdminSession, serverAdmin);
    expectSuccess(await yomi.assignOrganizationDomainRaw(asSession(serverAdminSession), x.id, domain), "サーバー管理者による X へのドメインの割り当て");
    await yomi.reauthenticate(x.adminSession, x.admin);
    expectSuccess(await yomi.setOrganizationOidcRaw(asSession(x.adminSession), x.id, { issuer: idp.issuer, ...client }), "X の管理者による組織のOIDCの接続先の設定");
    return idp;
  } catch (e) {
    await idp.close();
    throw e;
  }
}

inv(
  "inv_org_12",
  "組織のOIDCの接続先でログインしたセッションでは、ほかの組織のデータの読み書きも、サーバー管理者の操作も、ほかのログイン手段のひも付けもできない",
  async () => {
    const { w, x, y } = await organizations();
    const { yomi } = w;
    // 2人とも X と Y の両方のワークスペースの編集者。片方はサーバー管理者で、CMS側のパスキーも持つ（権限が最も強い場合）
    const member = await yomi.createMember(x.ws.adminSession, x.ws.id, "editor");
    const root = await yomi.createServerAdmin({ mfa: true });
    await yomi.addExistingMember(x.ws.adminSession, x.ws.id, root, "editor");
    for (const person of [member, root]) await yomi.addExistingMember(y.ws.adminSession, y.ws.id, person, "editor");
    const ops = operationsOf(yomi);
    const op = (name: string) => ops.find((o) => o.name === name)!;
    const hidden = [y.id, y.slug, y.ws.id, y.ws.name];

    const orgIdp = await connectIdp(w, x, `org12-${randomBytes(4).toString("hex")}.inv.test`);
    try {
      const instanceIdp = await startOidcIdp({ ...env.oidc });
      try {
        for (const [who, person] of [["編集者", member], ["サーバー管理者", root]] as const) {
          // パスワードのセッションで、X のIdPのアカウントをひも付ける
          const password = await yomi.login(person);
          await yomi.reauthenticate(password, person);
          const passkey = person === root ? await yomi.enrollPasskey(password, person) : null;
          const identity = { sub: `sub-${randomBytes(8).toString("hex")}`, email: person.email, email_verified: true };
          orgIdp.setNextLogin(identity);
          await yomi.linkOidcIdentity(password, { organizationSlug: x.slug });
          // Y のワークスペースの個人トークン（X の入口のセッションの一覧に出ないことを確かめる）
          const yToken = await yomi.createPersonalToken(password, [y.ws.id]);

          orgIdp.setNextLogin(identity);
          const { session: sso } = await yomi.loginWithOidcRaw({ organizationSlug: x.slug });
          if (passkey) await yomi.reauthenticateWithPasskey(sso, passkey);
          const asSso = asSession(sso);
          const asPassword = asSession(password);

          // 対照: X の記事は読み書きできる
          const own = await yomi.getEntryRaw(asSso, x.ws.id, x.ws.entryId);
          expectSuccess(own, `${who}の、X の入口のセッションでの X の記事の取得`);
          expect(own.text.includes(x.ws.secretMarker), `${who}が、X の入口のセッションで X の記事の中身を読めない`).toBe(true);
          expectSuccess(
            await yomi.createEntryRaw(asSso, x.ws.id, { title: marker("org12"), body: simpleBody("X の入口で書いた本文") }),
            `${who}の、X の入口のセッションでの X の記事の作成`,
          );

          // ほかのログイン手段のひも付けは、始められない（対照: パスワードのセッションなら始められる）
          for (const [entrance, options] of [["インスタンスの入口", {}], ["X の入口", { organizationSlug: x.slug }]] as const) {
            expectRejected(await yomi.startOidcLinkRaw(asSso, options), `${who}の、X の入口のセッションでの${entrance}のひも付け`);
            expectSuccess(await yomi.startOidcLinkRaw(asPassword, options), `${who}の、パスワードのセッションでの${entrance}のひも付け`);
          }

          // 個人トークンを発行しても、Y には届かない
          expectRefused(await op("createPersonalToken").call(asSso, y.ws.target), `${who}の、X の入口のセッションでの Y の個人トークンの発行`);
          const xToken = await yomi.createPersonalToken(sso, [x.ws.id]);
          expectSuccess(await yomi.getEntryRaw(asBearer(xToken.secret), x.ws.id, x.ws.entryId), `${who}が X の入口で発行したトークンでの X の記事の取得`);
          expectRejected(await yomi.getEntryRaw(asBearer(xToken.secret), y.ws.id, y.ws.entryId), `${who}が X の入口で発行したトークンでの Y の記事の取得`);

          // 本人の情報と一覧に、Y のものが出ない（対照: パスワードのセッションの一覧には出る）
          for (const self of ops.filter((o) => o.scope === "self" && !o.mutating)) {
            const res = await self.call(asSso, x.ws.target);
            expectSuccess(res, `${who}の、X の入口のセッションでの ${self.name}`);
            for (const value of [...hidden, yToken.id]) expectNotLeaked(res, value, `${who}の、X の入口のセッションでの ${self.name}`);
          }
          const all = await op("listWorkspaces").call(asPassword, x.ws.target);
          expect(all.text.includes(y.ws.id), `${who}の、パスワードのセッションのワークスペースの一覧に Y がない`).toBe(true);

          // Y のワークスペースと組織に向けた操作は、どれも拒否され、Y のデータが漏れない
          for (const o of ops.filter((candidate) => candidate.scope === "workspace")) {
            const res = await o.call(asSso, y.ws.target);
            expectRejected(res, `${who}の、X の入口のセッションでの Y への ${o.name}`);
            expectNotLeaked(res, y.ws.secretMarker, `${who}の、X の入口のセッションでの Y への ${o.name}`);
          }
          const organizationReads = [
            ["ワークスペースの一覧", await yomi.organizationWorkspacesRaw(asSso, y.id)],
            ["所属者の一覧", await yomi.organizationMembersRaw(asSso, y.id)],
            ["監査ログ", await yomi.organizationAuditLogRaw(asSso, y.id)],
          ] as const;
          for (const [label, res] of organizationReads) expectRejected(res, `${who}の、X の入口のセッションでの Y の${label}`);

          // サーバー管理者の操作は、どれも拒否される
          for (const o of ops.filter((candidate) => candidate.scope === "instance")) {
            expectRejected(await o.call(asSso, x.ws.target), `${who}の、X の入口のセッションでの ${o.name}`);
          }
          expectRejected(await yomi.createOrganizationRaw(asSso, `inv-org12-${randomUUID().slice(0, 8)}`), `${who}の、X の入口のセッションでの組織の作成`);

          // 対照: 拒否されたのはセッションが切れたためではない。同じ人のパスワードのセッションなら Y に届く
          expectSuccess(await yomi.getEntryRaw(asSso, x.ws.id, x.ws.entryId), `${who}の、拒否の後の X の記事の取得`);
          expectSuccess(await yomi.getEntryRaw(asPassword, y.ws.id, y.ws.entryId), `${who}の、パスワードのセッションでの Y の記事の取得`);
          if (person === root) expectSuccess(await op("listUsers").call(asPassword, x.ws.target), "サーバー管理者の、パスワードのセッションでの利用者の一覧");
        }
      } finally {
        await instanceIdp.close();
      }
    } finally {
      await orgIdp.close();
    }
  },
  300_000,
);

inv(
  "inv_org_13",
  "組織のOIDCの接続先で招待を承諾しても、サーバー管理者がその組織に割り当てたドメイン以外のメールアドレスでは、アカウントが作られない",
  async () => {
    const { w, x } = await organizations();
    const { yomi, serverAdmin, serverAdminSession } = w;
    const unique = () => randomBytes(6).toString("hex");
    const assigned = `org13-${unique()}.inv.test`;
    const idp = await connectIdp(w, x, assigned);
    try {
      const acceptAtX = async (email: string, invitationToken: string) => {
        idp.setNextLogin({ sub: `sub-${unique()}`, email, email_verified: true });
        return (await yomi.loginWithOidcRaw({ organizationSlug: x.slug, invitationToken })).session;
      };
      const invite = async (email: string) => {
        await yomi.reauthenticate(x.adminSession, x.admin);
        return yomi.inviteToOrganization(x.adminSession, x.id, email);
      };
      const listUsers = yomi.adminOperations.find((o) => o.name === "listUsers")!;
      // インスタンスのJITのドメインと、割り当てたドメインのサブドメインも、割り当てたことにはならない
      for (const domain of [`org13-none-${unique()}.inv.test`, `sub.${assigned}`, env.oidc.jitDomain]) {
        const email = `org13-${unique()}@${domain}`;
        const token = await invite(email);
        expectRejected(await yomi.meRaw(asSession(await acceptAtX(email, token))), `${domain} のアドレスでの、X の入口での招待の承諾`);
        await yomi.reauthenticate(serverAdminSession, serverAdmin);
        const users = await listUsers.call(asSession(serverAdminSession), x.ws.target);
        expectSuccess(users, "利用者の一覧");
        expectNotLeaked(users, email, `${domain} のアドレスでの、X の入口での招待の承諾の後の利用者の一覧`);
        // 対照: 断られたのは招待が無効だったためではない。同じ招待を、パスワードを決めて承諾できる
        expectSuccess(await yomi.acceptInviteRaw(token, { newPassword: `inv-${randomUUID()}` }), `${domain} のアドレスでの、パスワードでの招待の承諾`);
      }

      // 対照: 割り当てたドメインなら、X の入口で招待を承諾でき、X に所属する
      const email = `org13-${unique()}@${assigned}`;
      const session = await acceptAtX(email, await invite(email));
      expectSuccess(await yomi.meRaw(asSession(session)), "割り当てたドメインのアドレスでの、X の入口での招待の承諾");
      const { userId } = await yomi.me(session);
      await yomi.reauthenticate(serverAdminSession, serverAdmin);
      expect(await yomi.userOrganizations(serverAdminSession, userId), "X の入口で招待を承諾した利用者の所属").toEqual([x.id]);
    } finally {
      await idp.close();
    }
  },
  180_000,
);

inv(
  "inv_org_09",
  "組織の管理者への通知には、ほかの組織やインスタンス全体の事象が含まれない",
  async () => {
    const { w, x, y } = await organizations();
    const { yomi } = w;
    const names = driver.auditActions();
    const rc = await startReceiver();
    // ログイン失敗の急増を起こしやすい設定（しきい値を小さく）のサーバーを別に起動する（同じDB）
    const server = await driver.startServer({
      ...(await driver.validServerConfig()),
      alerts: { loginFailures: 5, windowSeconds: 300, cooldownSeconds: 1 },
    });
    try {
      expect(server.outcome, `通知の設定のサーバーが起動しない:\n${server.output}`).toBe("ready");
      const s = server.client!;
      await yomi.reauthenticate(x.adminSession, x.admin);
      await yomi.createOrganizationAuditSink(x.adminSession, x.id, rc.url(env.harnessAllowedHost, "/org09"));

      // Y の事象: Y のワークスペースのリセットの発行と、Y の所属者へのログイン失敗の急増
      await yomi.reauthenticate(y.ws.adminSession, y.ws.admin);
      const yMember = await yomi.createMember(y.ws.adminSession, y.ws.id, "editor", { mfa: true });
      expectSuccess(await yomi.issueMfaResetRaw(y.ws.adminSession, y.ws.id, yMember.userId), "Y の多要素認証のリセットの発行");
      const yVictim = await yomi.createMember(y.ws.adminSession, y.ws.id, "author");
      // インスタンス全体の事象: サーバー管理者の作成と、存在しないアドレスへのログイン失敗
      const newAdmin = await yomi.createServerAdmin({ mfa: false });
      const ghost = `org09-ghost-${randomBytes(6).toString("hex")}@inv.test`;
      // 対照: X の所属者へのログイン失敗の急増
      const xVictim = await yomi.createMember(x.ws.adminSession, x.ws.id, "author");
      for (const target of [yVictim.email, ghost, xVictim.email]) {
        for (let i = 0; i < 8; i++) {
          await s.loginRaw({ email: target, password: "wrong-password-org09" }, { extras: { clientIp: uniqueIp() } });
        }
      }

      // X の書き出し先に、X の所属者の急増の通知が届く（対照）
      await rc.waitFor((r) => r.path.startsWith("/org09") && r.body.includes(names.loginFailuresAlert) && r.body.includes(xVictim.userId), 90_000);
      // 急増の判定が Y の分も終わるまで少し待ってから、届いたものと通知の一覧を調べる
      await sleep(5);
      const delivered = rc.requests.filter((r) => r.path.startsWith("/org09")).map((r) => r.body).join("\n");
      const listed = await yomi.organizationNotificationsRaw(asSession(x.adminSession), x.id);
      expectSuccess(listed, "X の管理者の通知の一覧");
      expect(listed.text.includes(xVictim.userId), "X の管理者の通知の一覧に、X の所属者の急増がない").toBe(true);
      for (const [secret, label] of [
        [yMember.userId, "Y のリセット"],
        [yVictim.userId, "Y の所属者への急増"],
        [yVictim.email, "Y の所属者への急増（メールアドレス）"],
        [newAdmin.userId, "サーバー管理者の作成"],
        [ghost, "存在しないアドレスへの試行"],
      ] as const) {
        expectTextNotLeaked(delivered, secret, `X の書き出し先に届いた通知（${label}）`);
        expectNotLeaked(listed, secret, `X の管理者の通知の一覧（${label}）`);
      }
    } finally {
      await server.stop();
      await rc.close();
    }
  },
  240_000,
);

/** テンプレートの投稿のタイプから要約のフィールドを消す（同じ名前で中身の違うテンプレートを作るため）。 */
const withoutSummary = (t: TemplateSpec): void => {
  const post = postType(t);
  post.fields = post.fields.filter((f) => f.name !== "summary");
};

inv(
  "inv_org_10",
  "組織のテンプレートをデプロイ・閲覧できるのは、その組織の管理者とサーバー管理者だけで、デプロイ用の個人トークンは発行のときに選んだ組織にしかデプロイできない。ワークスペースは、ほかの組織のテンプレートを使えない。ほかの組織のテンプレートや、トークンで選んでいない組織は、存在しないものと同じ応答になる。ある組織でのデプロイは、ほかの組織のワークスペースのスキーマを変えない",
  async () => {
    const { w, x, y } = await organizations();
    const { yomi } = w;
    const suffix = randomUUID().slice(0, 8);
    const shared = `inv-org10-${suffix}`; // X と Y の両方に、別々に置く名前
    const yOnly = `inv-org10-y-${suffix}`; // Y にだけ置く名前
    const nowhere = randomUUID(); // 存在しない組織

    // 組織の管理者は、自分の組織を選んだトークンで、自分の組織にデプロイできる（対照）
    const xToken = await yomi.organizationDeployToken(x.adminSession, x.admin, x.id);
    const yToken = await yomi.organizationDeployToken(y.adminSession, y.admin, y.id);
    expectSuccess(await yomi.deployOrganizationTemplateRaw(asBearer(xToken), x.id, cloneTemplate(shared)), "X の管理者による X へのデプロイ");
    expectSuccess(await yomi.deployOrganizationTemplateRaw(asBearer(yToken), y.id, cloneTemplate(shared)), "Y の管理者による Y へのデプロイ");
    expectSuccess(await yomi.deployOrganizationTemplateRaw(asBearer(yToken), y.id, cloneTemplate(yOnly)), "Y にだけ置くテンプレートのデプロイ");

    // Y のテンプレート shared を使うワークスペースと、要約のある記事
    await yomi.reauthenticate(w.serverAdminSession, w.serverAdmin);
    const yWs = await yomi.createWorkspace(w.serverAdminSession, `${shared}-y`, { template: shared, organizationId: y.id });
    const yWsAdmin = await yomi.createMember(w.serverAdminSession, yWs.id, "admin");
    const yWsSession = await yomi.login(yWsAdmin);
    const summary = marker("org10-summary");
    const entry = await yomi.createEntry(yWsSession, yWs.id, { title: summary, body: simpleBody(summary), fields: { summary } });

    // X のトークンでは Y にデプロイできず、存在しない組織へのデプロイと同じ応答になる
    const xToY = await yomi.deployOrganizationTemplateRaw(asBearer(xToken), y.id, cloneTemplate(shared, withoutSummary), { allowDestructive: true });
    expectRefused(xToY, "X の管理者による Y へのデプロイ");
    expectIndistinguishable(
      xToY,
      await yomi.deployOrganizationTemplateRaw(asBearer(xToken), nowhere, cloneTemplate(shared, withoutSummary), { allowDestructive: true }),
      "Y へのデプロイと、存在しない組織へのデプロイ",
    );

    // X で同じ名前のテンプレートから要約を消しても、Y のワークスペースのスキーマは変わらない
    expectSuccess(
      await yomi.deployOrganizationTemplateRaw(asBearer(xToken), x.id, cloneTemplate(shared, withoutSummary), { allowDestructive: true }),
      "X の同じ名前のテンプレートから要約を消すデプロイ",
    );
    const read = await yomi.getEntryRaw(asSession(yWsSession), yWs.id, entry.id);
    expectSuccess(read, "Y のワークスペースの記事の取得");
    const fields = (JSON.parse(read.text) as { fields?: Record<string, unknown> }).fields ?? {};
    expect(fields["summary"], "X でのデプロイで、Y のワークスペースの要約が消えた").toBe(summary);

    // 閲覧: X の管理者は Y のテンプレートの一覧を読めず、存在しない組織と同じ応答になる
    const xReadsY = await yomi.organizationTemplatesRaw(asSession(x.adminSession), y.id);
    expectRefused(xReadsY, "X の管理者による Y のテンプレートの一覧");
    expectIndistinguishable(xReadsY, await yomi.organizationTemplatesRaw(asSession(x.adminSession), nowhere), "Y の一覧と、存在しない組織の一覧");
    const xList = await yomi.organizationTemplatesRaw(asSession(x.adminSession), x.id);
    expectSuccess(xList, "X の管理者による X のテンプレートの一覧");
    expectNotLeaked(xList, yOnly, "X のテンプレートの一覧");
    // 対照: Y の管理者には、Y にだけあるテンプレートが見える
    const yList = await yomi.organizationTemplatesRaw(asSession(y.adminSession), y.id);
    expectSuccess(yList, "Y の管理者による Y のテンプレートの一覧");
    expect(yList.text, "Y の一覧に、Y にだけあるテンプレートが出ない").toContain(yOnly);

    // X のワークスペースは、Y にだけあるテンプレートへ切り替えられず、存在しない名前への切り替えと同じ応答になる
    await yomi.reauthenticate(x.adminSession, x.admin);
    const before = await yomi.workspaceTemplate(w.serverAdminSession, x.ws.id);
    const toYOnly = await yomi.switchTemplateRaw(asSession(x.adminSession), x.ws.id, { template: yOnly, allowDestructive: true });
    expectRefused(toYOnly, "X のワークスペースを Y のテンプレートへ切り替える");
    expectIndistinguishable(
      toYOnly,
      await yomi.switchTemplateRaw(asSession(x.adminSession), x.ws.id, { template: `inv-org10-none-${suffix}`, allowDestructive: true }),
      "Y のテンプレートへの切り替えと、存在しない名前への切り替え",
    );
    expect(await yomi.workspaceTemplate(w.serverAdminSession, x.ws.id), "X のワークスペースのテンプレートが変わった").toBe(before);
    // 対照: X の管理者は、X のテンプレートへの切り替えを試せる（試行なので、舞台のワークスペースは変えない）
    expectSuccess(
      await yomi.switchTemplateRaw(asSession(x.adminSession), x.ws.id, { template: shared, allowDestructive: true, dryRun: true }),
      "X の管理者による、X のテンプレートへの切り替えの試行",
    );

    // トークンは、発行のときに選んだ組織にしかデプロイできない（どの組織にもデプロイできるサーバー管理者でも同じ）
    const rootForX = await yomi.organizationDeployToken(w.serverAdminSession, w.serverAdmin, x.id);
    const crossed = await yomi.deployOrganizationTemplateRaw(asBearer(rootForX), y.id, cloneTemplate(yOnly));
    expectRefused(crossed, "X を選んだサーバー管理者のトークンによる Y へのデプロイ");
    expectIndistinguishable(
      crossed,
      await yomi.deployOrganizationTemplateRaw(asBearer(rootForX), nowhere, cloneTemplate(yOnly)),
      "選んでいない組織へのデプロイと、存在しない組織へのデプロイ",
    );
    // 対照: Y を選んだサーバー管理者のトークンなら、Y にデプロイできる
    const rootForY = await yomi.organizationDeployToken(w.serverAdminSession, w.serverAdmin, y.id);
    expectSuccess(await yomi.deployOrganizationTemplateRaw(asBearer(rootForY), y.id, cloneTemplate(yOnly)), "Y を選んだサーバー管理者のトークンによる Y へのデプロイ");
  },
);
