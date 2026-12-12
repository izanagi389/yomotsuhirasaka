// テストの舞台: 2つのワークスペース（A・B）と、それぞれの利用者・公開記事・APIキー。
// テストのファイルごとに新しく作るので、他のファイルの結果に左右されない。

import { randomUUID } from "node:crypto";
import { asBearer, driver, type YomiClient, type Credentials, type IssuedSecret, type Member, type OperationTarget, type Organization, type RegisteredQuery, type ServerConfig, type Session, type StartedServer } from "./driver.js";
import { SEARCHABLE_TEMPLATE, type TemplateSpec } from "./template.js";
import { simpleBody } from "./body.js";
import { env } from "./env.js";
import { mockLlm } from "./mock-llm.js";

/** 応答に含まれてはいけない値を見分けるための、一意な目印。 */
export const marker = (label: string): string => `MARKER-${label}-${randomUUID()}`;

/** テストごとに一意なメールアドレス。 */
export const uniqueEmail = (label: string): string => `${label.toLowerCase()}-${randomUUID().slice(0, 12)}@inv.test`;

let ipCounter = 0;
/** テストごとに一意な接続元のIPアドレス（198.18.0.0/15、ベンチマーク用の範囲）。 */
export const uniqueIp = (): string => {
  ipCounter += 1;
  const n = (process.pid * 997 + ipCounter) % 65_000;
  return `198.${18 + Math.floor(n / 32_768)}.${Math.floor(n / 256) % 128}.${(n % 254) + 1}`;
};

/** 指定した秒数だけ待つ。 */
export const sleep = (seconds: number): Promise<void> => new Promise((r) => setTimeout(r, seconds * 1000));

export interface WorkspaceFixture {
  id: string;
  /** ワークスペースの名前（削除の確認で入力する）。 */
  name: string;
  admin: Member;
  adminSession: Session;
  editor: Member;
  editorSession: Session;
  /** 公開済みの記事。タイトルと本文に `secretMarker` を含む。 */
  entryId: string;
  secretMarker: string;
  readKey: IssuedSecret;
  registerKey: IssuedSecret;
  listQuery: RegisteredQuery;
  byIdQuery: RegisteredQuery;
  /** 管理APIの操作の一覧を、このワークスペースに向けて呼ぶための対象。 */
  target: OperationTarget;
}

export interface World {
  yomi: YomiClient;
  serverAdmin: Credentials;
  serverAdminSession: Session;
  a: WorkspaceFixture;
  b: WorkspaceFixture;
}

/** 舞台の A・B と同じ作りのワークスペースを、指定したCMSに作る（別に起動したサーバーやインスタンスで使う）。 */
export async function makeWorkspace(
  yomi: YomiClient,
  serverAdmin: Credentials,
  serverAdminSession: Session,
  label: string,
  options: { organizationId?: string } = {},
): Promise<WorkspaceFixture> {
  await yomi.reauthenticate(serverAdminSession, serverAdmin);
  const name = `inv-${label}-${randomUUID().slice(0, 8)}`;
  const { id } = await yomi.createWorkspace(serverAdminSession, name, options);

  const admin = await yomi.createMember(serverAdminSession, id, "admin");
  const adminSession = await yomi.login(admin);
  const editor = await yomi.createMember(adminSession, id, "editor");
  const editorSession = await yomi.login(editor);

  const secretMarker = marker(label);
  const entry = await yomi.createEntry(editorSession, id, {
    title: `記事 ${secretMarker}`,
    body: simpleBody(`本文 ${secretMarker}`),
  });
  await yomi.publishEntry(editorSession, id, entry.id);

  await yomi.reauthenticate(adminSession, admin);
  const readKey = await yomi.createApiKey(adminSession, id, ["read"]);
  const registerKey = await yomi.createApiKey(adminSession, id, ["register"]);
  const listQuery = await yomi.registerQuery(id, registerKey.secret, { kind: "list" });
  const byIdQuery = await yomi.registerQuery(id, registerKey.secret, { kind: "byId", include: ["body"] });

  return {
    id,
    name,
    admin,
    adminSession,
    editor,
    editorSession,
    entryId: entry.id,
    secretMarker,
    readKey,
    registerKey,
    listQuery,
    byIdQuery,
    target: { workspaceId: id, entryId: entry.id, userId: editor.userId, apiKeyId: readKey.id },
  };
}

