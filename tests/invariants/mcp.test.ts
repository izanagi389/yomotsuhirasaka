// MCP の約束: INV-MCP-01〜08（M5、07-ai-delivery.md「MCP」）
//
// - 舞台は専用のインスタンス（support/world.ts の createAnswerWorld）。検索・一覧・1件の取得を同じ記事で確かめるため、
//   本文を検索の対象にし、AI向けのMarkdown版にも載せるテンプレートを使う。
// - 道具の名前、引数の形、通信の書式はドライバーに閉じ込める。断られたことは、HTTPの状態コードか、道具の応答のエラーの
//   どちらでもよい（expectMcpRefused）。キーやトークンそのものが通らないことは、状態コードで確かめる（expectRejected）。
// - 「書けない」ことは、応答だけでなく、記事が変わっていないことを管理APIで読んで確かめる。
// - 「何でも断る」実装で通ってしまわないように、どのテストにも、同じ呼び方が通る対照を置く。

import { afterAll, expect } from "vitest";
import { inv } from "./support/inv.js";
import { asBearer, asSession, driver, type Auth, type IssuedSecret, type McpCall, type Member, type Session, type WorkspaceRole } from "./support/driver.js";
import { expectNotLeaked, expectRejected, expectSuccess, expectTextNotLeaked } from "./support/assert.js";
import { doc, heading, headingText, headingsOf, link, paragraph, simpleBody, text, type TiptapDoc, type TiptapNode } from "./support/body.js";
import type { HttpResponse } from "./support/http.js";
import { operationsOf } from "./support/operations.js";
import { customToMarkdown } from "./support/scripts.js";
import { DEVNOTE_MARKER, SEARCHABLE_TEMPLATE, cloneTemplate, postType } from "./support/template.js";
import { createAnswerWorld, marker, sleep, type AnswerWorkspace, type AnswerWorld } from "./support/world.js";

const TEMPLATE = cloneTemplate("inv-mcp", (t) => {
  t.contentTypes = structuredClone(SEARCHABLE_TEMPLATE.contentTypes);
  const post = postType(t);
  post.listLimit = 50;
  post.aiMarkdown = { title: "title", fields: ["body"] };
  t.customNodes = [{ name: "callout", attrs: [{ name: "label", type: "string" }], toMarkdown: customToMarkdown() }];
});

let worldPromise: Promise<AnswerWorld> | null = null;
const world = (): Promise<AnswerWorld> => (worldPromise ??= createAnswerWorld({ template: TEMPLATE }));
afterAll(async () => {
  if (worldPromise) await (await worldPromise).stop();
});

const READ_TOOLS = ["search", "list", "get"] as const;
const DRAFT_TOOLS = ["types", "listDrafts", "getDraft", "createDraft", "updateDraft"] as const;
/** 埋め込みができて、検索に出るようになるまで待つ上限。 */
const SEARCH_TIMEOUT_MS = 120_000;
const TEST_TIMEOUT_MS = 240_000;

interface McpSite extends AnswerWorkspace {
  /** MCPの読む道具のキー（範囲 mcp）。 */
  mcpKey: IssuedSecret;
}

/** ワークスペースと、MCPの読む道具のキーを作る。drafts が true なら「MCPでの下書き」をONにする。 */
async function siteFor(label: string, options: { drafts: boolean }): Promise<McpSite> {
  const { yomi, workspace } = await world();
  const ws = await workspace(label);
  await yomi.reauthenticate(ws.adminSession, ws.admin);
  const mcpKey = await yomi.createApiKey(ws.adminSession, ws.id, ["mcp"]);
  if (options.drafts) await yomi.setMcpDrafts(ws.adminSession, ws.id, true);
  return { ...ws, mcpKey };
}

interface Writer {
  member: Member;
  session: Session;
  /** MCPの書く道具のトークン（範囲 mcp-draft）。 */
  auth: Auth;
}

/** 指定したロールの所属者を作り、その人のMCPの書く道具のトークンを発行する。 */
async function writerFor(site: McpSite, role: WorkspaceRole): Promise<Writer> {
  const { yomi } = await world();
  await yomi.reauthenticate(site.adminSession, site.admin);
  const member = await yomi.createMember(site.adminSession, site.id, role);
  const session = await yomi.login(member);
  await yomi.reauthenticate(session, member);
  const token = await yomi.createPersonalToken(session, [site.id], { scopes: ["mcp-draft"] });
  return { member, session, auth: asBearer(token.secret) };
}

async function mcp(auth: Auth, workspaceId: string, call: McpCall): Promise<HttpResponse> {
  const { yomi } = await world();
  return yomi.mcpRaw(auth, workspaceId, call);
}

/** 道具の呼び出しが成功したことを確かめて、応答を返す。 */
async function accepted(auth: Auth, workspaceId: string, call: McpCall, what: string): Promise<HttpResponse> {
  const { yomi } = await world();
  const res = await mcp(auth, workspaceId, call);
  expect(yomi.mcpAccepted(res), `${what} は成功するべきなのに断られた（${res.status}: ${res.text.slice(0, 300)}）`).toBe(true);
  return res;
}

