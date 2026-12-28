// 組織のSSO必須の約束: INV-ORG-14〜18（M5、13-security.md「OIDC/SSO」、2026-12-28）
//
// 舞台: テストごとに新しい組織を1つ作り、組織の擬似IdPをつなぐ。SSO必須にした組織をほかのテストと共有しないため。
// 組織の管理者は、組織の入口（組織のIdP）でログインし、CMS側のパスキーで確かめたセッション（stage.admin）を持つ。
// 拒否の確認には、必ず対照（有効にする前は届く、許される手段なら届く）を付ける。

import { randomBytes, randomUUID } from "node:crypto";
import { expect } from "vitest";
import { inv } from "./support/inv.js";
import { asBearer, asSession, driver, type Auth, type Member, type PasskeyHandle, type Session } from "./support/driver.js";
import { expectNotLeaked, expectRefused, expectRejected, expectSuccess } from "./support/assert.js";
import { simpleBody } from "./support/body.js";
import { env } from "./support/env.js";
import type { HttpResponse } from "./support/http.js";
import { startOidcIdp, type IdpClaims, type MockIdp } from "./support/oidc-idp.js";
import { operationsOf } from "./support/operations.js";
import { connectIdp, ORGANIZATION_CLIENT_ID } from "./support/organization-idp.js";
import { cloneTemplate } from "./support/template.js";
import { lazyWorld, makeOrganization, marker, sleep, type OrganizationFixture, type World } from "./support/world.js";

const world = lazyWorld();
const DAY_MS = 24 * 60 * 60 * 1000;
const fromNow = (ms: number): Date => new Date(Date.now() + ms);
const unique = (): string => randomBytes(6).toString("hex");

interface Stage {
  w: World;
  org: OrganizationFixture;
  /** 組織に割り当てたドメイン。 */
  domain: string;
  idp: MockIdp;
  /** 組織の管理者の、組織の入口のセッション。 */
  admin: Session;
  adminPasskey: PasskeyHandle;
  adminIdentity: IdpClaims;
}

/** 組織を作り、IdPをつなぎ、管理者を組織の入口でログインさせる。SSO必須はまだ無効。 */
async function withStage(label: string, body: (stage: Stage) => Promise<void>): Promise<void> {
  const w = await world();
  const org = await makeOrganization(w, label);
  const domain = `${label}-${unique()}.inv.test`;
  const idp = await connectIdp(w, org, domain);
  try {
    // 管理者は、パスワードのセッションでパスキーを登録し、組織のIdPのアカウントをひも付ける
    const adminPasskey = await w.yomi.enrollPasskey(org.adminSession, org.admin);
    const adminIdentity = await linkToOrganization(w, org, idp, org.admin, org.adminSession);
    const admin = await loginAtOrganization(w, org, idp, adminIdentity);
    await body({ w, org, domain, idp, admin, adminPasskey, adminIdentity });
  } finally {
    await idp.close();
  }
}

/** 本人のパスワードのセッションで、組織のIdPのアカウントをひも付ける。 */
async function linkToOrganization(w: World, org: OrganizationFixture, idp: MockIdp, person: Member, password: Session): Promise<IdpClaims> {
  await w.yomi.reauthenticate(password, person);
  const identity = { sub: `sub-${unique()}`, email: person.email, email_verified: true };
  idp.setNextLogin(identity);
  await w.yomi.linkOidcIdentity(password, { organizationSlug: org.slug });
  return identity;
}

/** 組織の入口でログインする。 */
async function loginAtOrganization(w: World, org: OrganizationFixture, idp: MockIdp, identity: IdpClaims): Promise<Session> {
  idp.setNextLogin(identity);
  const { session } = await w.yomi.loginWithOidcRaw({ organizationSlug: org.slug });
  expectSuccess(await w.yomi.meRaw(asSession(session)), "組織の入口でのログイン");
  return session;
}