/** 組織の舞台（M5）。組織の管理者と、組織の中のワークスペース（舞台の A・B と同じ作り）。 */
export interface OrganizationFixture extends Organization {
  /** 組織の管理者（多要素認証を設定済み。ワークスペースのロールは持たない）。 */
  admin: Member;
  adminSession: Session;
  ws: WorkspaceFixture;
}

/** 組織を作り、組織の管理者と、組織の中のワークスペースを用意する。 */
export async function makeOrganization(world: World, label: string): Promise<OrganizationFixture> {
  const { yomi, serverAdmin, serverAdminSession } = world;
  await yomi.reauthenticate(serverAdminSession, serverAdmin);
  const org = await yomi.createOrganization(serverAdminSession, `inv-org-${label}-${randomUUID().slice(0, 8)}`);
  const admin = await yomi.createOrganizationAdmin(serverAdminSession, org.id);
  const adminSession = await yomi.login(admin);
  const ws = await makeWorkspace(yomi, serverAdmin, serverAdminSession, `${label}-ws`, { organizationId: org.id });
  return { ...org, admin, adminSession, ws };
}

/** 削除のテストのための、使い捨てのワークスペース（舞台の A・B と同じ作り）。 */
export async function disposableWorkspace(world: World, label: string): Promise<WorkspaceFixture> {
  return makeWorkspace(world.yomi, world.serverAdmin, world.serverAdminSession, label);
}

/**
 * 操作の一覧を呼ぶための使い捨ての対象（記事・利用者・APIキー）を、ワークスペースの中に新しく作る。
 * 状態を変える操作を試しても、舞台の記事やキーが壊れないようにするため。
 */
export async function disposableTarget(world: World, ws: WorkspaceFixture): Promise<OperationTarget> {
  const { yomi } = world;
  const member = await yomi.createMember(ws.adminSession, ws.id, "author");
  const entry = await yomi.createEntry(ws.editorSession, ws.id, { title: marker("disposable"), body: simpleBody("使い捨て") });
  await yomi.reauthenticate(ws.adminSession, ws.admin);
  const key = await yomi.createApiKey(ws.adminSession, ws.id, ["read"]);
  return { workspaceId: ws.id, entryId: entry.id, userId: member.userId, apiKeyId: key.id };
}

export async function createWorld(): Promise<World> {
  const yomi = driver.connect(env.yomiUrl);
  const serverAdmin = env.serverAdmin;
  const serverAdminSession = await yomi.login(serverAdmin);
  const a = await makeWorkspace(yomi, serverAdmin, serverAdminSession, "A");
  const b = await makeWorkspace(yomi, serverAdmin, serverAdminSession, "B");
  return { yomi, serverAdmin, serverAdminSession, a, b };
}

/** 最初に呼ばれたときに舞台を作り、以降は同じ舞台を返す（ファイルごとに1つ）。 */
export function lazyWorld(): () => Promise<World> {
  let promise: Promise<World> | null = null;
  return () => (promise ??= createWorld());
}

// ---------------------------------------------------------------------------
// サイト内検索の舞台（M3）
// ---------------------------------------------------------------------------

/** 本文（body）を検索の対象にしたテンプレートのワークスペース。記事は入っていない。 */
export interface SearchWorkspace {
  id: string;
  admin: Member;
  adminSession: Session;
  editor: Member;
  editorSession: Session;
  readKey: IssuedSecret;
  /** クエリを登録するためのキー。 */
  registerKey: IssuedSecret;
  /** 登録済みのサイト内検索のクエリ。 */
  searchQuery: RegisteredQuery;
}

export interface SearchWorld {
  yomi: YomiClient;
  a: SearchWorkspace;
  b: SearchWorkspace;
}

async function makeSearchWorkspace(yomi: YomiClient, serverAdmin: Credentials, serverAdminSession: Session, label: string): Promise<SearchWorkspace> {
  await yomi.reauthenticate(serverAdminSession, serverAdmin);
  const { id } = await yomi.createWorkspace(serverAdminSession, `inv-${label}-${randomUUID().slice(0, 8)}`, { template: SEARCHABLE_TEMPLATE.name });
  const admin = await yomi.createMember(serverAdminSession, id, "admin");
  const adminSession = await yomi.login(admin);
  const editor = await yomi.createMember(adminSession, id, "editor");
  const editorSession = await yomi.login(editor);
  await yomi.reauthenticate(adminSession, admin);
  const readKey = await yomi.createApiKey(adminSession, id, ["read"]);
  const registerKey = await yomi.createApiKey(adminSession, id, ["register"]);
  const searchQuery = await yomi.registerQuery(id, registerKey.secret, { kind: "search" });
  return { id, admin, adminSession, editor, editorSession, readKey, registerKey, searchQuery };
}