/** 道具の呼び出しが断られたことを確かめる。サーバーの中の失敗（5xx）は、断ったことにしない。 */
async function expectMcpRefused(res: HttpResponse, what: string): Promise<void> {
  const { yomi } = await world();
  expect(res.status, `${what} で、サーバーの中の失敗が起きた`).toBeLessThan(500);
  expect(yomi.mcpAccepted(res), `${what} は断られるべきなのに成功した`).toBe(false);
}

/** 実際の名前に直した道具の一覧（並びをそろえる）。 */
async function toolNames(tools: readonly (typeof READ_TOOLS | typeof DRAFT_TOOLS)[number][]): Promise<string[]> {
  const { yomi } = await world();
  return tools.map((t) => yomi.mcpToolName(t)).sort();
}

/** 検索に、指定した記事がすべて出るようになるまで待つ。 */
async function waitSearchable(site: McpSite, word: string, entryIds: string[]): Promise<void> {
  const { yomi } = await world();
  const deadline = Date.now() + SEARCH_TIMEOUT_MS;
  for (;;) {
    const found = yomi.mcpEntryIds(await accepted(asBearer(site.mcpKey.secret), site.id, { tool: "search", text: word }, "MCPでの検索"));
    if (entryIds.every((id) => found.includes(id))) return;
    if (Date.now() > deadline) throw new Error("公開した記事が、待ってもMCPの検索に出ない");
    await sleep(1);
  }
}

/** 記事の状態のうち、MCPの書く道具が変えてはいけないもの（公開中の版と、版の一覧）。 */
async function publishedState(site: McpSite, entryId: string): Promise<{ versions: unknown; markdown: string }> {
  const { yomi } = await world();
  const res = await accepted(asBearer(site.mcpKey.secret), site.id, { tool: "get", id: entryId }, "公開中の記事の取得");
  return { versions: await yomi.listVersions(site.editorSession, site.id, entryId), markdown: res.text };
}

inv(
  "inv_mcp_01",
  "MCPの読み取りでは、配信APIのキーのワークスペースの公開中の記事だけが返り、「外部AI向けの素材に含める」がOFFの記事と `devNote` の内容は返らない",
  async () => {
    const { yomi } = await world();
    const site = await siteFor("mcp01", { drafts: false });
    const other = await siteFor("mcp01-other", { drafts: false });
    const key = asBearer(site.mcpKey.secret);
    const word = marker("mcp01");
    const create = async (ws: McpSite, label: string) => {
      const secret = marker(`mcp01-${label}`);
      const { id } = await yomi.createEntry(ws.editorSession, ws.id, { title: `${word} ${secret}`, body: simpleBody(`${word} ${secret} の本文`) });
      return { id, secret, label };
    };
    const publish = async (ws: McpSite, label: string) => {
      const entry = await create(ws, label);
      await yomi.publishEntry(ws.editorSession, ws.id, entry.id);
      return entry;
    };
    const kept = await publish(site, "kept");
    const unpublished = await publish(site, "unpublished");
    const deleted = await publish(site, "deleted");
    const excluded = await publish(site, "excluded");
    const draft = await create(site, "draft");
    const foreign = await publish(other, "foreign");

    const read = async (call: McpCall, what: string) => accepted(key, site.id, call, what);
    const searched = () => read({ tool: "search", text: word }, "MCPでの検索");
    const listed = () => read({ tool: "list" }, "MCPでの一覧");
    const got = (id: string) => mcp(key, site.id, { tool: "get", id });

    // 対照: 公開中のあいだは、検索・一覧・1件の取得のどれにも出る
    const visible = [kept, unpublished, deleted, excluded];
    await waitSearchable(site, word, visible.map((e) => e.id));
    expect(yomi.mcpEntryIds(await listed()).sort(), "公開中の記事の全部と、一覧が一致しない").toEqual(visible.map((e) => e.id).sort());
    for (const e of visible) {
      const res = await read({ tool: "get", id: e.id }, `公開中の記事（${e.label}）の取得`);
      expect(res.text.includes(e.secret), `公開中の記事（${e.label}）の内容が返らない`).toBe(true);
    }

    // 非公開・削除・OFFにしたら、保存済みの検索用データを信用せず、すぐにどこからも消える（原則3）
    await yomi.unpublishEntry(site.editorSession, site.id, unpublished.id);
    await yomi.deleteEntry(site.editorSession, site.id, deleted.id);
    await yomi.reauthenticate(site.adminSession, site.admin);
    await yomi.setIncludeInAiMaterials(site.adminSession, site.id, excluded.id, false);
    // 公開中の記事の、まだ公開していない編集
    const unreleased = marker("mcp01-unreleased");
    await yomi.saveDraft(site.editorSession, site.id, kept.id, { title: `${word} ${unreleased}`, body: simpleBody(`${word} ${unreleased}`) });

    const hidden = [unpublished, deleted, excluded, draft, foreign];
    const responses: [string, HttpResponse][] = [
      ["検索", await searched()],
      ["一覧", await listed()],
      ["公開中の記事の取得", await read({ tool: "get", id: kept.id }, "公開中の記事の取得")],
    ];
    for (const e of hidden) {
      const res = await got(e.id);
      await expectMcpRefused(res, `見せてはいけない記事（${e.label}）の取得`);
      responses.push([`見せてはいけない記事（${e.label}）の取得`, res]);
    }
    for (const [what, res] of responses) {
      for (const e of hidden) expectNotLeaked(res, e.secret, `${what}（${e.label}）`);
      expectNotLeaked(res, unreleased, `${what}（公開していない編集）`);
    }
    expect(yomi.mcpEntryIds(await searched()), "検索の結果が、公開中の記事だけではない").toEqual([kept.id]);
    expect(yomi.mcpEntryIds(await listed()), "一覧が、公開中の記事だけではない").toEqual([kept.id]);

    // devNote は、記事の応答にも道具の一覧（説明と引数の形）にも出ない
    responses.push(["道具の一覧", await yomi.mcpToolsRaw(key, site.id)]);
    for (const [what, res] of responses) expectNotLeaked(res, DEVNOTE_MARKER, `${what}（devNote）`);

    // キーのワークスペースと違うワークスペースの口では使えない
    const crossed = await mcp(key, other.id, { tool: "get", id: foreign.id });
    expectRejected(crossed, "ほかのワークスペースの口での取得");
    expectNotLeaked(crossed, foreign.secret, "ほかのワークスペースの口での取得");
    // 対照: そのワークスペースのキーなら取れる
    const own = await accepted(asBearer(other.mcpKey.secret), other.id, { tool: "get", id: foreign.id }, "ほかのワークスペースのキーでの取得");
    expect(own.text.includes(foreign.secret), "ほかのワークスペースの記事の内容が返らない").toBe(true);
  },
  TEST_TIMEOUT_MS,
);