/** 組織の管理者（組織の入口＋パスキー）が、SSO必須を有効にする。 */
async function requireSso(stage: Stage): Promise<void> {
  await stage.w.yomi.reauthenticateWithPasskey(stage.admin, stage.adminPasskey);
  expectSuccess(await stage.w.yomi.setSsoRequiredRaw(asSession(stage.admin), stage.org.id, true), "組織の入口でログインしパスキーで確かめた管理者による、SSO必須の有効化");
}

const readEntry = (stage: Stage, auth: Auth): Promise<HttpResponse> => stage.w.yomi.getEntryRaw(auth, stage.org.ws.id, stage.org.ws.entryId);

inv(
  "inv_org_14",
  "SSO必須の組織とそのワークスペースのデータは、その組織のOIDCの接続先でログインしたセッションと、そこで発行した個人トークンでしか読み書きできない。有効にする前からあるセッションとトークンも同じ。例外は、サーバー管理者と、期限内の例外に指定され、CMS側のパスキーで確かめた人だけ。配信API・回答API・MCPの読む道具に使う、ワークスペースのAPIキーは対象外",
  async () =>
    withStage("sso14", async (stage) => {
      const { w, org, idp } = stage;
      const { yomi } = w;
      const ws = org.ws;
      const ops = operationsOf(yomi);

      // ワークスペースの管理者（この組織のデータに最も広く届く人）。ほかの組織のワークスペース A にも所属する
      const person = ws.admin;
      const password = ws.adminSession;
      await yomi.addExistingMember(w.a.adminSession, w.a.id, person, "editor");
      // ワークスペースの管理者は、SSOのセッションではCMS側のパスキーがないと操作できない
      const personPasskey = await yomi.enrollPasskey(password, person);
      await yomi.reauthenticate(password, person);
      const passwordToken = await yomi.createPersonalToken(password, [ws.id], { scopes: ["read", "write"] });
      const otherToken = await yomi.createPersonalToken(password, [w.a.id]);
      const deployToken = await yomi.organizationDeployToken(org.adminSession, org.admin, org.id);

      // 例外に指定する人（TOTPだけを設定済み）と、IdPのアカウントをまだひも付けていない人
      const exempt = await yomi.createMember(password, ws.id, "editor", { mfa: true });
      const exemptSession = await yomi.login(exempt);
      const exemptOldToken = await yomi.createPersonalToken(exemptSession, [ws.id]);
      const unlinked = await yomi.createMember(password, ws.id, "editor");
      const unlinkedSession = await yomi.login(unlinked);

      const instanceIdp = await startOidcIdp({ ...env.oidc });
      try {
        // インスタンスの入口のSSOと、組織の入口のSSOの両方をひも付ける
        const instanceIdentity = { sub: `sub-${unique()}`, email: person.email, email_verified: true };
        await yomi.reauthenticate(password, person);
        instanceIdp.setNextLogin(instanceIdentity);
        await yomi.linkOidcIdentity(password);
        instanceIdp.setNextLogin(instanceIdentity);
        const { session: instanceSso } = await yomi.loginWithOidcRaw();
        await yomi.reauthenticateWithPasskey(instanceSso, personPasskey);
        const organizationSso = await loginAtOrganization(w, org, idp, await linkToOrganization(w, org, idp, person, password));

        const outside: [string, Auth][] = [
          ["パスワードのセッション", asSession(password)],
          ["インスタンスの入口のSSOのセッション", asSession(instanceSso)],
          ["パスワードのセッションで発行した個人トークン", asBearer(passwordToken.secret)],
          ["例外に指定する人の、TOTPで確かめたセッション", asSession(exemptSession)],
          ["例外に指定する人の、前からある個人トークン", asBearer(exemptOldToken.secret)],
          ["ひも付けのない人の、パスワードのセッション", asSession(unlinkedSession)],
        ];
        const write = (auth: Auth) => yomi.createEntryRaw(auth, ws.id, { title: marker("sso14"), body: simpleBody("SSO必須の確認") });

        // 対照: 有効にする前は、どれでも読める
        for (const [what, auth] of outside) expectSuccess(await readEntry(stage, auth), `有効にする前の、${what}での記事の取得`);
        expectSuccess(await write(asSession(password)), "有効にする前の、パスワードのセッションでの記事の作成");
        expectSuccess(await write(asBearer(passwordToken.secret)), "有効にする前の、個人トークンでの記事の作成");
        expectSuccess(await yomi.deployOrganizationTemplateRaw(asBearer(deployToken), org.id, cloneTemplate(`sso14-${unique()}`)), "有効にする前のデプロイ");

        await requireSso(stage);

        // 同じセッションとトークンが、すぐに届かなくなる
        for (const [what, auth] of outside) {
          const read = await readEntry(stage, auth);
          expectRejected(read, `${what}での記事の取得`);
          expectNotLeaked(read, ws.secretMarker, `${what}での記事の取得`);
          expectRejected(await write(auth), `${what}での記事の作成`);
        }
        // 切り替えの後にログインし直しても同じ
        expectRejected(await readEntry(stage, asSession(await yomi.login(person))), "切り替えの後のパスワードのログインでの記事の取得");

        // ワークスペースに向けたすべての操作
        for (const [what, auth] of outside.slice(0, 2)) {
          await yomi.reauthenticate(password, person);
          for (const o of ops.filter((candidate) => candidate.scope === "workspace")) {
            const res = await o.call(auth, ws.target);
            expectRejected(res, `${what}での ${o.name}`);
            expectNotLeaked(res, ws.secretMarker, `${what}での ${o.name}`);
          }
          // 本人の情報と一覧にも、この組織のワークスペースが出ない
          for (const o of ops.filter((candidate) => candidate.scope === "self" && !candidate.mutating)) {
            const res = await o.call(auth, ws.target);
            expectSuccess(res, `${what}での ${o.name}`);
            for (const value of [ws.id, ws.name]) expectNotLeaked(res, value, `${what}での ${o.name}`);
          }
        }

        // 組織そのもののデータ（組織の管理者でも、パスワードのセッションでは届かない）とデプロイ
        await yomi.reauthenticate(org.adminSession, org.admin);
        const organizationReads = (auth: Auth) =>
          [
            ["ワークスペースの一覧", () => yomi.organizationWorkspacesRaw(auth, org.id)],
            ["所属者の一覧", () => yomi.organizationMembersRaw(auth, org.id)],
            ["監査ログ", () => yomi.organizationAuditLogRaw(auth, org.id)],
            ["テンプレートの一覧", () => yomi.organizationTemplatesRaw(auth, org.id)],
          ] as const;
        for (const [what, read] of organizationReads(asSession(org.adminSession))) expectRejected(await read(), `組織の管理者の、パスワードのセッションでの${what}`);
        for (const [what, read] of organizationReads(asSession(stage.admin))) expectSuccess(await read(), `組織の管理者の、組織の入口のセッションでの${what}`);
        expectRefused(await yomi.deployOrganizationTemplateRaw(asBearer(deployToken), org.id, cloneTemplate(`sso14-${unique()}`)), "前からあるデプロイ用のトークンでのデプロイ");

        // 対照: 組織の入口のセッションと、そこで発行したトークンでは読み書きできる
        expectSuccess(await readEntry(stage, asSession(organizationSso)), "組織の入口のセッションでの記事の取得");
        expectSuccess(await write(asSession(organizationSso)), "組織の入口のセッションでの記事の作成");
        await yomi.reauthenticateWithPasskey(stage.admin, stage.adminPasskey);
        const memberIdentity = await linkToOrganization(w, org, idp, unlinked, unlinkedSession);
        // ひも付けのない人は、パスワードのセッションでひも付けだけができ、組織の入口でログインすれば届く
        const linked = await loginAtOrganization(w, org, idp, memberIdentity);
        expectSuccess(await readEntry(stage, asSession(linked)), "切り替えの後にひも付けた人の、組織の入口のセッションでの記事の取得");
        expectRejected(await readEntry(stage, asSession(unlinkedSession)), "ひも付けた後の、パスワードのセッションでの記事の取得");
        const ssoToken = await yomi.createPersonalToken(linked, [ws.id]);
        expectSuccess(await readEntry(stage, asBearer(ssoToken.secret)), "組織の入口で発行した個人トークンでの記事の取得");

        // 対照: ほかの組織のデータには、パスワードのセッションとトークンのまま届く
        expectSuccess(await yomi.getEntryRaw(asSession(password), w.a.id, w.a.entryId), "パスワードのセッションでの、ほかの組織の記事の取得");
        expectSuccess(await yomi.getEntryRaw(asBearer(otherToken.secret), w.a.id, w.a.entryId), "個人トークンでの、ほかの組織の記事の取得");

        // 対象外: 公開サイトが使う配信APIのキーは、有効にする前に発行したものも使える
        expectSuccess(await yomi.deliveryRaw(ws.id, ws.readKey.secret, ws.byIdQuery, { id: ws.entryId, locale: "ja" }), "配信APIのキーでの、公開済みの記事の取得");

        // 例外1: サーバー管理者
        for (const [what, read] of organizationReads(asSession(w.serverAdminSession))) expectSuccess(await read(), `サーバー管理者による${what}`);

        // 例外2: 指定されただけでは届かず、CMS側のパスキーで確かめると届く
        await yomi.reauthenticateWithPasskey(stage.admin, stage.adminPasskey);
        expectSuccess(await yomi.setSsoExemptionRaw(asSession(stage.admin), org.id, exempt.userId, fromNow(DAY_MS)), "例外の指定");
        expectRejected(await readEntry(stage, asSession(exemptSession)), "例外の人の、TOTPで確かめたセッションでの記事の取得");
        expectRejected(await readEntry(stage, asBearer(exemptOldToken.secret)), "例外の人の、前からある個人トークンでの記事の取得");
        const passkey = await yomi.enrollPasskey(exemptSession, exempt);
        await yomi.reauthenticateWithPasskey(exemptSession, passkey);
        expectSuccess(await readEntry(stage, asSession(exemptSession)), "例外の人の、パスキーで確かめたセッションでの記事の取得");
        const exemptToken = await yomi.createPersonalToken(exemptSession, [ws.id]);
        expectSuccess(await readEntry(stage, asBearer(exemptToken.secret)), "例外の人が、パスキーで確かめて発行した個人トークンでの記事の取得");
        // パスキーで確かめても、例外に指定されていない人は届かない
        await yomi.reauthenticateWithPasskey(password, personPasskey);
        expectRejected(await readEntry(stage, asSession(password)), "例外に指定されていない人の、パスキーで確かめたパスワードのセッションでの記事の取得");
      } finally {
        await instanceIdp.close();
      }
    }),
  420_000,
);