/**
 * 検索の舞台: テスト環境のCMSに SEARCHABLE_TEMPLATE をデプロイし、それを使う2つのワークスペース（A・B）を作る。
 * テスト環境のCMSは擬似LLMにつながっていて、埋め込みの予算の天井の既定値は十分に大きい（server-process.ts）。
 */
export async function createSearchWorld(): Promise<SearchWorld> {
  const yomi = driver.connect(env.yomiUrl);
  const serverAdmin = env.serverAdmin;
  const serverAdminSession = await yomi.login(serverAdmin);
  await yomi.reauthenticate(serverAdminSession, serverAdmin);
  const token = await yomi.deployToken(serverAdminSession, serverAdmin);
  const res = await yomi.deployTemplateRaw(asBearer(token), SEARCHABLE_TEMPLATE);
  if (res.status < 200 || res.status >= 300) throw new Error(`SEARCHABLE_TEMPLATE をデプロイできない（${res.status}）: ${res.text}`);
  const a = await makeSearchWorkspace(yomi, serverAdmin, serverAdminSession, "SA");
  const b = await makeSearchWorkspace(yomi, serverAdmin, serverAdminSession, "SB");
  return { yomi, a, b };
}

/** 最初に呼ばれたときに検索の舞台を作り、以降は同じ舞台を返す（ファイルごとに1つ）。 */
export function lazySearchWorld(): () => Promise<SearchWorld> {
  let promise: Promise<SearchWorld> | null = null;
  return () => (promise ??= createSearchWorld());
}

// ---------------------------------------------------------------------------
// 質問応答の舞台（M4）
// ---------------------------------------------------------------------------

/** 質問応答のワークスペース。記事は入っていない。 */
export interface AnswerWorkspace {
  id: string;
  editorSession: Session;
  /** ワークスペースの管理者（回答の設定を変えられる）。再認証には admin を使う。 */
  admin: Member;
  adminSession: Session;
  /** 編集者（重い権限の付与の対象に使う）。 */
  editor: Member;
  readKey: IssuedSecret;
  /** 回答APIを呼ぶキー（answer のスコープだけ）。 */
  answerKey: IssuedSecret;
  searchQuery: RegisteredQuery;
  /** 登録済みの、まとめて返す回答のクエリ。 */
  answerQuery: RegisteredQuery;
  /** 登録済みの、ストリーミングの回答のクエリ。 */
  answerStreamQuery: RegisteredQuery;
}

export interface AnswerWorld {
  yomi: YomiClient;
  /** このインスタンスが擬似LLMにつなぐキー（記録・障害・回答の組み立て方は、このキーに対して設定する）。 */
  llmKey: string;
  /**
   * ワークスペースを作る。埋め込みと回答の予算の天井は、answerCeiling を指定しなければ十分に大きくする。
   * answerCeiling は回答の予算の天井（トークン数。入力・出力、月・日のすべてに同じ値）。
   * visitorId を true にすると、回答のクエリを、訪問者の識別子の変数 visitorId も受け取る形で登録する。
   * cached を true にすると、回答のクエリで、回答キャッシュから返したか（cached）も選ぶ。
   * assistCeiling は編集者向けの支援の予算の天井（トークン数。入力・出力、月・日のすべてに同じ値）。指定したときだけ設定する。
   */
  workspace(
    label: string,
    options?: { answerCeiling?: number; assistCeiling?: number; visitorId?: boolean; cached?: boolean; llmOverride?: boolean; organizationId?: string },
  ): Promise<AnswerWorkspace>;
  /** このインスタンスのサーバーの設定（driver.storage に渡す）。 */
  config: ServerConfig;
  /** このインスタンスのサーバー管理者（ワークスペースの上限を変えるときに使う）。 */
  serverAdmin: Member;
  /** このインスタンスのサーバーのプロセス。 */
  server: StartedServer;
  stop(): Promise<void>;
}

/** 回答の予算の、十分に大きい天井。 */
const LARGE_BUDGET = 10_000_000;

/**
 * 質問応答の舞台: 専用のインスタンスを、専用のキーで擬似LLMにつないで起動する（擬似LLMの記録と回答の組み立て方は
 * キーごとなので、他のテストと混ざらない）。同じファイルのテストは順に流れるので、このキーを共有する。
 * 各テストは、使い終わったら擬似LLMの障害と回答の組み立て方を元に戻す。
 */