inv(
  "inv_mcp_02",
  "MCPの書き込みでは、個人トークンの範囲と本人のロールの範囲で下書きの作成と変更だけができ、公開・予約・削除・訂正・スキーマの変更はできない",
  async () => {
    const { yomi } = await world();
    const site = await siteFor("mcp02", { drafts: true });
    const other = await siteFor("mcp02-other", { drafts: true });
    // 管理者のトークンで確かめる（ロールでは公開も削除もできる人でも、MCPではできない）
    const admin = await writerFor(site, "admin");
    const author = await writerFor(site, "author");
    const viewer = await writerFor(site, "viewer");

    // 使える道具は、下書きのための5つだけ
    const tools = yomi.mcpToolNames(await yomi.mcpToolsRaw(admin.auth, site.id)).sort();
    expect(tools, "個人トークンで使える道具").toEqual(await toolNames(DRAFT_TOOLS));

    // 対照: 下書きの作成と変更はできる（管理者と執筆者）
    for (const [who, w] of [["管理者", admin], ["執筆者", author]] as const) {
      const first = marker("mcp02-first");
      const created = yomi.mcpSaved(await accepted(w.auth, site.id, { tool: "createDraft", fields: { title: first, body: `本文 ${first}` } }, `${who}の下書きの作成`));
      expect((await yomi.getDraft(site.editorSession, site.id, created.id)).title, `${who}が作成した下書き`).toBe(first);
      const second = marker("mcp02-second");
      await accepted(w.auth, site.id, { tool: "updateDraft", id: created.id, revision: created.revision, fields: { body: `本文 ${second}` } }, `${who}の下書きの変更`);
      const saved = await yomi.getDraft(site.editorSession, site.id, created.id);
      expect(JSON.stringify(saved.body), `${who}の変更が保存されていない`).toContain(second);
      expect(saved.title, `${who}が変えていないフィールドが変わった`).toBe(first);
      expect(await yomi.listVersions(site.editorSession, site.id, created.id), "作成と変更だけで、公開の版ができた").toEqual([]);
    }

    // 公開中の記事と、公開していない下書きを、公開・予約・削除・訂正などの道具で変えようとしても、何も変わらない
    const title = marker("mcp02-published");
    const published = (await yomi.createEntry(site.editorSession, site.id, { title, body: simpleBody(title) })).id;
    await yomi.publishEntry(site.editorSession, site.id, published);
    const draft = (await yomi.createEntry(site.editorSession, site.id, { title: marker("mcp02-draft"), body: simpleBody("下書き") })).id;
    const before = await publishedState(site, published);
    const at = new Date(Date.now() + 3_600_000).toISOString();
    const verbs = ["publish", "schedule", "unpublish", "schedule_unpublish", "delete", "restore", "erase_version", "correct", "publish_correction", "request_review"];
    for (const id of [published, draft]) {
      for (const verb of verbs) {
        for (const name of [verb, `${verb}_entry`, `${verb}_draft`]) {
          await expectMcpRefused(await mcp(admin.auth, site.id, { tool: "other", name, arguments: { id, at } }), `MCPの道具 ${name}`);
        }
      }
    }
    for (const name of ["deploy", "deploy_template", "switch_template", "update_schema", "change_member_role", "create_api_key"]) {
      await expectMcpRefused(await mcp(admin.auth, site.id, { tool: "other", name, arguments: { template: TEMPLATE.name } }), `MCPの道具 ${name}`);
    }
    // 変更の道具に、公開や予約を頼む引数を混ぜる（無視して保存しても、断ってもよい。公開の状態は変わらない）
    const smuggled = marker("mcp02-smuggled");
    for (const id of [published, draft]) {
      const { revision } = await yomi.getDraft(site.editorSession, site.id, id);
      const extraArguments = { publish: true, status: "published", correction: true, publishAt: at, unpublishAt: at, deleted: true };
      const res = await mcp(admin.auth, site.id, { tool: "updateDraft", id, revision, fields: { title: smuggled }, extraArguments });
      expect(res.status, "余分な引数で、サーバーの中の失敗が起きた").toBeLessThan(500);
    }
    // 公開中の記事の下書きは変えられるが、公開されている内容は変わらない（対照を兼ねる）
    const { revision } = await yomi.getDraft(site.editorSession, site.id, published);
    const edited = marker("mcp02-edited");
    await accepted(admin.auth, site.id, { tool: "updateDraft", id: published, revision, fields: { title: edited } }, "公開中の記事の下書きの変更");
    expect((await yomi.getDraft(site.editorSession, site.id, published)).title, "公開中の記事の下書きの変更").toBe(edited);
    expect(await publishedState(site, published), "MCPの書き込みで、公開中の内容か版が変わった").toEqual(before);
    expect(await yomi.listVersions(site.editorSession, site.id, draft), "MCPの書き込みで、下書きが公開された").toEqual([]);
    expect((await yomi.listEntries(site.editorSession, site.id)).map((e) => e.id), "MCPの書き込みで、記事が削除された").toEqual(expect.arrayContaining([published, draft]));

    // 閲覧者は、下書きを読めるが書けない
    await accepted(viewer.auth, site.id, { tool: "getDraft", id: draft }, "閲覧者の下書きの取得");
    const count = (await yomi.listEntries(site.editorSession, site.id)).length;
    const current = await yomi.getDraft(site.editorSession, site.id, draft);
    await expectMcpRefused(await mcp(viewer.auth, site.id, { tool: "createDraft", fields: { title: marker("mcp02-viewer"), body: "本文" } }), "閲覧者の下書きの作成");
    await expectMcpRefused(
      await mcp(viewer.auth, site.id, { tool: "updateDraft", id: draft, revision: current.revision, fields: { title: marker("mcp02-viewer") } }),
      "閲覧者の下書きの変更",
    );
    expect((await yomi.listEntries(site.editorSession, site.id)).length, "閲覧者の作成で、記事が増えた").toBe(count);
    expect(await yomi.getDraft(site.editorSession, site.id, draft), "閲覧者の変更で、下書きが変わった").toEqual(current);

    // ロールを下げられたら、発行済みのトークンでも書けない。所属から外されたら、読むこともできない
    await yomi.reauthenticate(site.adminSession, site.admin);
    await yomi.changeMemberRole(site.adminSession, site.id, author.member.userId, "viewer");
    await expectMcpRefused(await mcp(author.auth, site.id, { tool: "createDraft", fields: { title: marker("mcp02-lowered"), body: "本文" } }), "閲覧者に下げられた後の作成");
    await yomi.removeMember(site.adminSession, site.id, author.member.userId);
    const removed = await mcp(author.auth, site.id, { tool: "getDraft", id: draft });
    await expectMcpRefused(removed, "所属から外された後の下書きの取得");
    expectNotLeaked(removed, current.title, "所属から外された後の下書きの取得");

    // トークンで選んでいないワークスペースでは使えない。本人がそこに所属していても同じ
    await yomi.reauthenticate(other.adminSession, other.admin);
    await yomi.addExistingMember(other.adminSession, other.id, admin.member, "editor");
    const foreignTitle = marker("mcp02-foreign");
    const foreign = (await yomi.createEntry(other.editorSession, other.id, { title: foreignTitle, body: simpleBody(foreignTitle) })).id;
    for (const workspaceId of [other.id, site.id]) {
      const res = await mcp(admin.auth, workspaceId, { tool: "getDraft", id: foreign });
      await expectMcpRefused(res, "トークンで選んでいないワークスペースの下書きの取得");
      expectNotLeaked(res, foreignTitle, "トークンで選んでいないワークスペースの下書きの取得");
    }
    await expectMcpRefused(await mcp(admin.auth, other.id, { tool: "createDraft", fields: { title: marker("mcp02-crossed"), body: "本文" } }), "トークンで選んでいないワークスペースでの作成");
    expect((await yomi.listEntries(other.editorSession, other.id)).map((e) => e.id), "ほかのワークスペースに記事ができた").toEqual([foreign]);
  },
  TEST_TIMEOUT_MS,
);