inv(
  "inv_org_15",
  "SSO必須を有効にできるのは、その組織のOIDCの接続先でログインし、パスキーで確かめた組織の管理者だけ。無効にできるのは、同じ条件の管理者とサーバー管理者だけ",
  async () =>
    withStage("sso15", async (stage) => {
      const { w, org, idp } = stage;
      const { yomi, serverAdmin, serverAdminSession } = w;
      // 組織の管理者ではない所属者（組織の入口でログインし、パスキーで確かめる）
      const member = await yomi.createMember(org.ws.adminSession, org.ws.id, "admin");
      const memberPassword = await yomi.login(member);
      const memberPasskey = await yomi.enrollPasskey(memberPassword, member);
      const memberSso = await loginAtOrganization(w, org, idp, await linkToOrganization(w, org, idp, member, memberPassword));
      await yomi.reauthenticateWithPasskey(memberSso, memberPasskey);

      const set = (session: Session, required: boolean) => yomi.setSsoRequiredRaw(asSession(session), org.id, required);
      /** 必須が有効かどうかを、パスワードのセッションが届くかどうかで見分ける。 */
      const expectRequired = async (required: boolean, when: string) => {
        const res = await readEntry(stage, asSession(memberPassword));
        if (required) expectRejected(res, `${when}の、パスワードのセッションでの記事の取得`);
        else expectSuccess(res, `${when}の、パスワードのセッションでの記事の取得`);
      };

      // 有効にできない: パスワードの管理者（パスキーで確かめても）、パスキーで確かめていない組織の入口の管理者、所属者、サーバー管理者
      await yomi.reauthenticateWithPasskey(org.adminSession, stage.adminPasskey);
      expectRejected(await set(org.adminSession, true), "パスワードでログインしパスキーで確かめた管理者による有効化");
      expectRejected(await set(await loginAtOrganization(w, org, idp, stage.adminIdentity), true), "パスキーで確かめていない、組織の入口の管理者による有効化");
      expectRejected(await set(memberSso, true), "組織の管理者ではない所属者による有効化");
      await yomi.reauthenticate(serverAdminSession, serverAdmin);
      expectRejected(await set(serverAdminSession, true), "サーバー管理者による有効化");
      await expectRequired(false, "断られた有効化の後");

      // 対照: 組織の入口でログインし、パスキーで確かめた管理者なら有効にできる
      await requireSso(stage);
      await expectRequired(true, "有効化の後");

      // 無効にできない: 例外に指定された管理者（パスキーで確かめても）、パスキーで確かめていない管理者、所属者
      // （自分自身は例外に指定できないので、サーバー管理者が指定する）
      await yomi.reauthenticate(serverAdminSession, serverAdmin);
      expectSuccess(await yomi.setSsoExemptionRaw(asSession(serverAdminSession), org.id, org.admin.userId, fromNow(DAY_MS)), "管理者を例外に指定");
      await yomi.reauthenticateWithPasskey(org.adminSession, stage.adminPasskey);
      expectRejected(await set(org.adminSession, false), "例外に指定され、パスワードでログインした管理者による無効化");
      expectRejected(await set(await loginAtOrganization(w, org, idp, stage.adminIdentity), false), "パスキーで確かめていない、組織の入口の管理者による無効化");
      await yomi.reauthenticateWithPasskey(memberSso, memberPasskey);
      expectRejected(await set(memberSso, false), "組織の管理者ではない所属者による無効化");
      await expectRequired(true, "断られた無効化の後");

      // 対照: 同じ条件の管理者と、サーバー管理者は無効にできる
      await yomi.reauthenticateWithPasskey(stage.admin, stage.adminPasskey);
      expectSuccess(await set(stage.admin, false), "組織の入口でログインしパスキーで確かめた管理者による無効化");
      await expectRequired(false, "管理者による無効化の後");
      await requireSso(stage);
      await expectRequired(true, "もう一度有効にした後");
      await yomi.reauthenticate(serverAdminSession, serverAdmin);
      expectSuccess(await set(serverAdminSession, false), "サーバー管理者による無効化");
      await expectRequired(false, "サーバー管理者による無効化の後");
    }),
  420_000,
);