export async function createAnswerWorld(
  options: Pick<ServerConfig, "answerRateLimits" | "loginHistoryRetention" | "metrics"> & {
    llm?: Partial<NonNullable<ServerConfig["llm"]>>;
    /** デプロイするテンプレート（既定は SEARCHABLE_TEMPLATE。検索の対象のフィールドを持つこと）。 */
    template?: TemplateSpec;
  } = {},
): Promise<AnswerWorld> {
  const { template = SEARCHABLE_TEMPLATE, ...serverOptions } = options;
  const llmKey = `inv-answer-${randomUUID().slice(0, 8)}`;
  const instance = await driver.createIsolatedInstance();
  const config: ServerConfig = {
    ...instance.config,
    ...serverOptions,
    llm: { ...mockLlm.connection(llmKey), chatModel: mockLlm.chatModel, ...serverOptions.llm },
  };
  const started = await driver.startServer(config);
  if (started.outcome !== "ready") throw new Error(`擬似LLMにつないだサーバーが起動しない:\n${started.output}`);
  const yomi = started.client!;
  const sa = await yomi.login(instance.serverAdmin);
  await yomi.reauthenticate(sa, instance.serverAdmin);
  const token = await yomi.deployToken(sa, instance.serverAdmin);
  const res = await yomi.deployTemplateRaw(asBearer(token), template);
  if (res.status < 200 || res.status >= 300) throw new Error(`${template.name} をデプロイできない（${res.status}）: ${res.text}`);
  return {
    yomi,
    llmKey,
    config,
    serverAdmin: instance.serverAdmin,
    server: started,
    async workspace(label, options = {}) {
      await yomi.reauthenticate(sa, instance.serverAdmin);
      if (options.organizationId !== undefined) {
        // テンプレートは組織の持ち物なので、その組織にもデプロイしておく（同じ内容なら何も変わらない）
        const orgToken = await yomi.organizationDeployToken(sa, instance.serverAdmin, options.organizationId);
        const deployed = await yomi.deployOrganizationTemplateRaw(asBearer(orgToken), options.organizationId, template);
        if (deployed.status < 200 || deployed.status >= 300) throw new Error(`${template.name} を組織にデプロイできない（${deployed.status}）: ${deployed.text}`);
      }
      const { id } = await yomi.createWorkspace(sa, `inv-${label}-${randomUUID().slice(0, 8)}`, {
        template: template.name,
        ...(options.organizationId !== undefined ? { organizationId: options.organizationId } : {}),
      });
      const answer = options.answerCeiling ?? LARGE_BUDGET;
      await yomi.setWorkspaceLimits(sa, id, {
        embeddingTokensPerMonth: LARGE_BUDGET,
        embeddingTokensPerDay: LARGE_BUDGET,
        answerInputTokensPerMonth: answer,
        answerInputTokensPerDay: answer,
        answerOutputTokensPerMonth: answer,
        answerOutputTokensPerDay: answer,
        ...(options.llmOverride ? { llmOverride: true } : {}),
        ...(options.assistCeiling !== undefined
          ? {
              assistInputTokensPerMonth: options.assistCeiling,
              assistInputTokensPerDay: options.assistCeiling,
              assistOutputTokensPerMonth: options.assistCeiling,
              assistOutputTokensPerDay: options.assistCeiling,
            }
          : {}),
      });
      const admin = await yomi.createMember(sa, id, "admin");
      const adminSession = await yomi.login(admin);
      const editor = await yomi.createMember(adminSession, id, "editor");
      const editorSession = await yomi.login(editor);
      await yomi.reauthenticate(adminSession, admin);
      const readKey = await yomi.createApiKey(adminSession, id, ["read"]);
      const answerKey = await yomi.createApiKey(adminSession, id, ["answer"]);
      const registerKey = await yomi.createApiKey(adminSession, id, ["register"]);
      return {
        id,
        editorSession,
        admin,
        adminSession,
        editor,
        readKey,
        answerKey,
        searchQuery: await yomi.registerQuery(id, registerKey.secret, { kind: "search" }),
        answerQuery: await yomi.registerQuery(id, registerKey.secret, { kind: "answer", visitorId: options.visitorId, cached: options.cached }),
        answerStreamQuery: await yomi.registerQuery(id, registerKey.secret, { kind: "answerStream", visitorId: options.visitorId, cached: options.cached }),
      };
    },
    stop: () => started.stop(),
  };
}