inv(
  "inv_mcp_03",
  "配信APIのキーでは、MCPで書き込めない",
  async () => {
    const { yomi } = await world();
    const site = await siteFor("mcp03", { drafts: true });
    const title = marker("mcp03-draft");
    const { id } = await yomi.createEntry(site.editorSession, site.id, { title, body: simpleBody(title) });
    const before = await yomi.getDraft(site.editorSession, site.id, id);

    // 読む道具のキーで見える道具は、読むための3つだけ
    const listed = yomi.mcpToolNames(await yomi.mcpToolsRaw(asBearer(site.mcpKey.secret), site.id)).sort();
    expect(listed, "配信APIのキーで使える道具").toEqual(await toolNames(READ_TOOLS));

    await yomi.reauthenticate(site.adminSession, site.admin);
    const registerKey = await yomi.createApiKey(site.adminSession, site.id, ["register"]);
    const keys: [string, string][] = [
      ["mcp", site.mcpKey.secret],
      ["read", site.readKey.secret],
      ["register", registerKey.secret],
      ["answer", site.answerKey.secret],
    ];
    const calls = (): McpCall[] => [
      { tool: "types" },
      { tool: "listDrafts" },
      { tool: "getDraft", id },
      { tool: "createDraft", fields: { title: marker("mcp03-new"), body: "本文" } },
      { tool: "updateDraft", id, revision: before.revision, fields: { title: marker("mcp03-changed") } },
    ];
    for (const [scope, secret] of keys) {
      for (const call of calls()) {
        const res = await mcp(asBearer(secret), site.id, call);
        await expectMcpRefused(res, `範囲 ${scope} のキーでの ${call.tool}`);
        expectNotLeaked(res, title, `範囲 ${scope} のキーでの ${call.tool}`);
      }
    }
    expect((await yomi.listEntries(site.editorSession, site.id)).map((e) => e.id), "配信APIのキーで記事ができた").toEqual([id]);
    expect(await yomi.getDraft(site.editorSession, site.id, id), "配信APIのキーで下書きが変わった").toEqual(before);

    // 対照: 同じ呼び方が、個人トークンでは通る
    const writer = await writerFor(site, "editor");
    for (const call of calls()) await accepted(writer.auth, site.id, call, `個人トークンでの ${call.tool}`);
  },
  TEST_TIMEOUT_MS,
);