inv(
  "inv_org_16",
  "SSO必須の例外は、必ず1年以内の期限を持ち、期限を過ぎるとその組織のデータに届かなくなる。例外の指定・延長・取り消しは、組織の監査ログに記録される",
  async () =>
    withStage("sso16", async (stage) => {
      const { w, org } = stage;
      const { yomi } = w;
      const person = await yomi.createMember(org.ws.adminSession, org.ws.id, "editor");
      const session = await yomi.login(person);
      const passkey = await yomi.enrollPasskey(session, person);
      await requireSso(stage);
      const exempt = (expiresAt: Date | null) => yomi.setSsoExemptionRaw(asSession(stage.admin), org.id, person.userId, expiresAt);
      await yomi.reauthenticateWithPasskey(session, passkey);

      // 期限のないもの、1年を超えるもの、過ぎたものは指定できない
      for (const [what, expiresAt] of [["期限のない", null], ["1年を超える期限の", fromNow(400 * DAY_MS)], ["過ぎた期限の", fromNow(-DAY_MS)]] as const) {
        expectRefused(await exempt(expiresAt), `${what}例外の指定`);
        expectRejected(await readEntry(stage, asSession(session)), `${what}例外の指定が断られた後の記事の取得`);
      }

      // 短い期限で指定すると届き、期限を過ぎると、セッションも、その間に発行したトークンも届かなくなる
      const shortMs = 30_000;
      const firstExpiry = fromNow(shortMs);
      expectSuccess(await exempt(firstExpiry), "短い期限の例外の指定");
      const token = await yomi.createPersonalToken(session, [org.ws.id]);
      expectSuccess(await readEntry(stage, asSession(session)), "期限内の、例外の人のセッションでの記事の取得");
      expectSuccess(await readEntry(stage, asBearer(token.secret)), "期限内の、例外の人のトークンでの記事の取得");
      await sleep((firstExpiry.getTime() - Date.now()) / 1000 + 2);
      expectRejected(await readEntry(stage, asSession(session)), "期限を過ぎた、例外の人のセッションでの記事の取得");
      expectRejected(await readEntry(stage, asBearer(token.secret)), "期限を過ぎた、例外の人のトークンでの記事の取得");

      // 期限内に延長すると、元の期限を過ぎても届く。延長でも1年を超えられない
      const secondExpiry = fromNow(shortMs);
      expectSuccess(await exempt(secondExpiry), "もう一度の例外の指定");
      expectRefused(await exempt(fromNow(400 * DAY_MS)), "1年を超える期限への延長");
      expectSuccess(await exempt(fromNow(360 * DAY_MS)), "1年以内の期限への延長");
      await sleep((secondExpiry.getTime() - Date.now()) / 1000 + 2);
      expectSuccess(await readEntry(stage, asSession(session)), "延長した後の、元の期限を過ぎた記事の取得");

      // 取り消すと、すぐに届かなくなる
      expectSuccess(await yomi.removeSsoExemptionRaw(asSession(stage.admin), org.id, person.userId), "例外の取り消し");
      expectRejected(await readEntry(stage, asSession(session)), "取り消した後の、例外の人のセッションでの記事の取得");
      expectRejected(await readEntry(stage, asBearer(token.secret)), "取り消した後の、例外の人のトークンでの記事の取得");

      // 指定2回と延長1回、取り消し1回が、操作した人と対象とともに残る（断られた指定は残らない）
      const names = driver.auditActions();
      const records = (await yomi.readOrganizationAuditLog(stage.admin, org.id)).filter((e) => e.targetIds.includes(person.userId));
      for (const [what, action, count] of [["指定と延長", names.ssoExemptionSet, 3], ["取り消し", names.ssoExemptionRemoved, 1]] as const) {
        const found = records.filter((e) => e.action === action);
        expect(found.length, `例外の${what}の記録の数`).toBe(count);
        for (const e of found) expect(e.actorUserId, `例外の${what}を操作した人`).toBe(org.admin.userId);
      }
    }),
  420_000,
);

inv(
  "inv_org_17",
  "SSO必須の間は、組織のOIDCの接続先の変更と削除が拒否される。秘密の値の入れ替えだけはできる",
  async () =>
    withStage("sso17", async (stage) => {
      const { w, org, idp } = stage;
      const { yomi, serverAdmin, serverAdminSession } = w;
      await requireSso(stage);
      const port = env.oidc.port + 1;
      const newSecret = randomBytes(24).toString("hex");
      const connection = { issuer: idp.issuer, clientId: ORGANIZATION_CLIENT_ID, clientSecret: newSecret };

      const changes = (auth: Auth) =>
        [
          ["発行者の変更", () => yomi.setOrganizationOidcRaw(auth, org.id, { ...connection, issuer: `http://127.0.0.1:${port + 1}` })],
          ["クライアントIDの変更", () => yomi.setOrganizationOidcRaw(auth, org.id, { ...connection, clientId: "yomi-inv-other" })],
          ["接続先の削除", () => yomi.removeOrganizationOidcRaw(auth, org.id)],
        ] as const;
      await yomi.reauthenticate(serverAdminSession, serverAdmin);
      await yomi.reauthenticateWithPasskey(stage.admin, stage.adminPasskey);
      for (const [who, session] of [["組織の管理者", stage.admin], ["サーバー管理者", serverAdminSession]] as const) {
        for (const [what, change] of changes(asSession(session))) expectRefused(await change(), `SSO必須の間の、${who}による${what}`);
      }
      // 断られた後も、元の接続先でログインでき、データに届く
      const before = await loginAtOrganization(w, org, idp, stage.adminIdentity);
      expectSuccess(await yomi.organizationMembersRaw(asSession(before), org.id), "断られた変更の後の、組織の入口のセッションでの所属者の一覧");

      // 秘密の値は入れ替えられ、新しい秘密の値のIdPでログインできる
      expectSuccess(await yomi.setOrganizationOidcRaw(asSession(stage.admin), org.id, connection), "SSO必須の間の、秘密の値の入れ替え");
      await idp.close();
      const renewed = await startOidcIdp({ port, ...connection });
      try {
        const after = await loginAtOrganization(w, org, renewed, stage.adminIdentity);
        expectSuccess(await yomi.organizationMembersRaw(asSession(after), org.id), "秘密の値を入れ替えた後の、組織の入口のセッションでの所属者の一覧");

        // 対照: 断られたのはSSO必須のため。無効にすれば、変更も削除もできる
        await yomi.reauthenticate(serverAdminSession, serverAdmin);
        expectSuccess(await yomi.setSsoRequiredRaw(asSession(serverAdminSession), org.id, false), "サーバー管理者による無効化");
        for (const [what, change] of changes(asSession(serverAdminSession))) expectSuccess(await change(), `無効にした後の${what}`);
      } finally {
        await renewed.close();
      }
    }),
  300_000,
);