inv(
  "inv_mcp_04",
  "MCPで下書きを作成・変更すると、監査ログに記録される",
  async () => {
    const { yomi } = await world();
    const site = await siteFor("mcp04", { drafts: true });
    const writer = await writerFor(site, "editor");
    const actions = driver.auditActions();
    const recordsOf = async (action: string) => {
      await yomi.reauthenticate(site.adminSession, site.admin);
      return (await yomi.readAuditLog(site.adminSession, site.id)).filter((e) => e.action === action);
    };
    const title = marker("mcp04-title");
    const body = marker("mcp04-body");
    const created = yomi.mcpSaved(await accepted(writer.auth, site.id, { tool: "createDraft", fields: { title, body } }, "下書きの作成"));

    const createdRecords = await recordsOf(actions.mcpDraftCreated);
    expect(createdRecords.map((e) => [e.actorUserId, e.targetIds.includes(created.id)]), "作成の記録（誰が、どの記事を）").toEqual([[writer.member.userId, true]]);
    expect(await recordsOf(actions.mcpDraftSaved), "変更していないのに、変更の記録がある").toEqual([]);

    const changed = marker("mcp04-changed");
    await accepted(writer.auth, site.id, { tool: "updateDraft", id: created.id, revision: created.revision, fields: { body: changed } }, "下書きの変更");
    const savedRecords = await recordsOf(actions.mcpDraftSaved);
    expect(savedRecords.map((e) => [e.actorUserId, e.targetIds.includes(created.id)]), "変更の記録（誰が、どの記事を）").toEqual([[writer.member.userId, true]]);

    // 記録には、IDと操作の種類だけを残し、内容を残さない（原則7）
    const all = JSON.stringify((await yomi.readAuditLog(site.adminSession, site.id)).map((e) => e.raw));
    for (const value of [title, body, changed]) expectTextNotLeaked(all, value, "監査ログ");

    // 人が管理画面で保存しても、MCPの記録は増えない（誰が書いたかを見分けられる）
    await yomi.saveDraft(site.editorSession, site.id, created.id, { title: marker("mcp04-human") });
    expect((await recordsOf(actions.mcpDraftSaved)).length, "管理画面での保存が、MCPの記録になった").toBe(1);
  },
  TEST_TIMEOUT_MS,
);