inv(
  "inv_org_18",
  "SSO必須の組織への招待は、例外に指定された人への招待を除き、その組織のOIDCの接続先でしか承諾できない",
  async () =>
    withStage("sso18", async (stage) => {
      const { w, org, domain, idp } = stage;
      const { yomi, serverAdmin, serverAdminSession } = w;
      const address = () => `sso18-${unique()}@${domain}`;
      const claims = (email: string): IdpClaims => ({ sub: `sub-${unique()}`, email, email_verified: true });
      const newPassword = () => ({ newPassword: `inv-${randomUUID()}` });

      // 有効にする前に送った招待と、後に送った招待の両方を確かめる
      const early = address();
      await yomi.reauthenticateWithPasskey(stage.admin, stage.adminPasskey);
      const earlyToken = await yomi.inviteToOrganization(stage.admin, org.id, early);
      await requireSso(stage);
      const late = address();
      const lateToken = await yomi.inviteToOrganization(stage.admin, org.id, late);

      const instanceIdp = await startOidcIdp({ ...env.oidc });
      try {
        for (const [what, email, token] of [["有効にする前の招待", early, earlyToken], ["有効にした後の招待", late, lateToken]] as const) {
          expectRefused(await yomi.acceptInviteRaw(token, newPassword()), `${what}の、パスワードでの承諾`);
          instanceIdp.setNextLogin(claims(email));
          const { session } = await yomi.loginWithOidcRaw({ invitationToken: token });
          expectRejected(await yomi.meRaw(asSession(session)), `${what}の、インスタンスの入口のSSOでの承諾`);

          // 対照: 断られたのは招待が無効だったためではない。同じ招待を、組織の入口で承諾できる
          idp.setNextLogin(claims(email));
          const accepted = (await yomi.loginWithOidcRaw({ organizationSlug: org.slug, invitationToken: token })).session;
          expectSuccess(await yomi.meRaw(asSession(accepted)), `${what}の、組織の入口での承諾`);
          const { userId } = await yomi.me(accepted);
          expect(await yomi.userOrganizations(serverAdminSession, userId), `${what}を承諾した人の所属`).toEqual([org.id]);
        }
      } finally {
        await instanceIdp.close();
      }

      // 既にアカウントがある人も、パスワードのセッションでは承諾できず、所属しない
      const existing = await yomi.createMember(w.a.adminSession, w.a.id, "editor");
      const existingToken = await yomi.inviteToOrganization(stage.admin, org.id, existing.email);
      const existingSession = await yomi.login(existing);
      expectRefused(await yomi.acceptInviteRaw(existingToken, { session: existingSession }), "既存の利用者の、パスワードのセッションでの承諾");
      expect(await yomi.userOrganizations(serverAdminSession, existing.userId), "断られた既存の利用者の所属").not.toContain(org.id);

      // 元のアカウントと組織のIdPの両方でログインすると、ひも付けと承諾が同時に済み、組織の入口から届く
      const other = await yomi.createMember(w.a.adminSession, w.a.id, "editor");
      const otherSession = await yomi.login(other);
      await yomi.reauthenticate(otherSession, other);
      expectRefused(await yomi.startOidcLinkRaw(asSession(otherSession), { organizationSlug: org.slug, invitationToken: existingToken }), "招待の宛先ではない人による、ひも付けと承諾");
      await yomi.reauthenticate(existingSession, existing);
      const existingIdentity = claims(existing.email);
      idp.setNextLogin(existingIdentity);
      await yomi.linkOidcIdentity(existingSession, { organizationSlug: org.slug, invitationToken: existingToken });
      expect(await yomi.userOrganizations(serverAdminSession, existing.userId), "ひも付けと承諾を済ませた既存の利用者の所属").toContain(org.id);
      expect(await yomi.userOrganizations(serverAdminSession, other.userId), "招待の宛先ではない人の所属").not.toContain(org.id);
      await loginAtOrganization(w, org, idp, existingIdentity);

      // 例外に指定した招待は、パスワードで承諾できる。届くのは、ほかの例外の人と同じく、パスキーで確かめてから
      await yomi.reauthenticateWithPasskey(stage.admin, stage.adminPasskey);
      const guest = { email: `sso18-guest-${unique()}@inv.test`, password: newPassword().newPassword };
      const guestToken = await yomi.inviteSsoExemptToOrganization(stage.admin, org.id, guest.email, fromNow(DAY_MS));
      expectSuccess(await yomi.acceptInviteRaw(guestToken, { newPassword: guest.password }), "例外に指定した招待の、パスワードでの承諾");
      const { userId: guestId } = await yomi.me(await yomi.login(guest));
      expect(await yomi.userOrganizations(serverAdminSession, guestId), "例外に指定した招待を承諾した人の所属").toEqual([org.id]);

      // 対照: 必須の間は断られた招待を、無効にした後は、既存の利用者がパスワードのセッションで承諾できる
      await yomi.reauthenticateWithPasskey(stage.admin, stage.adminPasskey);
      const laterToken = await yomi.inviteToOrganization(stage.admin, org.id, other.email);
      expectRefused(await yomi.acceptInviteRaw(laterToken, { session: otherSession }), "必須の間の、既存の利用者の承諾");
      await yomi.reauthenticate(serverAdminSession, serverAdmin);
      expectSuccess(await yomi.setSsoRequiredRaw(asSession(serverAdminSession), org.id, false), "サーバー管理者による無効化");
      expectSuccess(await yomi.acceptInviteRaw(laterToken, { session: otherSession }), "無効にした後の、既存の利用者の承諾");
    }),
  300_000,
);