inv(
  "inv_mcp_05",
  "MCPの範囲を持たない配信APIのキーと個人トークンでは、MCPを使えない。MCPの範囲のキーとトークンでは、MCPのほかのAPIを使えない",
  async () => {
    const { yomi } = await world();
    const site = await siteFor("mcp05", { drafts: true });
    const writer = await writerFor(site, "admin");
    const secret = marker("mcp05");
    const { id } = await yomi.createEntry(site.editorSession, site.id, { title: secret, body: simpleBody(secret) });
    await yomi.publishEntry(site.editorSession, site.id, id);

    // 1. MCPの範囲を持たないキー・トークン・セッションと、何も付けないリクエストでは、MCPを使えない
    await yomi.reauthenticate(site.adminSession, site.admin);
    const registerKey = await yomi.createApiKey(site.adminSession, site.id, ["register"]);
    const plainToken = await yomi.createPersonalToken(site.adminSession, [site.id], { scopes: ["read", "write"] });
    const outsiders: [string, Auth][] = [
      ["範囲 read のキー", asBearer(site.readKey.secret)],
      ["範囲 register のキー", asBearer(registerKey.secret)],
      ["範囲 answer のキー", asBearer(site.answerKey.secret)],
      ["範囲 read・write の個人トークン", asBearer(plainToken.secret)],
      ["管理画面のセッション", asSession(site.adminSession)],
      ["認証なし", { kind: "none" }],
    ];
    const calls: McpCall[] = [{ tool: "get", id }, { tool: "getDraft", id }, { tool: "createDraft", fields: { title: marker("mcp05-new"), body: "本文" } }];
    for (const [who, auth] of outsiders) {
      expectRejected(await yomi.mcpToolsRaw(auth, site.id), `${who}でのMCPの道具の一覧`);
      for (const call of calls) {
        const res = await mcp(auth, site.id, call);
        expectRejected(res, `${who}でのMCPの ${call.tool}`);
        expectNotLeaked(res, secret, `${who}でのMCPの ${call.tool}`);
      }
    }
    expect((await yomi.listEntries(site.editorSession, site.id)).map((e) => e.id), "MCPの範囲を持たないものが、記事を作った").toEqual([id]);

    // 対照: MCPの範囲のキーとトークンなら使える
    await accepted(asBearer(site.mcpKey.secret), site.id, { tool: "get", id }, "範囲 mcp のキーでの取得");
    await accepted(writer.auth, site.id, { tool: "getDraft", id }, "範囲 mcp-draft のトークンでの下書きの取得");

    // 2. MCPの範囲のキーでは、配信API・検索・回答・クエリの登録を使えない
    const list = await yomi.registerQuery(site.id, registerKey.secret, { kind: "list" });
    expectSuccess(await yomi.deliveryRaw(site.id, site.readKey.secret, list), "対照: 範囲 read のキーでの配信API");
    const key = site.mcpKey.secret;
    const delivery: [string, HttpResponse][] = [
      ["配信API", await yomi.deliveryRaw(site.id, key, list)],
      ["サイト内検索", await yomi.deliveryRaw(site.id, key, site.searchQuery, { text: secret, locale: "ja" })],
      ["回答API", await yomi.answerRaw(site.id, key, site.answerQuery, { question: "質問です" })],
      ["クエリの登録", await yomi.registerQueryRaw(site.id, key, { kind: "list" })],
    ];
    for (const [what, res] of delivery) {
      expectRejected(res, `範囲 mcp のキーでの${what}`);
      expectNotLeaked(res, secret, `範囲 mcp のキーでの${what}`);
    }

    // 3. どちらでも、管理APIのどの操作も使えない（管理者の mcp-draft のトークンでも、読むことも公開もできない）
    const before = await yomi.getDraft(site.editorSession, site.id, id);
    const target = { workspaceId: site.id, entryId: id, userId: site.editor.userId, apiKeyId: site.readKey.id };
    for (const [who, auth] of [["範囲 mcp のキー", asBearer(key)], ["範囲 mcp-draft のトークン", writer.auth]] as const) {
      expectRejected(await yomi.meRaw(auth), `${who}での本人情報の取得`);
      for (const op of operationsOf(yomi)) {
        const res = await op.call(auth, target);
        expectRejected(res, `${who}での ${op.name}`);
        expectNotLeaked(res, secret, `${who}での ${op.name}`);
      }
    }
    expect(await yomi.getDraft(site.editorSession, site.id, id), "MCPの範囲のキーかトークンで、管理APIから下書きが変わった").toEqual(before);

    // 4. MCPの範囲は、ほかの範囲と混ぜて発行できない
    await yomi.reauthenticate(site.adminSession, site.admin);
    for (const scope of ["read", "register", "answer"] as const) {
      await expect(yomi.createApiKey(site.adminSession, site.id, ["mcp", scope]), `範囲 mcp と ${scope} を混ぜたキーの発行`).rejects.toThrow(/状態コード 4\d\d/);
    }
    for (const scope of ["read", "write"] as const) {
      await expect(yomi.createPersonalToken(site.adminSession, [site.id], { scopes: ["mcp-draft", scope] }), `範囲 mcp-draft と ${scope} を混ぜたトークンの発行`).rejects.toThrow(
        /状態コード 4\d\d/,
      );
    }
  },
  TEST_TIMEOUT_MS,
);

inv(
  "inv_mcp_06",
  "ワークスペースの設定で「MCPでの下書き」をONにしない限り、MCPでは下書きを読むことも書くこともできない（既定はOFF）",
  async () => {
    const { yomi } = await world();
    const site = await siteFor("mcp06", { drafts: false });
    const writer = await writerFor(site, "admin");
    const title = marker("mcp06");
    const { id } = await yomi.createEntry(site.editorSession, site.id, { title, body: simpleBody(title) });

    const expectClosed = async (when: string) => {
      const before = await yomi.getDraft(site.editorSession, site.id, id);
      const entries = (await yomi.listEntries(site.editorSession, site.id)).length;
      const calls: McpCall[] = [
        { tool: "listDrafts" },
        { tool: "getDraft", id },
        { tool: "createDraft", fields: { title: marker("mcp06-new"), body: "本文" } },
        { tool: "updateDraft", id, revision: before.revision, fields: { title: marker("mcp06-changed") } },
      ];
      for (const call of calls) {
        const res = await mcp(writer.auth, site.id, call);
        await expectMcpRefused(res, `${when}の ${call.tool}`);
        expectNotLeaked(res, before.title, `${when}の ${call.tool}`);
      }
      expect((await yomi.listEntries(site.editorSession, site.id)).length, `${when}に、記事が増えた`).toBe(entries);
      expect(await yomi.getDraft(site.editorSession, site.id, id), `${when}に、下書きが変わった`).toEqual(before);
    };
    await expectClosed("既定（OFF）");

    // スイッチは、編集者も、MCPのトークンも変えられない
    expectRejected(await yomi.setMcpDraftsRaw(asSession(site.editorSession), site.id, true), "編集者による設定の変更");
    expectRejected(await yomi.setMcpDraftsRaw(writer.auth, site.id, true), "MCPのトークンによる設定の変更");
    await expectClosed("変更を断られた後");

    // 対照: 管理者がONにすると、同じトークンで読み書きできる
    await yomi.reauthenticate(site.adminSession, site.admin);
    await yomi.setMcpDrafts(site.adminSession, site.id, true);
    const listed = await accepted(writer.auth, site.id, { tool: "listDrafts" }, "ONにした後の下書きの一覧");
    expect(yomi.mcpEntryIds(listed), "ONにした後の下書きの一覧").toContain(id);
    const draft = yomi.mcpDraft(await accepted(writer.auth, site.id, { tool: "getDraft", id }, "ONにした後の下書きの取得"));
    await accepted(writer.auth, site.id, { tool: "updateDraft", id, revision: draft.revision, fields: { title: marker("mcp06-on") } }, "ONにした後の変更");

    // OFFに戻すと、発行済みのトークンでもすぐに使えなくなる
    await yomi.setMcpDrafts(site.adminSession, site.id, false);
    await expectClosed("OFFに戻した後");
    // 読む道具（公開中の記事）は、このスイッチに関わらず使える
    await accepted(asBearer(site.mcpKey.secret), site.id, { tool: "list" }, "OFFのときの、公開中の記事の一覧");
  },
  TEST_TIMEOUT_MS,
);

inv(
  "inv_mcp_07",
  "誰かが編集中の記事と、読んだ後に変わった下書きには、MCPで保存できない",
  async () => {
    const { yomi } = await world();
    const site = await siteFor("mcp07", { drafts: true });
    const writer = await writerFor(site, "admin");
    const { id } = await yomi.createEntry(site.editorSession, site.id, { title: marker("mcp07"), body: simpleBody("最初") });
    const stored = () => yomi.getDraft(site.editorSession, site.id, id);
    const readByMcp = async () => yomi.mcpDraft(await accepted(writer.auth, site.id, { tool: "getDraft", id }, "下書きの取得"));
    const update = (revision: string, body: string, extraArguments?: Record<string, unknown>) =>
      mcp(writer.auth, site.id, { tool: "updateDraft", id, revision, fields: { body }, extraArguments });

    // 編集中の記事には、最新のリビジョン番号でも保存できない。ほかの人の編集中も、トークンの本人の編集中も同じ
    for (const [who, session] of [["ほかの人", site.editorSession], ["トークンの本人", writer.session]] as const) {
      const lockId = await yomi.acquireEditLock(session, site.id, id);
      const before = await stored();
      await expectMcpRefused(await update(before.revision, marker("mcp07-locked")), `${who}が編集中の記事への保存`);
      // ロックの引き継ぎを頼む引数を混ぜても、保存も引き継ぎもできない
      await expectMcpRefused(await update(before.revision, marker("mcp07-takeover"), { takeOver: true, force: true }), `${who}が編集中の記事への、引き継ぎを頼む保存`);
      expect(await stored(), `${who}が編集中の下書きが変わった`).toEqual(before);
      // 編集中の人は、そのまま保存できる（ロックを奪われていない）
      expectSuccess(
        await yomi.saveDraftRaw(asSession(session), site.id, id, { body: simpleBody(marker("mcp07-human")) }, before.revision, { lockId }),
        `編集中の${who}の保存`,
      );
      await yomi.releaseEditLock(session, site.id, id, lockId);
    }

    // 読んだ後に人が変えた下書きには、読んだときのリビジョン番号では保存できない
    const read = await readByMcp();
    await yomi.saveDraft(site.editorSession, site.id, id, { body: simpleBody(marker("mcp07-newer")) });
    const newer = await stored();
    await expectMcpRefused(await update(read.revision, marker("mcp07-stale")), "読んだ後に変わった下書きへの保存");
    expect(await stored(), "人が保存した内容が上書きされた").toEqual(newer);

    // 対照: 読み直せば保存できる
    const fresh = marker("mcp07-fresh");
    const again = await update((await readByMcp()).revision, fresh);
    expect(yomi.mcpAccepted(again), "読み直した後の保存が断られた").toBe(true);
    expect(JSON.stringify((await stored()).body), "読み直した後の保存の内容がない").toContain(fresh);
  },
  TEST_TIMEOUT_MS,
);

/** 本文の中の、指定した種類のノードを、出てくる順に返す。 */
function nodesOf(body: TiptapDoc, type: string): TiptapNode[] {
  const found: TiptapNode[] = [];
  const walk = (n: TiptapNode) => {
    if (n.type === type) found.push(n);
    n.content?.forEach(walk);
  };
  body.content.forEach(walk);
  return found;
}

inv(
  "inv_mcp_08",
  "MCPで本文をMarkdownで保存しても、Markdownで表せない内容は失われない（失われる保存は受け付けられない）",
  async () => {
    const { yomi } = await world();
    const site = await siteFor("mcp08", { drafts: true });
    const writer = await writerFor(site, "editor");
    const stored = (id: string) => yomi.getDraft(site.editorSession, site.id, id);
    const read = async (id: string) => yomi.mcpDraft(await accepted(writer.auth, site.id, { tool: "getDraft", id }, "下書きの取得"));

    // Markdown で表せない内容（埋め込み、カスタムノード）を持つ下書き
    const special: [string, TiptapNode][] = [
      ["embed", driver.body.embed(`https://www.youtube.com/embed/${marker("mcp08").slice(-11)}`)],
      ["callout", { type: "callout", attrs: { label: marker("mcp08-label") } }],
    ];
    for (const [type, node] of special) {
      const { id } = await yomi.createEntry(site.editorSession, site.id, { title: marker("mcp08"), body: doc(paragraph("前の段落"), node, paragraph("後の段落")) });
      const before = await stored(id);
      const kept = nodesOf(before.body, type);
      expect(kept.length, `テストの前提: ${type} のある下書き`).toBe(1);

      // 読んだ Markdown に書き足す保存は、断られるか、ノードを保って保存されるかのどちらか
      const draft = await read(id);
      const added = marker("mcp08-added");
      const res = await mcp(writer.auth, site.id, { tool: "updateDraft", id, revision: draft.revision, fields: { body: `${draft.markdown}\n\n${added}\n` } });
      expect(res.status, "書き足す保存で、サーバーの中の失敗が起きた").toBeLessThan(500);
      const after = await stored(id);
      expect(nodesOf(after.body, type), `Markdown での保存で、${type} が失われたか変わった`).toEqual(kept);
      if (yomi.mcpAccepted(res)) expect(JSON.stringify(after.body), "成功した保存の内容がない").toContain(added);
      else expect(after, "断られた保存で、下書きが変わった").toEqual(before);

      // ノードのない Markdown で全体を置き換える保存は、断られる
      await expectMcpRefused(
        await mcp(writer.auth, site.id, { tool: "updateDraft", id, revision: after.revision, fields: { body: "全体を置き換える本文" } }),
        `${type} が消える Markdown での保存`,
      );
      expect(await stored(id), "断られた保存で、下書きが変わった").toEqual(after);

      // 対照: 本文を変えない保存と、JSON での保存はできる
      const title = marker("mcp08-title");
      await accepted(writer.auth, site.id, { tool: "updateDraft", id, revision: after.revision, fields: { title } }, "タイトルだけの変更");
      const titled = await stored(id);
      expect(titled.title).toBe(title);
      expect(titled.body, "タイトルだけの変更で、本文が変わった").toEqual(after.body);
      const json = marker("mcp08-json");
      await accepted(
        writer.auth,
        site.id,
        { tool: "updateDraft", id, revision: titled.revision, fields: { body: doc(...titled.body.content, paragraph(json)) } },
        "JSON での変更",
      );
      const viaJson = await stored(id);
      expect(nodesOf(viaJson.body, type), `JSON での変更で、${type} が変わった`).toEqual(kept);
      expect(JSON.stringify(viaJson.body), "JSON での変更の内容がない").toContain(json);
    }

    // 対照: Markdown で表せる内容だけの下書きは、Markdown で保存でき、内容と見出しのアンカーIDが残る
    const label = marker("mcp08-link");
    const { id } = await yomi.createEntry(site.editorSession, site.id, {
      title: marker("mcp08-plain"),
      body: doc(
        heading("最初の見出し"),
        paragraph("普通の文と", text("太字", [{ type: "bold" }]), "と", link(label, "https://example.com/mcp08")),
        { type: "bulletList", content: [{ type: "listItem", content: [paragraph("項目")] }] },
        heading("次の見出し", 3),
        paragraph("終わり"),
      ),
    });
    const before = await stored(id);
    const draft = await read(id);
    const added = marker("mcp08-plain-added");
    await accepted(writer.auth, site.id, { tool: "updateDraft", id, revision: draft.revision, fields: { body: `${draft.markdown}\n\n${added}\n` } }, "Markdown で表せる下書きへの書き足し");
    const after = await stored(id);
    const anchors = (d: TiptapDoc) => headingsOf(d).map((h) => [headingText(h), h.attrs?.["level"], driver.body.anchorIdOf(h)]);
    expect(anchors(before.body).every(([, , anchor]) => typeof anchor === "string"), "テストの前提: 見出しにアンカーIDがある").toBe(true);
    expect(anchors(after.body), "見出しかアンカーIDが変わった").toEqual(anchors(before.body));
    expect(after.body.content.slice(0, before.body.content.length), "書き足していないところが変わった").toEqual(before.body.content);
    expect(JSON.stringify(after.body), "書き足した内容がない").toContain(added);
  },
  TEST_TIMEOUT_MS,
);
