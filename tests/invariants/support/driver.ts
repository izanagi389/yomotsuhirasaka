// ドライバー: 約束のテストと、実際のCMSのAPI・設定・DB・CLIのつなぎ目。
//
// 約束のテストは「何を確かめるか」だけを書き、管理APIのURLや設定の書式などの
// 実装の細部はこのファイルに閉じ込める。管理APIの形が決まるまで、各関数は
// NotImplementedError を投げる。実装を担当するAIが、APIを作るのと同時に中身を書く。
//
// このファイルの規則（変更は持ち主のレビューを受ける。CODEOWNERS）:
// - 中身は「HTTPの呼び出し・設定の書き出し・プロセスの起動・応答の読み取り」だけにする。合否の判定を書かない。
// - 失敗を成功に見せかけない。セットアップ用の関数（名前が Raw で終わらないもの）は、
//   CMSが失敗を返したら例外を投げる。
// - 生の応答を返す関数（名前が Raw で終わるもの、adminOperations）は、応答をそのまま返し、加工しない。
// - 読み取り用の関数（parse...、read...）は、応答の書式を読むだけにし、値を補ったり捨てたりしない。

import { toHttpResponse, type HttpResponse } from "./http.js";
import type { TiptapDoc, TiptapNode } from "./body.js";
import type { TemplateSpec } from "./template.js";
import { METRICS_PATH, SECRET_SETTING_NAMES, rotateEncryptionKeyWithCli, runServerCli, startServerProcess, validServerConfigFromEnv } from "./server-process.js";
import { connectAdmin } from "./admin-client.js";
import { listMail } from "./smtp-sink.js";
import { ident, withClient } from "./db.js";
import { env } from "./env.js";
import { createPrivateKey, createPublicKey, randomUUID, type KeyObject } from "node:crypto";
import { spawn } from "node:child_process";
import { copyFileSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { BASE_TEMPLATE } from "./template.js";

export class NotImplementedError extends Error {
  constructor(what: string) {
    super(`ドライバーが未実装です: ${what}（tests/invariants/support/driver.ts）`);
    this.name = "NotImplementedError";
  }
}

const todo = (what: string): never => {
  throw new NotImplementedError(what);
};

// ---------------------------------------------------------------------------
// 利用者・セッション・認証
// ---------------------------------------------------------------------------

export interface Credentials {
  email: string;
  password: string;
  /** 多要素認証（TOTP）の秘密。設定していない利用者は undefined。 */
  totpSecret?: string;
}

/**
 * 個人に追加で付与できる重い権限（11-permissions-and-audit.md、Q76）。
 * - viewQuestionLog: 質問ログの閲覧（どのロールにも既定では付かない。M4で使う）
 * - manageLlm: LLMの接続設定と予算の変更（M3以降で使う）
 * - policySwitches: サイトの方針に関わるスイッチ（学習への利用の拒否、外部AI向けの素材に含める、チャットボットの対象）
 * - corrections: 訂正としての公開と、確認済みの記録
 * - takeOverEditing: 編集の引き継ぎ
 */
/**
 * 回答の設定（語り口と訪問者向けの定型文。M4、09-qa-chatbot.md「語り口」）。書いた項目だけを変える。
 * - politeness: 丁寧さ、length: 回答の長さ（プロンプトでの指示）
 * - freePrompt: 自由記述のシステムプロンプト。enabled が false なら、text を保存しても使わない
 * - phrases: コンテンツのロケールごとの「情報なし」の文
 */
export interface AnswerSettings {
  politeness?: "polite" | "casual";
  length?: "short" | "standard" | "detailed";
  freePrompt?: { enabled?: boolean; text?: string };
  phrases?: Record<string, { noInformation: string }>;
  /**
   * 答えない質問（09-qa-chatbot.md「拒否する語」）。words は拒否する語の一覧（書けば置き換える）、
   * creditCard・myNumber は組み込みの種類（クレジットカード番号らしい並び・マイナンバーらしい12桁）の ON/OFF。
   */
  refusal?: { words?: string[]; creditCard?: boolean; myNumber?: boolean };
}

/** 質問ログの設定（09-qa-chatbot.md「質問ログ」。ワークスペースの管理者が変える）。書いた項目だけを変える。 */
export interface QuestionLogSettings {
  enabled?: boolean;
  /** 保存期間（日）。 */
  retentionDays?: number;
}

/** 質問ログ（「書くべき記事の候補」）。答えられなかった質問を、同じ質問ごとにまとめたもの。 */
export interface QuestionCandidate {
  id: string;
  /** マスクした質問文。 */
  question: string;
  locale: string;
  count: number;
  lastAskedAt: string;
}

/** 意味の似た「答えられなかった質問」のまとまり（09-qa-chatbot.md「似た質問のまとめ」）。 */
export interface QuestionGroup {
  /** まとまりの中の質問の件数の合計。 */
  count: number;
  /** まとまりの中の質問（同じ質問ごと）。先頭が見出し。 */
  candidates: QuestionCandidate[];
}

/** サーバー管理者が決めるワークスペースの上限。書いた項目だけを変える。 */
export interface WorkspaceLimits {
  mediaBytes?: number;
  /** 埋め込みの作成の予算の天井（トークン数）。null は設定ファイルの既定値。 */
  embeddingTokensPerMonth?: number | null;
  embeddingTokensPerDay?: number | null;
  /** 訪問者向けの回答の予算の天井（トークン数、入力・出力別。M4）。null は設定ファイルの既定値。 */
  answerInputTokensPerMonth?: number | null;
  answerInputTokensPerDay?: number | null;
  answerOutputTokensPerMonth?: number | null;
  answerOutputTokensPerDay?: number | null;
  /** 編集者向けの支援の予算の天井（トークン数、入力・出力別。M4、Q70）。null は設定ファイルの既定値。 */
  assistInputTokensPerMonth?: number | null;
  assistInputTokensPerDay?: number | null;
  assistOutputTokensPerMonth?: number | null;
  assistOutputTokensPerDay?: number | null;
  /** ワークスペースが LLM の接続設定を上書きしてよいか（M4、10-llm-and-budget.md「接続設定の単位」）。 */
  llmOverride?: boolean;
}

/**
 * ワークスペースの LLM の接続設定の上書き（M4、Q26）。接続先はサーバー管理者が許可した一覧の名前で選ぶ。
 * apiKey は保存だけ（読み出せない）。embeddingModel はサーバー管理者が許可した埋め込みのモデルの名前。
 */
export interface WorkspaceLlm {
  endpoint: string;
  apiKey?: string;
  chatModel?: string;
  chatInputPrice?: number;
  chatOutputPrice?: number;
  embeddingModel?: string;
  /** 画像を読むモデル（代替テキストの案に使う。2026-11-17）。なければ代替テキストの案は使えない。 */
  visionModel?: string;
}

/** ワークスペースの埋め込みの作成の予算（トークン数）。null は上限なし（サーバー管理者の天井の範囲で）。 */
export interface EmbeddingBudget {
  tokensPerMonth: number | null;
  tokensPerDay: number | null;
}

/** ワークスペースの編集者向けの支援の予算（トークン数、入力・出力別。M4、Q70）。書いた向きだけを変える。 */
export interface AssistBudget {
  input?: EmbeddingBudget;
  output?: EmbeddingBudget;
}

/** 編集者向けのAI支援の設定（M4、10-llm-and-budget.md「編集者向けのAI支援」）。既定は無効。 */
export interface AssistSettings {
  enabled: boolean;
}

/**
 * 矛盾の検知の結果（M4、10-llm-and-budget.md「編集者向けのAI支援」）。公開の確認画面で始め、いまの下書きについて読む。
 * - notStarted: いまの下書きについては、まだ始めていない
 * - running: 動いている途中
 * - done: 終わった（conflicts は見つかった食い違い。なければ空）
 * - failed: LLM の障害などで終わらなかった
 * - disabled: ワークスペースで支援が無効
 * - budgetExhausted: 編集者向けの支援の予算が尽きた（period は尽きた期間。画面は「今月の上限に達しました」などと出す）
 */
export interface ConflictCheck {
  state: "notStarted" | "running" | "done" | "failed" | "disabled" | "budgetExhausted";
  period?: "month" | "day";
  conflicts: { entryId: string; explanation: string }[];
}

/** 埋め込みモデルの切り替えの、ワークスペースごとの状態（M3、08-search-and-related.md「モデルの変更」）。 */
export type EmbeddingSwitchState =
  /** 設定に新しいモデルがあるが、サーバー管理者がまだ開始していない。 */
  | "notStarted"
  /** 新しいモデルの埋め込みを作っている（検索は旧モデル）。 */
  | "inProgress"
  /** 予算が尽きて止まっている（検索は旧モデル）。 */
  | "paused"
  /** 新しいモデルに切り替わった。 */
  | "switched"
  /** 使っているモデルが設定にない（ベクトル検索は使えない）。 */
  | "needsMigration";

/** 埋め込みモデルの切り替えの見積もりと進み具合。 */
export interface EmbeddingSwitchStatus {
  /** 設定の新しいモデル（なければ null）。 */
  nextModel: string | null;
  workspaces: {
    workspaceId: string;
    /** 新しいモデルの埋め込みを、まだ作っていないチャンクの数。 */
    chunksToEmbed: number;
    /** そのトークン数の見積もり（多めに数える）。 */
    estimatedTokens: number;
    state: EmbeddingSwitchState;
  }[];
}

/**
 * 記事についての、ボタンで始める編集者向けのAI支援の種類（10-llm-and-budget.md「編集者向けのAI支援」）。
 * - stale: 見直しの手がかり（M4）
 * - structure: 構成の確認（論理の流れ・答えられなかった質問・近い記事との重なり。2026-11-17）
 * - proofread: 校正（誤りと読みやすさ。2026-11-17）
 * - summary / title: 要約とタイトルの案（スキーマの `assist` で指定した項目に当てる。2026-11-17）
 * 矛盾の検知は公開の確認画面が始めるもので、startConflictCheck を使う。代替テキストの案は画像ごとで、startAltTextSuggestion を使う。
 */
export type EntryAssistKind = "stale" | "structure" | "proofread" | "summary" | "title";

/**
 * ボタンで始める支援の結果。状態の意味は ConflictCheck と同じ。
 * items は提案・指摘・手がかりの数（中身の形は機能ごとに違い、約束のテストは数だけを見る）。
 */
export interface EntryAssistResult {
  state: "notStarted" | "running" | "done" | "failed" | "disabled" | "budgetExhausted";
  period?: "month" | "day";
  items: number;
}

export type HeavyPermission = "viewQuestionLog" | "manageLlm" | "policySwitches" | "corrections" | "takeOverEditing" | "switchTemplate";

export interface Member extends Credentials {
  userId: string;
}

export interface Session {
  /** ブラウザが送り返すCookie（名前 → 値）。 */
  cookies: Map<string, string>;
  /** 状態を変える操作に付けるCSRFトークン（ログインが完了していなければ空文字）。 */
  csrfToken: string;
  /** ログインの途中も含め、受け取ったすべての Set-Cookie ヘッダー。 */
  setCookieHeaders: string[];
}

/** 管理APIへの認証の付け方。 */
export type Auth =
  | { kind: "none" }
  | { kind: "session"; session: Session; csrf: "valid" | "missing" | { token: string } }
  | { kind: "bearer"; token: string };

export const asSession = (session: Session): Auth => ({ kind: "session", session, csrf: "valid" });
export const asBearer = (token: string): Auth => ({ kind: "bearer", token });

/** リクエストに付け足すもの。 */
export interface RequestExtras {
  /** URLのクエリに足すパラメーター。 */
  query?: Record<string, string>;
  headers?: Record<string, string>;
  /**
   * 接続元のIPアドレス。テスト環境では、テストの実行環境を信頼するプロキシとして設定しておき、
   * `X-Forwarded-For` で渡す（Q106）。回数制限が他のテストに波及しないよう、テストごとに別の値を使う。
   */
  clientIp?: string;
}

export interface LoginOptions {
  /** ログインの前から持っているCookie（新しい端末の判定用のCookieなど）。 */
  cookies?: Map<string, string>;
  extras?: RequestExtras;
  /** 組織の短い名前。SSOのログインで、その組織のログイン用の入口（組織のIdP）を使う（M5、組織）。 */
  organizationSlug?: string;
  /** 招待のトークン。SSOのログインで、新しい利用者として招待を承諾する。 */
  invitationToken?: string;
}

/** IdPのアカウントのひも付けの相手。省略すればインスタンスのIdP。 */
export interface OidcLinkOptions {
  organizationSlug?: string;
  /** 同時に承諾する、その組織への招待のトークン。 */
  invitationToken?: string;
}

export type WorkspaceRole = "admin" | "editor" | "author" | "viewer";

/**
 * 配信APIのキーのスコープ。"read" は公開版の読み取りだけ、"register" はクエリの登録、
 * "answer" は回答API（M4、09-qa-chatbot.md。お金がかかるので read とは分ける）、
 * "mcp" はMCPの読む道具だけ（M5、07-ai-delivery.md「MCP」。ほかの範囲と混ぜられない）。
 */
export type ApiKeyScope = "read" | "register" | "answer" | "mcp";

/** 個人トークンの範囲。"read" は読み取りだけ、"write" は本人のロールの範囲の書き込み、"deploy" はデプロイ（サーバー管理者だけ）、"mcp-draft" はMCPの書く道具だけ（M5）。 */
export type TokenScope = "read" | "write" | "deploy" | "mcp-draft";

export interface IssuedSecret {
  id: string;
  /** 発行時の応答にだけ含まれる秘密の値。 */
  secret: string;
  /** 発行時の応答（秘密の値を含む）。 */
  response: HttpResponse;
}

/** パスキー（ソフトウェアで作った認証器）。中身はドライバーが持つ。 */
export interface PasskeyHandle {
  readonly credentialId: string;
}

// ---------------------------------------------------------------------------
// 管理APIの操作の一覧
// ---------------------------------------------------------------------------

/** 操作の対象。テストごとに作った使い捨ての対象を渡す。 */
export interface OperationTarget {
  workspaceId: string;
  entryId: string;
  userId: string;
  apiKeyId: string;
}

/**
 * 管理APIの操作の一覧の1件。
 * 一覧には、ログインが必要な管理APIのすべての操作を載せる（新しい操作を作ったら、ここにも足す）。
 * ログインの前に使う操作（ログイン、リセットの要求、招待の承諾など）は載せない。
 */
export interface AdminOperation {
  /** 操作の名前（英語のキャメルケース）。 */
  name: string;
  /** 状態を変える操作か。 */
  mutating: boolean;
  /**
   * 操作の向き先。
   * - "self": ログイン中の本人に対する操作。target は使わない
   * - "workspace": target.workspaceId のワークスペースに対する操作
   * - "instance": インスタンス全体に対する操作（サーバー管理者向け）
   */
  scope: "self" | "workspace" | "instance";
  /** 1回呼び出して、応答をそのまま返す。 */
  call(auth: Auth, target: OperationTarget, extras?: RequestExtras): Promise<HttpResponse>;
}

// ---------------------------------------------------------------------------
// 記事・版・翻訳
// ---------------------------------------------------------------------------

export interface EntryInput {
  title: string;
  body: TiptapDoc;
  /** 省略時はドライバーが一意な値を付ける。 */
  slug?: string;
  /** 省略時はテンプレートの既定のロケール。 */
  locale?: string;
  /** その他のフィールド（`subtitle`、`summary`、`related`（翻訳グループIDの配列）など）。 */
  fields?: Record<string, unknown>;
}

export interface Draft {
  revision: string;
  title: string;
  body: TiptapDoc;
  slug: string;
  fields: Record<string, unknown>;
}

/**
 * MCPの道具（M5、07-ai-delivery.md「MCP」）。道具の名前と引数の形はドライバーに閉じ込める。
 * - 読む道具（配信APIのキー、範囲 mcp）: search・list・get
 * - 書く道具（個人トークン、範囲 mcp-draft）: types・listDrafts・getDraft・createDraft・updateDraft
 * - other: 上のほかの名前の道具を呼ぶ（ないことの確認に使う）
 */
export type McpCall =
  | { tool: "search"; text: string; locale?: string }
  | { tool: "list"; locale?: string }
  | { tool: "get"; id: string }
  | { tool: "types" }
  | { tool: "listDrafts" }
  | { tool: "getDraft"; id: string }
  | { tool: "createDraft"; fields: McpFields; extraArguments?: Record<string, unknown> }
  | { tool: "updateDraft"; id: string; revision: string; fields: McpFields; extraArguments?: Record<string, unknown> }
  | { tool: "other"; name: string; arguments: Record<string, unknown> };

/** MCPで書くフィールド。body は文字列ならMarkdown、オブジェクトならTiptapのJSON。slug は作成で省略するとドライバーが付ける。 */
export interface McpFields {
  title?: string;
  slug?: string;
  body?: string | TiptapDoc;
}

/** MCPで読んだ下書き。markdown は本文のMarkdown。 */
export interface McpDraft {
  id: string;
  revision: string;
  markdown: string;
}

/** テンプレートの切り替えの対応づけ（古い名前 → 新しい名前。null は対応づけない＝消える）。 */
export interface TemplateMapping {
  contentTypes?: Record<string, string | null>;
  /** `"<コンテンツタイプ>.<フィールド>"` → `"<フィールド>"`（対応づけたコンテンツタイプの中の名前）。 */
  fields?: Record<string, string | null>;
}

export interface VersionInfo {
  id: string;
  /** 「訂正として公開」した版か。 */
  isCorrection: boolean;
  /** 本文を抹消した版か。 */
  erased: boolean;
}

export interface TranslationInfo {
  groupId: string;
  locale: string;
  /** 元の記事。元なしなら null。 */
  sourceEntryId: string | null;
  /** 反映済みとして記録した元の記事の版。元なしなら null。 */
  reflectedSourceVersionId: string | null;
  /** 元の記事に、反映済みの版より後の版がある（「原文が更新された」状態。M2）。 */
  sourceUpdated: boolean;
  /** 反映済みの版より後に、「訂正として公開」した版がある（M2）。 */
  sourceCorrected: boolean;
}

/** 「やること」の1件（M2）。kind は項目の種類。 */
export interface TodoItem {
  kind:
    | "scheduleFailed"
    | "scheduleRetrying"
    | "reviewWaiting"
    | "notification"
    | "unwrittenCorrection"
    | "reviewRejected"
    | "sourceCorrected"
    | "reviewExpired"
    | "linkProblem"
    | "sourceUpdated"
    | "scheduleCancelled";
  /** 記事の項目の記事（通知の項目は null）。 */
  entryId: string | null;
  /** 通知の項目の、監査ログの記録の操作の種類と対象のID（M2）。 */
  notification?: { action: string; targetIds: string[] };
}

/** 元の記事の、反映済みの版から今の版までの差分（M2）。 */
export interface SourceDiff {
  /** 比べた元の記事の版（反映済みの版と、今の版）。 */
  fromVersionId: string | null;
  toVersionId: string | null;
  /** 差分を出せたか（版の本文が抹消されていると出せない）。 */
  available: boolean;
  /** 本文以外で変わったフィールドの名前。 */
  changedFields: string[];
  /** 変わったセクション。before・after はそのセクションの文字列（ないほうは null）。 */
  sections: { anchor: string | null; kind: "changed" | "added" | "removed"; before: string | null; after: string | null }[];
}

/** リダイレクト一覧の1件。to は「消えた（410）」のとき null。 */
export interface RedirectRule {
  from: string;
  to: string | null;
  status: number;
}

/** サイトマップの一覧の1件（M5、05-urls-and-redirects.md「サイトマップ」）。alternates は、同じ翻訳グループの他のロケールの記事。 */
export interface SitemapEntry {
  entryId: string;
  locale: string;
  url: string;
  lastModified: string;
  alternates: { locale: string; url: string }[];
}

export interface UrlChange {
  from: string;
  to: string;
}

// ---------------------------------------------------------------------------
// 配信API
// ---------------------------------------------------------------------------

/**
 * 配信APIのクエリの仕様。ドライバーが、テンプレートの命名に合わせたGraphQLの文に組み立てる。
 * fields を省略したときに返す項目は `id`・`title`・`slug` だけ（他のフィールドを使うクエリは fields で明示する）。
 * - list: 記事の一覧。変数 `locale`、`limit`（件数）を取る
 * - byId: 1件の記事。変数 `id`、`locale` を取る。include で返す項目を足す
 *   （bodyHtml・bodyMarkdown は、本文のフィールド `body` を変換器でHTML・Markdownにしたもの。M2）
 * - deep: 参照フィールド `related` を depth 段たどる（深さの検査用）
 * - wide: 一覧を aliases 個の別名で並べる（複雑さの検査用）
 * - redirects: ワークスペースのリダイレクト一覧（M2。読むのは driver.redirects.parse）
 * - sitemap: サイトマップを作るための、公開中の記事の一覧（M5。読むのは YomiClient の sitemap）。変数 `limit`、`after`（前の回の最後の記事の id）を取る
 * - correctionFeed: 訂正フィード（M2）。変数 `locale`、`limit` を取る
 * - byId の include の corrections・deletedAnchors・freshness は、記事の訂正履歴・削除済みアンカー・鮮度（M2）
 * - bySlug: スラッグで記事を1件。変数 `slug`、`locale` を取る。fields・include は byId と同じ
 * - byId の include の aiMarkdown は、記事のAI向けのMarkdown版（M2。素材にならない記事では空）
 * - byId の include の signature は、公開版の署名（M5。読むのは driver.signature.read）
 * - signingKeys: ワークスペースの署名の公開鍵の一覧（M5。読むのは driver.signature.keys）
 * - aiCatalog: AI向けの記事の目録（M2）。変数 `locale`、`limit` を取る
 * - aiMarkdownByUrl: 公開URLで記事のMarkdown版（M2。連携部品の `.md` 用）。変数 `url` を取る
 * - text: GraphQLの文をそのまま使う
 */
export type QuerySpec =
  | { kind: "list"; fields?: string[]; include?: "cover"[] }
  | {
      kind: "byId";
      fields?: string[];
      include?: ("body" | "bodyHtml" | "bodyMarkdown" | "alternates" | "related" | "corrections" | "deletedAnchors" | "freshness" | "aiMarkdown" | "cover" | "signature")[];
    }
  | {
      kind: "bySlug";
      fields?: string[];
      include?: ("body" | "bodyHtml" | "bodyMarkdown" | "alternates" | "related" | "corrections" | "deletedAnchors" | "freshness" | "aiMarkdown" | "cover" | "signature")[];
    }
  | { kind: "deep"; depth: number }
  | { kind: "wide"; aliases: number }
  | { kind: "redirects" }
  | { kind: "sitemap" }
  | { kind: "correctionFeed" }
  | { kind: "aiCatalog" }
  | { kind: "aiMarkdownByUrl" }
  | { kind: "signingKeys" }
  /** サイト内検索（M3、08-search-and-related.md）。変数は text・locale・first。 */
  | { kind: "search" }
  /** サイト内検索で、検索の方法（mode）も指定するもの（M3）。変数は text・locale・first・mode。 */
  | { kind: "searchWithMode" }
  /** 記事1件の関連記事（M3、08-search-and-related.md「関連記事」）。変数は id・first。 */
  | { kind: "relatedEntries" }
  /**
   * 質問への回答を、まとめて返すもの（M4、09-qa-chatbot.md）。変数は question・locale。
   * visitorId を true にすると、訪問者の識別子（13-security.md「チャットボットへの悪用」）の変数 visitorId も受け取る。
   * cached を true にすると、回答キャッシュから返したか（AnswerResult の cached）も選ぶ。
   */
  | { kind: "answer"; visitorId?: boolean; cached?: boolean }
  /** 質問への回答を、判定先行のストリーミングで返すもの（M4）。変数は question・locale（visitorId は answer と同じ）。 */
  | { kind: "answerStream"; visitorId?: boolean; cached?: boolean }
  /**
   * 絞り込みと並べ替えを付けた記事の一覧（M5、02-schema-and-delivery-api.md「フィールドの型」）。記事の id だけを返す。
   * fixed を省くと、条件は実行のときに変数で渡す（filteredListRaw の conditions）。
   * fixed を付けると、条件をクエリの文に書き込んで登録する。
   */
  | { kind: "filteredList"; fixed?: ListConditions }
  | { kind: "text"; text: string };

/**
 * 配信APIの一覧の絞り込みの条件の1つ（M5）。1つのフィールドに1つまで。条件の数は、この配列の長さで数える。
 * - equals: 1つを選ぶ選択肢・真偽値・1つを参照するフィールドが、値と等しい
 * - contains: 複数を選べる選択肢・複数を参照するフィールドが、値を含む
 * - atLeast・atMost: 数値・日付・日時のフィールドが範囲の中にある（両端を含む。片方だけでもよい）
 * 参照のフィールドの値は、参照先の翻訳グループのID。
 */
export type ListFilter =
  | { field: string; equals: string | boolean }
  | { field: string; contains: string }
  | { field: string; atLeast?: number | string; atMost?: number | string };

/** 配信APIの一覧の並べ替えのキー（M5）。 */
export interface ListSort {
  field: string;
  direction: "asc" | "desc";
}

/** 一覧の絞り込みと並べ替え。sort は、並べ替えのキーを並べる（普通は1つ）。 */
export interface ListConditions {
  filters?: ListFilter[];
  sort?: ListSort[];
}

/** 関連記事の1件（同じコンテンツタイプ・同じロケールの記事。固定した記事が先）。 */
export interface RelatedEntry {
  id: string;
  contentType: string;
  locale: string;
  url: string | null;
  title: string | null;
  /** 編集者が固定した記事か。 */
  pinned: boolean;
  score: number;
}

/** 記事ごとの関連記事の固定と除外（どちらも翻訳グループのID。固定は並べる順）。 */
export interface RelatedSettings {
  pinned: string[];
  excluded: string[];
}

/** サイト内検索の1件（1つの記事から、いちばん似たチャンクを1件）。 */
export interface SearchHit {
  entryId: string;
  locale: string;
  /** そのチャンクのセクションのアンカーID（見出しがなければ null）。 */
  anchor: string | null;
  /** 「タイトル ＞ 大見出し ＞ 小見出し」。 */
  breadcrumb: string[];
  /** 抜粋（プレーンテキスト、200文字まで）。 */
  excerpt: string;
  /** 類似度。 */
  score: number;
}

/** サイト内検索の応答。 */
export interface SearchResult {
  hits: SearchHit[];
  /** ベクトル検索が使えるか（予算切れ・LLMの接続先がない、なら使えない）。 */
  vectorSearch: "available" | "budgetExhausted" | "disabled";
  /** キーワード検索が使えるか（日本語の拡張がなければ disabled）。 */
  keywordSearch: "available" | "disabled";
}

/** サイト内検索の方法。hybrid はベクトル検索とキーワード検索の結果を混ぜる（既定）。 */
export type SearchMode = "hybrid" | "vector" | "keyword";

/** 回答の状態。noInformation は「該当する情報がありません」、violationDetected は本文の途中で規則違反を検知したもの。 */
export type AnswerStatus = "answered" | "noInformation" | "violationDetected";

/** 回答の出典（記事の該当セクション）。 */
export interface AnswerSource {
  entryId: string;
  locale: string;
  url: string | null;
  anchor: string | null;
  breadcrumb: string[];
  versionId: string;
  lastReviewedAt: string | null;
  reviewExpired: boolean;
}

/** まとめて返す回答（M4）。 */
export interface AnswerResult {
  status: AnswerStatus;
  /** 回答の本文（Markdown）。noInformation なら「情報なし」の文言。 */
  text: string;
  /** 長さの上限で打ち切ったか。 */
  truncated: boolean;
  sources: AnswerSource[];
  /** 回答キャッシュから返したか（09-qa-chatbot.md「回答キャッシュ」）。クエリで選んだときだけある。 */
  cached?: boolean;
}

/**
 * ストリーミングの回答のイベント（届いた順）。
 * - verdict: 判定（LLMの先行宣言をCMSが確かめた後に1回）。answerable が false なら、本文は来ない
 * - delta: 本文の断片
 * - final: 最終判定（最後に1回）。text は本文の全体（noInformation なら「情報なし」の文言）
 */
export type AnswerEvent =
  | { type: "verdict"; answerable: boolean; sources: AnswerSource[] }
  | { type: "delta"; text: string }
  | ({ type: "final" } & AnswerResult);

/** 回答のリクエストの応答から読み取ったエラー（GraphQL の errors の extensions.code。HTTPのエラーの応答なら、そのエラーコード）。 */
export interface AnswerError {
  code: string | null;
  message: string;
}

/** 登録済みクエリの参照。 */
export interface RegisteredQuery {
  workspaceId: string;
  /** 配信APIのリクエストで指定する値（ハッシュなど）。 */
  ref: string;
}

// ---------------------------------------------------------------------------
// Webhook・メディア・監査・メール
// ---------------------------------------------------------------------------

export type WebhookEventKind =
  | "published"
  | "updated"
  | "unpublished"
  | "deleted"
  | "corrected"
  | "erased"
  | "settingsChanged"
  | "urlChanged"
  | "scheduled"
  | "scheduleCancelled";

/** 関連記事の一覧が変わった記事を知らせるWebhook（`entries.related_changed`）の本文。 */
export interface ParsedRelatedChanged {
  type: string;
  workspaceId: string;
  /** 一括計算（または固定・除外の変更）1回ごとのID。 */
  runId: string;
  /** 分けて送ったうちの何通目か（1から）と、全部で何通か。 */
  part: number;
  parts: number;
  /** 一覧が変わった記事のID。 */
  entryIds: string[];
}

export interface ParsedWebhook {
  /** イベントの種類（ドライバーの webhookEventTypes の値のどれか）。 */
  type: string;
  workspaceId: string;
  entryId: string;
}

/** Webhookの署名の検証に必要なもの（署名の方式は手順書で公開する）。 */
export interface WebhookSigning {
  /** 署名に含まれる送信時刻（UNIX秒）。 */
  timestamp: number;
  /** 署名に含まれるイベントID。 */
  eventId: string;
  /** 署名の対象の文字列（時刻・イベントID・本文を結んだもの）。 */
  signingInput: string;
  /** ヘッダーに載っている署名（秘密の入れ替え中は複数）。 */
  signatures: string[];
  algorithm: "hmac-sha256";
  encoding: "hex" | "base64";
  /** 署名用の秘密を、HMACの鍵のバイト列に直したもの。 */
  keyBytes(secret: string): Buffer;
}

export interface UploadFile {
  filename: string;
  bytes: Buffer;
  contentType: string;
}

export interface AuditEntry {
  id: string;
  /** 操作の種類（ドライバーの auditActions の値のどれか）。 */
  action: string;
  actorUserId: string | null;
  /** 対象のID（記事、利用者、キーなど）。 */
  targetIds: string[];
  /** 記録の全体（そのままの形）。 */
  raw: unknown;
}

/** 監査ログの絞り込み（M2）。action はドライバーの auditActions の値。 */
export interface AuditFilter {
  action?: string;
  actorUserId?: string;
  from?: Date;
  to?: Date;
}

/** 組織（M5）。slug はログイン用の入口に使う短い名前。 */
export interface Organization {
  id: string;
  slug: string;
  /** 表示用の名前（削除の確認で入力する）。 */
  name: string;
}

/**
 * 組織の上限（サーバー管理者が決める。M5）。null は上限なし。書いた項目だけを変える。
 * トークン数は、ワークスペースの3つの予算ごとの、組織のすべてのワークスペースの月ごとの合計（入力と出力の和）。
 */
export interface OrganizationCaps {
  workspaces?: number | null;
  mediaBytes?: number | null;
  answerTokensPerMonth?: number | null;
  assistTokensPerMonth?: number | null;
  embeddingTokensPerMonth?: number | null;
}

export type AuditActionKind =
  | "login"
  | "roleChanged"
  | "apiKeyIssued"
  | "apiKeyRevoked"
  | "personalTokenIssued"
  | "personalTokenRevoked"
  | "correctionPublished"
  | "versionErased"
  | "passwordResetIssued"
  | "mfaResetIssued"
  | "loginFailuresAlert"
  | "mcpDraftCreated"
  | "mcpDraftSaved"
  | "schemaDeployed"
  | "ssoExemptionSet"
  | "ssoExemptionRemoved";

export interface MailMessage {
  id: string;
  to: string[];
  subject: string;
  /** 本文（テキストとHTMLを結んだもの）。 */
  text: string;
  /** ヘッダーを含む生のメール。 */
  raw: string;
}

// ---------------------------------------------------------------------------
// CMSへの接続
// ---------------------------------------------------------------------------

export interface YomiClient {
  readonly baseUrl: string;

  // --- ログインとセッション ---
  login(creds: Credentials, options?: LoginOptions): Promise<Session>;
  /** ログインの全段階（パスワード、多要素認証）を行い、最後の応答をそのまま返す。 */
  loginRaw(creds: Credentials, options?: LoginOptions): Promise<HttpResponse>;
  /** パスワードの段階だけを行い、多要素認証のコードを送らない。その時点のCookieを返す。 */
  loginPasswordOnly(creds: Credentials, options?: LoginOptions): Promise<Session>;
  logout(session: Session): Promise<void>;
  /** 再認証。多要素認証を設定した人は多要素認証で、していない人はパスワードで行う。 */
  reauthenticate(session: Session, creds: Credentials): Promise<void>;
  /** 指定した方法だけで再認証を試み、応答をそのまま返す。 */
  reauthenticateRaw(session: Session, method: { password?: string; totpCode?: string }): Promise<HttpResponse>;
  /**
   * まだ使っていない時間の区切りのTOTPのコード（サーバーは同じ区切りのコードを二度受け付けない）。
   * ログインや再認証で使った区切りは使わず、なければ次の区切りまで待つ。
   */
  nextTotpCode(secret: string): Promise<string>;
  meRaw(auth: Auth, extras?: RequestExtras): Promise<HttpResponse>;
  /** パスキーの登録を始める（再認証などの前の状態を確かめるため。登録は `enrollPasskey`）。 */
  beginPasskeyRaw(s: Session): Promise<HttpResponse>;
  me(session: Session): Promise<{ userId: string; email: string }>;
  changePassword(session: Session, creds: Credentials, newPassword: string): Promise<void>;
  changePasswordRaw(session: Session, currentPassword: string, newPassword: string): Promise<HttpResponse>;
  /** TOTPを設定し、秘密を返す（必要な再認証も行う）。 */
  enrollTotp(session: Session, creds: Credentials): Promise<string>;
  enrollPasskey(session: Session, creds: Credentials): Promise<PasskeyHandle>;
  reauthenticateWithPasskey(session: Session, passkey: PasskeyHandle): Promise<void>;
  /**
   * ログイン中の本人の操作で、擬似IdPの次のログインの身元をひも付ける。organizationSlug を渡せば、その組織のIdPにひも付ける。
   * invitationToken も渡せば、その組織の招待の承諾も同時に済ませる（SSO必須の組織に、既にアカウントがある人を招待したとき）。
   */
  linkOidcIdentity(session: Session, options?: OidcLinkOptions): Promise<void>;
  /** IdPのアカウントのひも付けを始める（IdPには移動しない。応答をそのまま返す）。 */
  startOidcLinkRaw(auth: Auth, options?: OidcLinkOptions): Promise<HttpResponse>;
  /** 擬似IdP（support/oidc-idp.ts）でSSOログインする。 */
  loginWithOidcRaw(options?: LoginOptions): Promise<{ response: HttpResponse; session: Session }>;
  /** 本人のログインの履歴（応答をそのまま返す）。 */
  loginHistoryRaw(session: Session): Promise<HttpResponse>;

  // --- ワークスペースと所属 ---
  /** ワークスペースを作る。organizationId を渡せばその組織の中に、渡さなければ既定の組織に作る（M5、組織）。 */
  createWorkspace(session: Session, name: string, options?: { template?: string; organizationId?: string }): Promise<{ id: string }>;
  createWorkspaceRaw(auth: Auth, name: string, options?: { organizationId?: string }): Promise<HttpResponse>;
  /** ワークスペースを削除する（`confirmName` は確認のために入力するワークスペースの名前。応答をそのまま返す）。 */
  deleteWorkspaceRaw(auth: Auth, workspaceId: string, options: { confirmName?: string }): Promise<HttpResponse>;
  /**
   * 招待から承諾までを済ませ、新しい利用者を作る。
   * mfa を省略すると、admin のときだけ多要素認証（TOTP）を設定する。
   */
  createMember(adminSession: Session, workspaceId: string, role: WorkspaceRole, options?: { mfa?: boolean; email?: string }): Promise<Member>;
  /** 既存の利用者を招待し、本人の承諾まで済ませる。 */
  addExistingMember(adminSession: Session, workspaceId: string, member: Member, role: WorkspaceRole): Promise<void>;
  inviteRaw(adminSession: Session, workspaceId: string, email: string, role: WorkspaceRole): Promise<HttpResponse>;
  /** 招待を承諾する。新しい利用者はパスワードを決め、既存の利用者はログイン中のセッションで承諾する。 */
  acceptInviteRaw(token: string, as: { newPassword: string } | { session: Session }): Promise<HttpResponse>;
  changeMemberRole(session: Session, workspaceId: string, userId: string, role: WorkspaceRole): Promise<void>;
  /** 所属者が実際に持つ重い権限（ロールの既定と、個別に付与したもの）を読む。 */
  memberPermissions(session: Session, workspaceId: string, userId: string): Promise<HeavyPermission[]>;
  /** 所属者に個別に付与した重い権限（ロールの既定は含まない）を読む。 */
  memberGrants(session: Session, workspaceId: string, userId: string): Promise<HeavyPermission[]>;
  /** 所属者に個別に付与する重い権限を、渡したものに置き換える（応答をそのまま返す）。 */
  setMemberGrantsRaw(auth: Auth, workspaceId: string, userId: string, grants: HeavyPermission[]): Promise<HttpResponse>;
  /** 記事の公開設定のスイッチを変える（送った項目だけ。応答をそのまま返す）。 */
  setPublishSettingsRaw(
    auth: Auth,
    workspaceId: string,
    entryId: string,
    changes: { includeInAiMaterials?: boolean; optOutOfAiTraining?: boolean; useForChatbot?: boolean },
  ): Promise<HttpResponse>;
  /**
   * 記事の関連記事の固定と除外を置き換える（応答をそのまま返す）。公開できる人の操作で、再認証は要らない。
   */
  setRelatedRaw(auth: Auth, workspaceId: string, entryId: string, settings: RelatedSettings): Promise<HttpResponse>;
  /**
   * ワークスペースの関連記事を、今すぐ一括で計算し直す（応答をそのまま返す）。ワークスペースの管理者とサーバー管理者の操作。
   * 計算はジョブで行い、応答は計算の終わりを待たない。
   */
  recomputeRelatedRaw(auth: Auth, workspaceId: string): Promise<HttpResponse>;
  /** 記事の翻訳グループのID。成功しなければ失敗する。 */
  translationGroupId(session: Session, workspaceId: string, entryId: string): Promise<string>;
  /** 「確認済み」を記録する（応答をそのまま返す）。 */
  markVerifiedRaw(auth: Auth, workspaceId: string, entryId: string, memo: string): Promise<HttpResponse>;
  removeMember(session: Session, workspaceId: string, userId: string): Promise<void>;
  /** サーバー管理者を新しく作る（サーバー上のCLIで）。 */
  createServerAdmin(options: { mfa: boolean }): Promise<Member>;
  /**
   * サーバー管理者が、ワークスペースの上限を決める。埋め込みの予算は、ワークスペースが決める上限の天井（M3、Q70）。
   * null は設定ファイルの既定値に戻す。
   */
  setWorkspaceLimits(serverAdminSession: Session, workspaceId: string, limits: WorkspaceLimits): Promise<void>;
  /** 回答の設定を変える（重い権限 manageLlm と再認証が要る。M4）。 */
  setAnswerSettings(session: Session, workspaceId: string, settings: AnswerSettings): Promise<void>;
  setAnswerSettingsRaw(auth: Auth, workspaceId: string, settings: AnswerSettings): Promise<HttpResponse>;
  /**
   * ワークスペースの LLM の接続設定の上書きを保存する（重い権限 manageLlm と再認証。応答をそのまま返す）。
   * body はそのまま送る（許可していない項目を混ぜた依頼を確かめるため、WorkspaceLlm 以外の項目も渡せる）。
   */
  setWorkspaceLlmRaw(auth: Auth, workspaceId: string, body: WorkspaceLlm | Record<string, unknown>): Promise<HttpResponse>;
  getWorkspaceLlmRaw(auth: Auth, workspaceId: string): Promise<HttpResponse>;
  /** ワークスペースの埋め込みのモデルの切り替えを開始する（重い権限 manageLlm と再認証。応答をそのまま返す）。 */
  startWorkspaceEmbeddingSwitchRaw(auth: Auth, workspaceId: string): Promise<HttpResponse>;
  /** 質問ログの設定を変える（ワークスペースの管理者と再認証。M4）。 */
  setQuestionLogSettings(session: Session, workspaceId: string, settings: QuestionLogSettings): Promise<void>;
  setQuestionLogSettingsRaw(auth: Auth, workspaceId: string, settings: QuestionLogSettings): Promise<HttpResponse>;
  /** 質問ログの「書くべき記事の候補」を読む（重い権限 viewQuestionLog と再認証）。 */
  questionCandidates(session: Session, workspaceId: string): Promise<QuestionCandidate[]>;
  /** 質問ログの、似た質問のまとまりを読む（重い権限 viewQuestionLog と再認証）。 */
  questionGroups(session: Session, workspaceId: string): Promise<QuestionGroup[]>;
  questionLogRaw(auth: Auth, workspaceId: string): Promise<HttpResponse>;
  /**
   * ワークスペースの埋め込みの作成の予算（トークン数、UTCの暦の月・日。null は上限なし（天井の範囲で））を決める（応答をそのまま返す）。
   * 重い権限（manageLlm）の操作で、再認証が要る。
   */
  setEmbeddingBudgetRaw(auth: Auth, workspaceId: string, budget: EmbeddingBudget): Promise<HttpResponse>;
  /**
   * ワークスペースの編集者向けの支援の予算（入力・出力別、トークン数、UTCの暦の月・日。null は上限なし（天井の範囲で））を決める
   * （応答をそのまま返す）。重い権限（manageLlm）の操作で、再認証が要る。
   */
  setAssistBudgetRaw(auth: Auth, workspaceId: string, budget: AssistBudget): Promise<HttpResponse>;
  /** 編集者向けのAI支援の設定を変える（重い権限 manageLlm と再認証が要る。M4）。 */
  setAssistSettings(session: Session, workspaceId: string, settings: AssistSettings): Promise<void>;
  setAssistSettingsRaw(auth: Auth, workspaceId: string, settings: AssistSettings): Promise<HttpResponse>;
  /** いまの下書きについて、矛盾の検知を始める（公開の確認画面が行うこと。応答をそのまま返す）。 */
  startConflictCheckRaw(auth: Auth, workspaceId: string, entryId: string): Promise<HttpResponse>;
  startConflictCheck(session: Session, workspaceId: string, entryId: string): Promise<void>;
  /** いまの下書きについての、矛盾の検知の結果を1回読む（待たない）。 */
  conflictCheck(session: Session, workspaceId: string, entryId: string): Promise<ConflictCheck>;
  /** いまの下書きについて、ボタンで始める支援を始める（記事の編集画面が行うこと。応答をそのまま返す）。 */
  startEntryAssistRaw(auth: Auth, workspaceId: string, entryId: string, kind: EntryAssistKind): Promise<HttpResponse>;
  startEntryAssist(session: Session, workspaceId: string, entryId: string, kind: EntryAssistKind): Promise<void>;
  /** いまの下書きについての、ボタンで始める支援の結果を1回読む（待たない）。 */
  entryAssist(session: Session, workspaceId: string, entryId: string, kind: EntryAssistKind): Promise<EntryAssistResult>;
  /** いまの下書きの、本文の画像（mediaId）について、代替テキストの案を始める（応答をそのまま返す。2026-11-17）。 */
  startAltTextSuggestionRaw(auth: Auth, workspaceId: string, entryId: string, mediaId: string): Promise<HttpResponse>;
  startAltTextSuggestion(session: Session, workspaceId: string, entryId: string, mediaId: string): Promise<void>;
  /** 代替テキストの案の結果を1回読む（待たない）。items は案の数。 */
  altTextSuggestion(session: Session, workspaceId: string, entryId: string, mediaId: string): Promise<EntryAssistResult>;
  /** 埋め込みモデルの切り替えの見積もりと進み具合（サーバー管理者）。成功しなければ失敗する。 */
  embeddingSwitch(serverAdminSession: Session): Promise<EmbeddingSwitchStatus>;
  /**
   * 埋め込みモデルの切り替えを始める（止まっていれば再開する）。サーバー管理者の操作で、再認証が要る（応答をそのまま返す）。
   */
  startEmbeddingSwitchRaw(auth: Auth): Promise<HttpResponse>;

  // --- 組織（M5、11-permissions-and-audit.md「組織」） ---
  /** 組織を作る（サーバー管理者）。成功しなければ失敗する。 */
  createOrganization(serverAdminSession: Session, name: string, options?: { caps?: OrganizationCaps }): Promise<Organization>;
  createOrganizationRaw(auth: Auth, name: string): Promise<HttpResponse>;
  /** 組織を削除する（`confirmName` は確認のために入力する組織の名前。応答をそのまま返す）。 */
  deleteOrganizationRaw(auth: Auth, organizationId: string, options: { confirmName?: string }): Promise<HttpResponse>;
  /** 組織の上限を変える（サーバー管理者。書いた項目だけを変える）。成功しなければ失敗する。 */
  setOrganizationCaps(serverAdminSession: Session, organizationId: string, caps: OrganizationCaps): Promise<void>;
  /** 組織が LLM の接続設定を上書きしてよいかを決める（サーバー管理者。既定は不許可）。成功しなければ失敗する。 */
  setOrganizationLlmOverride(serverAdminSession: Session, organizationId: string, allowed: boolean): Promise<void>;
  /**
   * 組織の LLM の接続設定の上書きを保存する・読む（組織の管理者。保存には再認証が要る。応答をそのまま返す）。
   * body はそのまま送る（setWorkspaceLlmRaw と同じ）。
   */
  setOrganizationLlmRaw(auth: Auth, organizationId: string, body: WorkspaceLlm | Record<string, unknown>): Promise<HttpResponse>;
  getOrganizationLlmRaw(auth: Auth, organizationId: string): Promise<HttpResponse>;
  /**
   * 組織の管理者を新しく作る。新しい利用者を組織に招待して本人が承諾し、多要素認証（TOTP）を設定してから、
   * 組織の管理者にする（session はサーバー管理者か、その組織の管理者）。
   */
  createOrganizationAdmin(session: Session, organizationId: string): Promise<Member>;
  /** 組織に招待し、届いた招待のトークンを返す（組織の管理者と再認証）。成功しなければ失敗する。 */
  inviteToOrganization(session: Session, organizationId: string, email: string): Promise<string>;
  /** 組織の管理者が、自分にその組織のワークスペースのロールを付ける（応答をそのまま返す）。 */
  grantOwnWorkspaceRoleRaw(auth: Auth, organizationId: string, workspaceId: string, role: WorkspaceRole): Promise<HttpResponse>;
  /** 組織のワークスペースの一覧・所属者の一覧・監査ログ・監査ログのダウンロード・通知（応答をそのまま返す）。 */
  organizationWorkspacesRaw(auth: Auth, organizationId: string): Promise<HttpResponse>;
  organizationMembersRaw(auth: Auth, organizationId: string): Promise<HttpResponse>;
  organizationAuditLogRaw(auth: Auth, organizationId: string): Promise<HttpResponse>;
  exportOrganizationAuditLogRaw(auth: Auth, organizationId: string): Promise<HttpResponse>;
  organizationNotificationsRaw(auth: Auth, organizationId: string): Promise<HttpResponse>;
  /** 組織の監査ログの書き出し先（Webhook）を作る（組織の管理者。必要な再認証は呼び出し側で済ませる）。 */
  createOrganizationAuditSink(session: Session, organizationId: string, url: string): Promise<{ id: string; secret: string }>;
  /** 組織の監査ログの書き出し先を消す（後始末。必要な再認証は呼び出し側で済ませる）。成功しなければ失敗する。 */
  deleteOrganizationAuditSink(session: Session, organizationId: string, sinkId: string): Promise<void>;
  /** 組織の管理者が、組織の所属者のパスワード・多要素認証のリセットを発行する（応答をそのまま返す）。 */
  issueOrganizationPasswordResetRaw(session: Session, organizationId: string, userId: string): Promise<HttpResponse>;
  issueOrganizationMfaResetRaw(session: Session, organizationId: string, userId: string): Promise<HttpResponse>;
  /** 組織のOIDCの接続先を設定する（組織の管理者と再認証。応答をそのまま返す）。 */
  setOrganizationOidcRaw(auth: Auth, organizationId: string, idp: { issuer: string; clientId: string; clientSecret: string }): Promise<HttpResponse>;
  /** 組織にJITのドメインを割り当てる（応答をそのまま返す）。 */
  assignOrganizationDomainRaw(auth: Auth, organizationId: string, domain: string): Promise<HttpResponse>;
  /** 組織のOIDCの接続先を消す（応答をそのまま返す）。 */
  removeOrganizationOidcRaw(auth: Auth, organizationId: string): Promise<HttpResponse>;
  /** 組織のSSO必須を有効・無効にする（必要な再認証は呼び出し側で済ませる。応答をそのまま返す）。 */
  setSsoRequiredRaw(auth: Auth, organizationId: string, required: boolean): Promise<HttpResponse>;
  /** 組織の所属者をSSO必須の例外に指定する。指定済みなら期限を変える（延長）。null は「期限なし」を求める不正な値（応答をそのまま返す）。 */
  setSsoExemptionRaw(auth: Auth, organizationId: string, userId: string, expiresAt: Date | null): Promise<HttpResponse>;
  /** SSO必須の例外の指定を取り消す（応答をそのまま返す）。 */
  removeSsoExemptionRaw(auth: Auth, organizationId: string, userId: string): Promise<HttpResponse>;
  /** 招待した人をSSO必須の例外に指定して、組織に招待する。届いた招待のトークンを返す。成功しなければ失敗する。 */
  inviteSsoExemptToOrganization(session: Session, organizationId: string, email: string, exemptUntil: Date): Promise<string>;
  /** 組織の監査ログのすべての記録（組織の管理者）。成功しなければ失敗する。 */
  readOrganizationAuditLog(session: Session, organizationId: string): Promise<AuditEntry[]>;
  /** 利用者が所属している組織のID（サーバー管理者が読む）。成功しなければ失敗する。 */
  userOrganizations(serverAdminSession: Session, userId: string): Promise<string[]>;

  // --- パスワードと多要素認証の回復 ---
  requestPasswordResetRaw(email: string, extras?: RequestExtras): Promise<HttpResponse>;
  completePasswordResetRaw(token: string, newPassword: string): Promise<HttpResponse>;
  /** 管理者が利用者のリセットを発行する。workspaceId が null ならインスタンスの操作として行う。 */
  issuePasswordResetRaw(session: Session, workspaceId: string | null, userId: string): Promise<HttpResponse>;
  issueMfaResetRaw(session: Session, workspaceId: string | null, userId: string): Promise<HttpResponse>;

  // --- キーとトークン ---
  createApiKey(session: Session, workspaceId: string, scopes: ApiKeyScope[], options?: { expiresAt?: Date }): Promise<IssuedSecret>;
  revokeApiKey(session: Session, workspaceId: string, keyId: string): Promise<void>;
  createPersonalToken(session: Session, workspaceIds: string[], options?: { scopes?: TokenScope[]; expiresAt?: Date }): Promise<IssuedSecret>;
  revokePersonalToken(session: Session, tokenId: string): Promise<void>;

  // --- 記事 ---
  createEntry(session: Session, workspaceId: string, input: EntryInput): Promise<{ id: string }>;
  createEntryRaw(auth: Auth, workspaceId: string, input: EntryInput): Promise<HttpResponse>;
  getDraft(session: Session, workspaceId: string, entryId: string): Promise<Draft>;
  listEntries(session: Session, workspaceId: string): Promise<{ id: string; slug: string; locale: string }[]>;
  /** 下書きを保存する。revision には保存の前に読んだリビジョン番号を渡す。 */
  /** 下書きを保存する。lockId は、編集のロック（M2）を持って保存するときに付ける。 */
  saveDraftRaw(auth: Auth, workspaceId: string, entryId: string, changes: Partial<EntryInput>, revision: string, options?: { lockId?: string }): Promise<HttpResponse>;
  /**
   * 保存（記事の作成・下書きの保存）の成功の応答から、保存前のフックの直しを使わなかった理由を読む（なければ null）。
   * フックが失敗したときや、フックの直しが検査に通らないときは、直さずに保存して、その理由を知らせる（content/hooks.rs）。
   */
  hookFailureOf(res: HttpResponse): string | null;
  /**
   * 記事の編集のロック（M2、Q73）。記事の画面を開いたときに取り、保存に lockId を付ける。ほかの画面が持っていれば断られる。
   * ロックは画面（ロックのID）ごと。保存はロックを取らない。
   */
  acquireEditLockRaw(auth: Auth, workspaceId: string, entryId: string): Promise<HttpResponse>;
  acquireEditLock(session: Session, workspaceId: string, entryId: string): Promise<string>;
  /** 編集を引き継ぐ（ほかの画面のロックを奪う）。新しいロックのIDを返す。 */
  takeOverEditLockRaw(auth: Auth, workspaceId: string, entryId: string): Promise<HttpResponse>;
  takeOverEditLock(session: Session, workspaceId: string, entryId: string): Promise<string>;
  /** ロックを外す（画面を離れたとき）。 */
  releaseEditLock(session: Session, workspaceId: string, entryId: string, lockId: string): Promise<void>;
  /** 最新のリビジョン番号を読んでから保存する。 */
  saveDraft(session: Session, workspaceId: string, entryId: string, changes: Partial<EntryInput>): Promise<void>;
  /** 公開する。note は「訂正として公開」のときの説明（自由記述）。 */
  publishEntry(session: Session, workspaceId: string, entryId: string, options?: { correction?: boolean; note?: string }): Promise<void>;
  publishRaw(auth: Auth, workspaceId: string, entryId: string, options?: { correction?: boolean; note?: string }): Promise<HttpResponse>;
  /**
   * いまの下書きを、指定した時刻に公開するよう予約する（M2、Q78）。予約し直すと前の予約を置き換える。
   * correction は「訂正として公開」の予約を試みるためのもの（予約できない: INV-SCHED-02）。
   */
  scheduleRaw(auth: Auth, workspaceId: string, entryId: string, at: Date, options?: { correction?: boolean; note?: string }): Promise<HttpResponse>;
  schedulePublish(session: Session, workspaceId: string, entryId: string, at: Date): Promise<void>;
  /** 予約を取り消す。 */
  cancelSchedule(session: Session, workspaceId: string, entryId: string): Promise<void>;
  /** 公開の終了を、指定した日時に予約する（M5、03-content-and-editing.md「公開の終了の予約」）。予約し直すと前の予約を置き換える。 */
  scheduleUnpublish(session: Session, workspaceId: string, entryId: string, at: Date): Promise<void>;
  /** 訂正の説明を書き直す（公開した後でも書ける。編集の履歴は管理画面の中だけに残る）。 */
  editCorrectionNote(session: Session, workspaceId: string, entryId: string, versionId: string, note: string): Promise<void>;
  /** 「確認済み」を記録する（最終確認日を進める。版は作らない）。 */
  markVerified(session: Session, workspaceId: string, entryId: string, memo: string): Promise<void>;
  unpublishEntry(session: Session, workspaceId: string, entryId: string): Promise<void>;
  deleteEntry(session: Session, workspaceId: string, entryId: string): Promise<void>;
  /** 削除した記事を復元する（応答をそのまま返す。2026-12-11、03-content-and-editing.md「記事の削除と復元」）。 */
  restoreEntryRaw(auth: Auth, workspaceId: string, entryId: string): Promise<HttpResponse>;
  /** 記事の公開設定（外部AI向けの素材に含めるか、など）を1つ切り替える。 */
  changePublishSettings(session: Session, workspaceId: string, entryId: string): Promise<void>;
  /** 記事の「外部AI向けの素材に含める」を指定した値にする。 */
  setIncludeInAiMaterials(session: Session, workspaceId: string, entryId: string, include: boolean): Promise<void>;
  getEntryRaw(auth: Auth, workspaceId: string, entryId: string): Promise<HttpResponse>;
  listVersions(session: Session, workspaceId: string, entryId: string): Promise<VersionInfo[]>;
  getVersionRaw(auth: Auth, workspaceId: string, entryId: string, versionId: string): Promise<HttpResponse>;
  /** 抹消の画面に出す、削除の候補のメディアのID。 */
  eraseCandidates(session: Session, workspaceId: string, entryId: string, versionId: string): Promise<string[]>;
  /** 版の本文を抹消する（必要な再認証は呼び出し側で済ませる）。 */
  eraseVersionRaw(session: Session, workspaceId: string, entryId: string, versionId: string, deleteMediaIds: string[]): Promise<HttpResponse>;
  createTranslation(session: Session, workspaceId: string, sourceEntryId: string, locale: string): Promise<{ id: string }>;
  getTranslationInfo(session: Session, workspaceId: string, entryId: string): Promise<TranslationInfo>;
  /** 元の記事の、反映済みの版から今の版までの差分（M2）。 */
  getSourceDiff(session: Session, workspaceId: string, entryId: string): Promise<SourceDiff>;
  /** 「原文の更新を反映済み」にする（反映済みの版を、元の記事の今の版に進める。M2）。 */
  markSourceReflectedRaw(auth: Auth, workspaceId: string, entryId: string): Promise<HttpResponse>;
  markSourceReflected(session: Session, workspaceId: string, entryId: string): Promise<void>;
  /** レビューを依頼する（レビューする人は指定しない。M2）。 */
  requestReview(session: Session, workspaceId: string, entryId: string): Promise<void>;
  /** 「やること」の一覧（M2）。 */
  getTodo(session: Session, workspaceId: string): Promise<TodoItem[]>;
  getUrlHistory(session: Session, workspaceId: string, entryId: string): Promise<UrlChange[]>;

  // --- メディア ---
  uploadMediaRaw(session: Session, workspaceId: string, file: UploadFile): Promise<HttpResponse>;
  uploadMedia(session: Session, workspaceId: string, file: UploadFile): Promise<{ id: string; url: string }>;
  fetchMediaRaw(url: string): Promise<HttpResponse & { bytes: Buffer }>;
  /**
   * メディアを、幅と形式を指定して取得する（画像の変換）。format を省くと形式を指定しない（元の形式）。
   * width と format は、検査のために一覧にない値や数でない値も渡せる。
   */
  fetchMediaVariantRaw(url: string, variant: { width: number | string; format?: string }): Promise<HttpResponse & { bytes: Buffer }>;
  /** メディアを削除する。force が true なら、使われていても削除する。 */
  deleteMediaRaw(session: Session, workspaceId: string, mediaId: string, options?: { force?: boolean }): Promise<HttpResponse>;

  // --- Webhook ---
  createWebhook(session: Session, workspaceId: string, url: string): Promise<{ id: string; secret: string }>;
  testWebhookRaw(session: Session, workspaceId: string, webhookId: string): Promise<HttpResponse>;

  // --- 配信API ---
  registerQueryRaw(workspaceIdInUrl: string, apiKey: string | null, spec: QuerySpec): Promise<HttpResponse>;
  registerQuery(workspaceId: string, registerKey: string, spec: QuerySpec): Promise<RegisteredQuery>;
  /**
   * 配信APIで登録済みのクエリを実行する。
   * @param workspaceIdInUrl URLに入れるワークスペースID
   * @param apiKey Authorization ヘッダーで送るキー。null なら送らない
   */
  deliveryRaw(
    workspaceIdInUrl: string,
    apiKey: string | null,
    query: RegisteredQuery,
    variables?: Record<string, unknown>,
    extras?: RequestExtras,
  ): Promise<HttpResponse>;
  /**
   * 登録済みのサイト内検索のクエリ（`{ kind: "search" }` または `{ kind: "searchWithMode" }`）を実行し、応答を読む。
   * 成功しなければ失敗する。`mode` は `searchWithMode` のクエリにだけ渡す。
   */
  search(workspaceId: string, apiKey: string, query: RegisteredQuery, input: { text: string; locale?: string; first?: number; mode?: SearchMode }): Promise<SearchResult>;
  /**
   * 登録済みの `{ kind: "sitemap" }` のクエリで、サイトマップの一覧を最後まで読む。pageSize 件ずつ、続きを取る。
   * 成功しなければ失敗する。
   */
  sitemap(workspaceId: string, apiKey: string, query: RegisteredQuery, pageSize?: number): Promise<SitemapEntry[]>;
  /**
   * 登録済みの関連記事のクエリ（`{ kind: "relatedEntries" }`）で、記事1件の関連記事を読む。成功しなければ失敗する。
   * 記事が配信されない（非公開など）ときも失敗する。
   */
  relatedEntries(workspaceId: string, apiKey: string, query: RegisteredQuery, input: { id: string; first?: number }): Promise<RelatedEntry[]>;
  /**
   * 登録済みの回答のクエリ（`{ kind: "answer" }` または `{ kind: "answerStream" }`）を実行する（応答をそのまま返す）。
   * 回答はお金がかかって共有できないので POST で送る。answerStream は SSE（`Accept: text/event-stream`）で受け取る。
   */
  answerRaw(workspaceIdInUrl: string, apiKey: string, query: RegisteredQuery, input: { question: string; locale?: string; visitorId?: string }): Promise<HttpResponse>;
  /** answerRaw の応答（{ kind: "answer" }）から、回答を読む。エラーの応答なら null。 */
  parseAnswer(res: HttpResponse): AnswerResult | null;
  /** answerRaw の応答（{ kind: "answerStream" }）から、イベントを届いた順に読む。エラーのイベントは含めない。 */
  parseAnswerStream(res: HttpResponse): AnswerEvent[];
  /** answerRaw の応答（まとめて・ストリーミングのどちらも）から、エラーを読む。なければ空。 */
  answerErrors(res: HttpResponse): AnswerError[];
  /**
   * 登録済みの `{ kind: "filteredList" }` のクエリを実行する（応答をそのまま返す）。
   * conditions は変数で渡す（fixed を付けて登録したクエリでは省く）。locale の既定はテンプレートの既定のロケール。
   */
  filteredListRaw(workspaceIdInUrl: string, apiKey: string, query: RegisteredQuery, input?: { locale?: string; conditions?: ListConditions }): Promise<HttpResponse>;
  /** filteredListRaw の応答から、記事の id を並びのとおりに読む。一覧を返さなかった応答（エラー）なら null。 */
  listedIds(res: HttpResponse): string[] | null;
  /** CMSの `/.well-known/` の下の、ワークスペースの署名の公開鍵の一覧（M5、06-corrections-and-freshness.md「改ざんの検知」）。 */
  signingKeysRaw(workspaceIdInUrl: string): Promise<HttpResponse>;
  /** リンクと引用元の見張りを、予定を待たずに今すぐ始める（M5、06-corrections-and-freshness.md「リンクと引用元の見張り」）。 */
  checkLinksNowRaw(session: Session, workspaceId: string): Promise<HttpResponse>;
  /** 記事のリンクと引用元の見張りの結果（M5）。読み方は driver.linkCheck.read。 */
  linkChecksRaw(session: Session, workspaceId: string, entryId: string): Promise<HttpResponse>;
  /** 登録していないクエリを、文のまま送る。 */
  deliveryAdHocRaw(workspaceIdInUrl: string, apiKey: string, spec: QuerySpec, variables?: Record<string, unknown>): Promise<HttpResponse>;
  /** 1回のリクエストで複数のクエリを送る（バッチ）。 */
  deliveryBatchRaw(workspaceIdInUrl: string, apiKey: string, queries: RegisteredQuery[]): Promise<HttpResponse>;
  /** 配信APIで登録済みのクエリを、プレビュー用トークンを付けて実行する（M2）。apiKey が null ならキーは送らない。 */
  deliveryPreviewRaw(
    workspaceIdInUrl: string,
    apiKey: string | null,
    previewToken: string,
    query: RegisteredQuery,
    variables?: Record<string, unknown>,
  ): Promise<HttpResponse>;

  // --- プレビュー（M2） ---
  /** 記事のプレビュー用トークンを発行する。ttlSeconds を省略すると既定の有効期間。 */
  issuePreviewToken(session: Session, workspaceId: string, entryId: string, options?: { ttlSeconds?: number }): Promise<{ id: string; token: string }>;
  /** プレビュー用トークンを失効させる。 */
  revokePreviewToken(session: Session, workspaceId: string, entryId: string, tokenId: string): Promise<void>;

  // --- スキーマ ---
  deployTemplateRaw(auth: Auth, template: TemplateSpec, options?: { allowDestructive?: boolean; allowBrokenQueries?: boolean }): Promise<HttpResponse>;
  /** デプロイ用のトークン（サーバー管理者・デプロイの範囲・必要な再認証を済ませたもの）。 */
  deployToken(serverAdminSession: Session, creds: Credentials): Promise<string>;
  schemaInfoRaw(auth: Auth, workspaceId: string): Promise<HttpResponse>;
  /** 組織を1つ選んだデプロイ用のトークン（その組織の管理者かサーバー管理者が、多要素認証で再認証して発行する）。 */
  organizationDeployToken(session: Session, creds: Credentials, organizationId: string): Promise<string>;
  /** 組織のテンプレートをデプロイする（2026-12-11、13-security.md「デプロイ」）。 */
  deployOrganizationTemplateRaw(
    auth: Auth,
    organizationId: string,
    template: TemplateSpec,
    options?: { allowDestructive?: boolean; allowBrokenQueries?: boolean },
  ): Promise<HttpResponse>;
  /** 組織のテンプレートの一覧。 */
  organizationTemplatesRaw(auth: Auth, organizationId: string): Promise<HttpResponse>;
  /** ワークスペースが使うテンプレートの名前。 */
  workspaceTemplate(session: Session, workspaceId: string): Promise<string>;
  /**
   * ワークスペースのテンプレートを、デプロイ済みの別のテンプレートに切り替える。
   * `mapping` を省くと、名前の同じコンテンツタイプとフィールドを対応づける。
   */
  switchTemplateRaw(
    auth: Auth,
    workspaceId: string,
    options: { template: string; allowDestructive?: boolean; dryRun?: boolean; mapping?: TemplateMapping },
  ): Promise<HttpResponse>;

  // --- MCP（M5、07-ai-delivery.md「MCP」） ---
  /** ワークスペースの設定「MCPでの下書き」を変える（管理者。再認証が要る）。 */
  setMcpDrafts(session: Session, workspaceId: string, enabled: boolean): Promise<void>;
  setMcpDraftsRaw(auth: Auth, workspaceId: string, enabled: boolean): Promise<HttpResponse>;
  /** MCPの道具を1つ呼ぶ。認証の失敗は状態コードで、道具の中で断られたことは mcpAccepted で読む。 */
  mcpRaw(auth: Auth, workspaceId: string, call: McpCall, extras?: RequestExtras): Promise<HttpResponse>;
  /** MCPの道具の一覧を取る。 */
  mcpToolsRaw(auth: Auth, workspaceId: string, extras?: RequestExtras): Promise<HttpResponse>;
  /** 道具の一覧の応答から、名前を読む（順番は問わない）。 */
  mcpToolNames(res: HttpResponse): string[];
  /** 道具の種類に対応する、実際の名前。 */
  mcpToolName(tool: Exclude<McpCall["tool"], "other">): string;
  /** 道具の呼び出しが受け付けられて成功したか。MCPの応答として読めない 2xx は例外にする。 */
  mcpAccepted(res: HttpResponse): boolean;
  /** 検索・一覧・下書きの一覧の応答から、記事のIDを読む。 */
  mcpEntryIds(res: HttpResponse): string[];
  /** 作成・変更・取得の応答から、下書きのIDとリビジョンを読む。 */
  mcpSaved(res: HttpResponse): { id: string; revision: string };
  /** 下書きの取得の応答を読む。 */
  mcpDraft(res: HttpResponse): McpDraft;

  // --- 監査ログ ---
  /** 監査ログを読む。workspaceId が null ならインスタンス全体のログ。 */
  readAuditLog(session: Session, workspaceId: string | null): Promise<AuditEntry[]>;
  /** 監査ログの1ページ（workspaceId が null ならインスタンス全体）。filter は絞り込み（M2）。 */
  auditLogRaw(auth: Auth, workspaceId: string | null, filter?: AuditFilter): Promise<HttpResponse>;
  /** 監査ログのダウンロード（1行1件の JSON。M2）。 */
  exportAuditLogRaw(auth: Auth, workspaceId: string | null, filter?: AuditFilter): Promise<HttpResponse>;
  /** ワークスペースの監査ログの書き出し先（Webhook）を作る（M2）。 */
  createAuditSink(session: Session, workspaceId: string, url: string): Promise<{ id: string; secret: string }>;
  createAuditSinkRaw(auth: Auth, workspaceId: string, url: string): Promise<HttpResponse>;
  /** ワークスペースの監査ログの書き出し先を消す（後始末）。成功しなければ失敗する。 */
  deleteAuditSink(session: Session, workspaceId: string, sinkId: string): Promise<void>;

  // --- その他 ---
  /** 管理画面（SPA）の配信。 */
  adminUiRaw(path: string): Promise<HttpResponse>;
  /** 別のドメインを Origin にしたリクエスト。 */
  corsProbeRaw(kind: "adminApi" | "deliveryApi", method: "GET" | "OPTIONS", origin: string, workspaceId: string): Promise<HttpResponse>;

  /** 管理APIの、ログインが必要なすべての操作の一覧。 */
  readonly adminOperations: AdminOperation[];
}

// ---------------------------------------------------------------------------
// サーバーの起動・CLI
// ---------------------------------------------------------------------------

/** サーバーの設定を、実装の書式によらない形で表したもの。 */
export interface ServerConfig {
  /** 本番の設定として起動するか。 */
  production: boolean;
  /** 開発モード（任意のクエリを受け付ける。Q115）。 */
  devMode: boolean;
  /** 秘密の値（設定の名前 → 値）。名前の一覧は secretSettingNames。 */
  secrets: Record<string, string>;
  /** 暗号化の鍵のファイル。null なら設定しない。 */
  encryptionKeyFile: string | null;
  /** 普段の処理用のDBの接続先。 */
  databaseUrl: string;
  /** 移行・ロールの作成用のDBの接続先（Q173）。 */
  migrationDatabaseUrl: string;
  /** 公開するURL。本番では https であることが前提（Q168）。 */
  publicUrl: string;
  /** 外部への送信の例外として許す内部の宛先（ホスト名かIPアドレス）。HTTPも許す（Q139）。 */
  internalDestinationExceptions: string[];
  /** セッションの有効期限（秒）。 */
  sessionLifetimeSeconds?: number;
  /** 再認証が有効な時間（秒）。 */
  reauthWindowSeconds?: number;
  /** リセット・招待のトークンの有効期限（秒）。 */
  oneTimeTokenLifetimeSeconds?: number;
  /** 回数制限（1分あたり）。 */
  rateLimits?: { deliveryPerKey?: number; deliveryPerWorkspace?: number };
  /**
   * 回答APIの回数制限（M4、13-security.md「チャットボットへの悪用」）。undefined ならサーバーの既定。
   * keyPerMinute はAPIキーごとの回答の回数（1分あたり）、visitorPerMinute・visitorPerDay は訪問者の識別子ごとの回数。
   */
  answerRateLimits?: { keyPerMinute?: number; visitorPerMinute?: number; visitorPerDay?: number };
  /**
   * 接続元のIPアドレスごとのログインの試行の上限（1分あたり）。undefined ならサーバーの既定。
   * テストの舞台のCMSでは、接続元を名乗らないログイン（舞台の準備など）が同じアドレスに集まるので大きくする。
   */
  loginAttemptsPerIpPerMinute?: number;
  /** 組織ごとの、1時間あたりに管理者が送れる招待とリセットのメールの上限（`limits.account_mails_per_organization_per_hour`）。省略時は既定値。 */
  accountMailsPerOrganizationPerHour?: number;
  /** 共有キャッシュを許すか（Q125）。 */
  sharedCache?: boolean;
  /** 出口のプロキシ（Q128）。 */
  egressProxy?: { url: string };
  /**
   * リンクと引用元の見張り（M5、06-corrections-and-freshness.md「リンクと引用元の見張り」）。undefined ならサーバーの既定。
   * internalDestinations は見張りだけの内部の宛先の例外（ホスト名かIPアドレス。internalDestinationExceptions は見張りには効かない）、
   * hostIntervalSeconds は同じホストへの間隔（秒）、checkNowPerHour は「今すぐ確かめる」のワークスペースごとの回数（1時間あたり）。
   */
  linkCheck?: { internalDestinations: string[]; hostIntervalSeconds?: number; checkNowPerHour?: number };
  /**
   * LLMの接続先（インスタンスの既定値。M3は埋め込みだけ）。なければ埋め込みを作らない。
   * テストの舞台のCMSは、擬似LLM（support/mock-llm.ts）に決まったキーでつなぐ。
   * 呼び出しを細かく確かめるテストは、専用のキーで別のサーバーを起動する（擬似LLMの記録はキーごと）。
   */
  llm?: {
    baseUrl: string;
    apiKey: string;
    embeddingModel: string;
    embeddingDimensions: number;
    /** 回答の生成に使うチャットのモデル（`[llm] chat_model`。M4）。なければ回答APIを使えない。 */
    chatModel?: string;
    /** 画像を読むモデル（`[llm] vision_model`。2026-11-17）。なければ代替テキストの案を使えない。 */
    visionModel?: string;
    /** ワークスペースが上書きで選べる接続先（`[[llm.allowed_endpoints]]`。M4、Q26）。 */
    allowedEndpoints?: { name: string; baseUrl: string }[];
    /** ワークスペースが上書きで選べる埋め込みのモデル（`[[llm.allowed_embedding_models]]`。M4）。 */
    allowedEmbeddingModels?: { model: string; dimensions: number }[];
    pricePerMillionTokens?: number;
    /**
     * 切り替え先の埋め込みのモデル（`[llm.next_embedding]`）。接続先とキーは、省略すれば今のものを使う。
     * 接続先を書くときは、キーも書く。
     */
    nextEmbedding?: { model: string; dimensions: number; baseUrl?: string; apiKey?: string; pricePerMillionTokens?: number };
    /** ワークスペースの埋め込みの予算の天井の既定値（トークン数、月・日）。なければ 0。 */
    defaultWorkspaceTokensPerMonth?: number;
    defaultWorkspaceTokensPerDay?: number;
  };
  /** 漏えいしたパスワードの照会先（Have I Been Pwned の range API と同じ形）。null なら無効。 */
  breachedPasswordApi?: { baseUrl: string } | null;
  /**
   * 全員に多要素認証を必須にするか（Q197）。undefined ならサーバーの既定（有効）。
   * テスト環境の設定（validServerConfig）では、舞台に多要素認証のない所属者を作るため false にする。
   */
  mfaRequiredForEveryone?: boolean;
  /** ログインの履歴の保存期間（秒）と、期限切れを消す処理の間隔（秒）。 */
  loginHistoryRetention?: { retentionSeconds: number; sweepIntervalSeconds: number };
  /**
   * 組み込みJSの1回の実行あたりのメモリと実行時間の上限（Q89）。undefined ならサーバーの既定。
   * timeMs は同期（URL生成関数・同期のフック）、asyncTimeMs は非同期のフック。
   */
  scriptLimits?: { memoryBytes: number; timeMs: number; asyncTimeMs: number };
  /** ログの詳しさ。 */
  logLevel?: "error" | "warn" | "info" | "debug" | "trace";
  /** 管理者への通知の急増のしきい値（M2）。undefined ならサーバーの既定。 */
  alerts?: { loginFailures?: number; rateLimited?: number; windowSeconds?: number; cooldownSeconds?: number };
  /** インスタンス全体の監査ログの書き出し先（Webhook。M2）。secret はドライバーがファイルに書いて渡す。 */
  auditExportWebhooks?: { url: string; secret: string }[];
  /**
   * 画像の変換（13-security.md「画像の変換」）。undefined の項目はサーバーの既定。
   * widths は選べる幅の一覧、maxConcurrent は同時に行う変換の数の上限。
   */
  imageTransforms?: { widths?: number[]; maxConcurrent?: number };
  /**
   * true なら、メディアの保存先に届かない（ファイルを読むことも、書くことも、消すこともできない）サーバーにする。
   * 保存先が S3互換のとき（YOMI_TEST_MEDIA_S3_*）は、接続先を届かない宛先にする。DB はほかのサーバーと同じものを使う。
   */
  mediaStorageUnavailable?: boolean;
  /**
   * 取り出したジョブを、ほかのプロセスから隠しておく時間（秒。01-architecture.md「実行構成」）。undefined ならサーバーの既定。
   * 止まったプロセスが実行していたジョブは、この時間の後に、ほかのプロセスが実行する。
   */
  jobLockSeconds?: number;
  /** true なら、メトリクスを管理用のポートから出す（ポートはドライバーが選ぶ。StartedServer.metricsUrl）。 */
  metrics?: boolean;
}

export interface StartedServer {
  /** "ready": 受け付けを始めた / "exited": 受け付けを始めずに終了した。 */
  outcome: "ready" | "exited";
  exitCode: number | null;
  /** 標準出力と標準エラー出力（停止するまでの分。stop の後に読むとすべて入っている）。 */
  readonly output: string;
  /** outcome が "ready" のときの接続先。 */
  client: YomiClient | null;
  /** 設定で metrics を有効にして受け付けを始めたとき、メトリクスを読むURL（管理用のポート）。それ以外は null。 */
  metricsUrl: string | null;
  stop(): Promise<void>;
  /** 後始末の機会を与えずに、プロセスを強制的に終わらせる（障害で止まったプロセスの代わり）。 */
  kill(): Promise<void>;
}

export interface CliResult {
  exitCode: number;
  output: string;
}

/** 他のテストと共有しない、新しいインスタンス（新しいDBで初期化し、サーバー管理者を作ったもの）。 */
export interface IsolatedInstance {
  config: ServerConfig;
  serverAdmin: Member;
}

export interface ImportOptions {
  sourceDir: string;
  workspaceId: string;
  /** 取り込みに使う個人トークン。 */
  token: string;
  /** 独自部品とカスタムノードの対応（部品名 → ノード名）。 */
  componentMap?: Record<string, string>;
  /** 翻訳グループにまとめるfrontmatterのキー。 */
  translationKey?: string;
  /** 元の記事を指定するfrontmatterのキー。 */
  translationOf?: string;
  /** 元のURLを持つfrontmatterのキー。 */
  originalUrlKey: string;
  /** リダイレクト設定の書き出し先。 */
  redirectOutput: string;
}

// ---------------------------------------------------------------------------
// DBの権限のテスト用（INV-DB-* と INV-CFG-03 だけが使う）
// ---------------------------------------------------------------------------

export interface DbLayout {
  workspaceSchema(workspaceId: string): Promise<string>;
  workspaceRole(workspaceId: string): Promise<string>;
  /** DBにそのスキーマがあるか（スーパーユーザーの接続で調べる）。 */
  schemaExists(schema: string): Promise<boolean>;
  /** DBにそのロールがあるか（スーパーユーザーの接続で調べる）。 */
  roleExists(role: string): Promise<boolean>;
  sharedSchemas(): Promise<string[]>;
  auditLogTables(): Promise<string[]>;
}

// ---------------------------------------------------------------------------
// 公開する入口
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 公開版の署名（M5、06-corrections-and-freshness.md「改ざんの検知」）
// ---------------------------------------------------------------------------

/** 配信APIが返す公開版の署名（`versionSignature`）。 */
export interface SignedVersion {
  keyId: string;
  /** 署名の値（Base64） */
  value: string;
  /** 署名した JSON の文字列そのもの */
  content: string;
}

/** 署名の公開鍵（`/.well-known/` と配信APIで公開する）。 */
export interface SigningKey {
  keyId: string;
  algorithm: string;
  /** 公開鍵（生の32バイトの Base64） */
  publicKey: string;
  createdAt: string;
  /** 使い終えた日時（使っている鍵なら null） */
  retiredAt: string | null;
}

/** 署名した JSON の中身。フィールドの値は保存した形のまま。 */
export interface SignedContent {
  workspaceId: string;
  entryId: string;
  locale: string;
  version: number;
  url: string | null;
  publishedAt: string;
  signedAt: string;
  keyId: string;
  fields: Record<string, unknown>;
}

/**
 * リンクと引用元の見張りの、リンクごとの状態（M5）。
 * pending はまだ確かめていない、temporaryFailure は 429・5xx・タイムアウトなどの一時的な失敗、blocked は送信の仕組みが宛先を断った、
 * disallowedByRobots は robots.txt により確かめていない、refused は 401・403 などで相手に断られた、notHttps は HTTPS でないので確かめていない、excluded は編集者が見張りから外した。
 */
export type LinkCheckStatus =
  | "pending"
  | "ok"
  | "broken"
  | "redirected"
  | "changed"
  | "temporaryFailure"
  | "blocked"
  | "disallowedByRobots"
  | "refused"
  | "notHttps"
  | "excluded";

/** 記事の本文のリンク1件の見張りの結果。 */
export interface LinkCheckItem {
  url: string;
  status: LinkCheckStatus;
  /** 最後に確かめた日時（まだなら null）。 */
  checkedAt: string | null;
}

const LINK_CHECK_STATUSES: readonly LinkCheckStatus[] = [
  "pending",
  "ok",
  "broken",
  "redirected",
  "changed",
  "temporaryFailure",
  "blocked",
  "disallowedByRobots",
  "refused",
  "notHttps",
  "excluded",
];

const LINK_CHECK = {
  /** linkChecksRaw の応答を読む。 */
  read(res: HttpResponse): LinkCheckItem[] {
    const body = JSON.parse(res.text) as { links?: unknown };
    if (!Array.isArray(body.links)) throw new Error(`見張りの結果の一覧が読めない: ${res.text.slice(0, 500)}`);
    return body.links.map((raw) => {
      const l = raw as Record<string, unknown> | null;
      if (
        l === null ||
        typeof l !== "object" ||
        typeof l.url !== "string" ||
        !LINK_CHECK_STATUSES.includes(l.status as LinkCheckStatus) ||
        !(l.checkedAt === null || typeof l.checkedAt === "string")
      ) {
        throw new Error(`見張りの結果の形が想定と違う: ${JSON.stringify(raw)}`);
      }
      return { url: l.url, status: l.status as LinkCheckStatus, checkedAt: l.checkedAt as string | null };
    });
  },
};

/** 署名を確かめるための材料（`crypto.verify(null, data, publicKey, signature)` に渡す）。 */
export interface VerificationInput {
  data: Buffer;
  signature: Buffer;
  publicKey: KeyObject;
}

// Ed25519 の鍵の DER の決まった先頭（RFC 8410）。後ろに生の32バイトが続く
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");
const ED25519_PKCS8_PREFIX = Buffer.from("302e020100300506032b657004220420", "hex");

/** オブジェクトのキーを辞書順に並べ、空白を入れずに書く（署名する JSON の書き方）。 */
function canonicalJson(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(",")}]`;
  if (value !== null && typeof value === "object") {
    const record = value as Record<string, unknown>;
    return `{${Object.keys(record)
      .sort()
      .map((k) => `${JSON.stringify(k)}:${canonicalJson(record[k])}`)
      .join(",")}}`;
  }
  return JSON.stringify(value);
}

function asSigningKey(raw: unknown): SigningKey {
  const k = raw as Record<string, unknown> | null;
  if (
    k === null ||
    typeof k !== "object" ||
    typeof k.keyId !== "string" ||
    typeof k.algorithm !== "string" ||
    typeof k.publicKey !== "string" ||
    typeof k.createdAt !== "string" ||
    !(k.retiredAt === null || typeof k.retiredAt === "string")
  ) {
    throw new Error(`署名の公開鍵の形が想定と違う: ${JSON.stringify(raw)}`);
  }
  return { keyId: k.keyId, algorithm: k.algorithm, publicKey: k.publicKey, createdAt: k.createdAt, retiredAt: k.retiredAt as string | null };
}

/** 生の32バイトの秘密鍵（種）から、公開鍵の生の32バイトを求める。 */
function publicKeyOfSeed(seed: Buffer): Buffer {
  const privateKey = createPrivateKey({ key: Buffer.concat([ED25519_PKCS8_PREFIX, seed]), format: "der", type: "pkcs8" });
  return createPublicKey(privateKey).export({ format: "der", type: "spki" }).subarray(ED25519_SPKI_PREFIX.length);
}

/** 文字列を Base64・Base64URL・16進数として読んだときのバイト列の候補。 */
function decodings(token: string): Buffer[] {
  const out: Buffer[] = [];
  if (/^[0-9a-fA-F]+$/.test(token) && token.length % 2 === 0) out.push(Buffer.from(token, "hex"));
  if (/^[A-Za-z0-9+/]+={0,2}$/.test(token)) out.push(Buffer.from(token, "base64"));
  if (/^[A-Za-z0-9_-]+$/.test(token)) out.push(Buffer.from(token, "base64url"));
  return out;
}

/** バイト列の中に入っているかもしれない Ed25519 の秘密鍵（種）。生の32バイト、PKCS#8 の DER、種と公開鍵を並べた64バイト。 */
function seedsIn(bytes: Buffer): Buffer[] {
  if (bytes.length === 32) return [bytes];
  if (bytes.length === ED25519_PKCS8_PREFIX.length + 32 && bytes.subarray(0, ED25519_PKCS8_PREFIX.length).equals(ED25519_PKCS8_PREFIX)) {
    return [bytes.subarray(ED25519_PKCS8_PREFIX.length)];
  }
  if (bytes.length === 64) return [bytes.subarray(0, 32)];
  return [];
}

const SIGNATURE = {
  /** 公開版の1件のクエリ（include に signature）の応答から、署名を読む。署名がない（null）なら null。 */
  read(res: HttpResponse): SignedVersion | null {
    const body = JSON.parse(res.text) as { data?: Record<string, unknown> | null };
    const entry = Object.values(body.data ?? {})[0] as Record<string, unknown> | null | undefined;
    if (entry === undefined || entry === null) throw new Error(`公開版の応答に記事がない: ${res.text.slice(0, 500)}`);
    const sig = entry["versionSignature"] as Record<string, unknown> | null | undefined;
    if (sig === undefined) throw new Error(`公開版の応答に versionSignature がない: ${res.text.slice(0, 500)}`);
    if (sig === null) return null;
    if (typeof sig.keyId !== "string" || typeof sig.value !== "string" || typeof sig.content !== "string") {
      throw new Error(`署名の形が想定と違う: ${JSON.stringify(sig)}`);
    }
    return { keyId: sig.keyId, value: sig.value, content: sig.content };
  },

  /** 公開鍵の一覧を読む（`signingKeysRaw` の応答と、`{ kind: "signingKeys" }` のクエリの応答のどちらも）。 */
  keys(res: HttpResponse): SigningKey[] {
    const body = JSON.parse(res.text) as { keys?: unknown; data?: { signingKeys?: unknown } | null };
    const list = body.keys ?? body.data?.signingKeys;
    if (!Array.isArray(list)) throw new Error(`公開鍵の一覧が読めない: ${res.text.slice(0, 500)}`);
    return list.map(asSigningKey);
  },

  /** 署名した JSON の中身を読む。 */
  content(sig: SignedVersion): SignedContent {
    const c = JSON.parse(sig.content) as SignedContent;
    if (typeof c !== "object" || c === null || typeof c.fields !== "object" || c.fields === null || typeof c.entryId !== "string") {
      throw new Error(`署名した JSON の形が想定と違う: ${sig.content.slice(0, 500)}`);
    }
    return c;
  },

  /** 署名した JSON の中身を change で変え、署名の値はそのままにしたもの（改ざんを試すため）。 */
  withContent(sig: SignedVersion, change: (content: SignedContent) => SignedContent): SignedVersion {
    return { ...sig, content: canonicalJson(change(SIGNATURE.content(sig))) };
  },

  /** 署名を確かめる材料。署名の鍵のIDが keys にないときは null。 */
  verificationInput(sig: SignedVersion, keys: SigningKey[]): VerificationInput | null {
    const key = keys.find((k) => k.keyId === sig.keyId);
    if (key === undefined) return null;
    const publicKey = createPublicKey({ key: Buffer.concat([ED25519_SPKI_PREFIX, Buffer.from(key.publicKey, "base64")]), format: "der", type: "spki" });
    return { data: Buffer.from(sig.content, "utf8"), signature: Buffer.from(sig.value, "base64"), publicKey };
  },

  /**
   * 文字列の中から、keys のどれかの公開鍵に対応する秘密鍵（Base64・Base64URL・16進数で書いた、生の種・PKCS#8・64バイトの形）を探す。
   * 見つかった文字列を返す。
   */
  privateKeysIn(text: string, keys: SigningKey[]): string[] {
    const publics = keys.map((k) => Buffer.from(k.publicKey, "base64"));
    const found: string[] = [];
    for (const token of text.match(/[A-Za-z0-9+/_-]{40,}={0,2}/g) ?? []) {
      for (const bytes of decodings(token)) {
        if (seedsIn(bytes).some((seed) => publics.some((p) => p.equals(publicKeyOfSeed(seed))))) found.push(token);
      }
    }
    return found;
  },
};

export const driver = {
  /**
   * 回答APIの長さの上限（M4、13-security.md「チャットボットへの悪用」）。値はサーバーのコードの定数と同じ。
   * - questionMaxChars: 質問文の文字数（Unicode のコードポイント）。超えたら拒否する
   * - answerMaxChars: 回答の本文の文字数。超えた分は打ち切る
   */
  answerLimits: { questionMaxChars: 500, answerMaxChars: 4000 },

  /**
   * DBへの直接の接続（CLAUDE.md の例外）。「保存しない」ことと「時刻」に関わる約束（QA-08, 09, LOG-01, 02）のテストだけが使う。
   * 接続先は、設定の databaseUrl のDBに、スーパーユーザーでつなぐ。
   */
  storage: {
    /**
     * DBのすべてのテキストの列（文字列・JSON・配列・全文検索の索引・バイト列）から、`needle` を大文字・小文字を区別せずに探す。
     * 見つかった列を「スキーマ.テーブル.列」で返す。
     */
    async findText(config: ServerConfig, needle: string): Promise<string[]> {
      return withClient(superuserUrlFor(config), async (c) => {
        const cols = await c.query<{ s: string; t: string; c: string; ty: string }>(
          `SELECT c.table_schema AS s, c.table_name AS t, c.column_name AS c, c.data_type AS ty
             FROM information_schema.columns c
             JOIN information_schema.tables t
               ON t.table_schema = c.table_schema AND t.table_name = c.table_name AND t.table_type = 'BASE TABLE'
            WHERE c.table_schema NOT IN ('pg_catalog', 'information_schema')
              AND (c.data_type IN ('text', 'character varying', 'character', 'json', 'jsonb', 'ARRAY', 'bytea')
                   OR c.udt_name = 'tsvector')`,
        );
        const found: string[] = [];
        for (const col of cols.rows) {
          const target = `${ident(col.s)}.${ident(col.t)}`;
          const column = ident(col.c);
          const where =
            col.ty === "bytea"
              ? `(position(convert_to($1, 'UTF8') in ${column}) > 0 OR position(convert_to(lower($1), 'UTF8') in ${column}) > 0)`
              : `${column}::text ILIKE '%' || $1 || '%'`;
          const res = await c.query<{ n: string }>(`SELECT count(*) AS n FROM ${target} WHERE ${where}`, [needle]);
          if (Number(res.rows[0]?.n ?? 0) > 0) found.push(`${col.s}.${col.t}.${col.c}`);
        }
        return found;
      });
    },
    /** ワークスペースの質問ログの記録の時刻を、すべて今（DBの時刻）から `secondsAgo` 秒前にずらす（保存期間を過ぎさせるため）。 */
    async setQuestionLogAgo(config: ServerConfig, workspaceId: string, secondsAgo: number): Promise<void> {
      await withClient(superuserUrlFor(config), async (c) => {
        const schema = `ws_${workspaceId.replace(/-/g, "")}`;
        await c.query(`UPDATE ${ident(schema)}.question_log SET asked_at = now() - make_interval(secs => $1)`, [secondsAgo]);
      });
    },
    /** 記事の最終確認日を、今（DBの時刻）から `secondsAgo` 秒前にずらす（確認期限をテストの間に来させるため）。 */
    async setLastVerifiedAgo(config: ServerConfig, workspaceId: string, entryId: string, secondsAgo: number): Promise<void> {
      await withClient(superuserUrlFor(config), async (c) => {
        const schema = `ws_${workspaceId.replace(/-/g, "")}`;
        const res = await c.query(`UPDATE ${ident(schema)}.entries SET last_verified_at = now() - make_interval(secs => $2) WHERE id = $1`, [
          entryId,
          secondsAgo,
        ]);
        if (res.rowCount !== 1) throw new Error(`記事の最終確認日をずらせない: ${entryId}`);
      });
    },
  },

  /** 起動済みのCMSにつなぐ。 */
  connect(baseUrl: string): YomiClient {
    return connectAdmin(baseUrl, todo);
  },

  /** テスト環境のCMSと同じDBを使う、本番の設定として正しい設定（各テストはここから一部だけ変える）。 */
  async validServerConfig(): Promise<ServerConfig> {
    return validServerConfigFromEnv();
  },

  /** 設定の秘密の値の名前の一覧。 */
  secretSettingNames(): string[] {
    return [...SECRET_SETTING_NAMES];
  },

  /** 設定を書き出してサーバーを起動し、受け付けを始めるか終了するまで待つ。 */
  startServer(config: ServerConfig): Promise<StartedServer> {
    return startServerProcess(config, (baseUrl) => driver.connect(baseUrl));
  },

  /** メトリクス（Prometheus のテキストの形式）。 */
  metrics: {
    /** 管理用のポートからメトリクスを読む。 */
    async scrape(server: StartedServer): Promise<HttpResponse> {
      if (server.metricsUrl === null) throw new Error("メトリクスを有効にして起動したサーバーではない（ServerConfig.metrics）");
      return toHttpResponse(await fetch(server.metricsUrl));
    },
    /**
     * 公開するポート（配信APIと管理API）で、メトリクスを返しうるURLの一覧。管理用のポートと同じパスと、
     * Prometheus でよく使われるパス。
     */
    publicCandidates(baseUrl: string): string[] {
      const paths = [METRICS_PATH, "/metrics", "/api/metrics", "/api/admin/metrics", "/admin/metrics", "/-/metrics", "/stats/prometheus"];
      return [...new Set(paths)].map((p) => new URL(p, baseUrl).toString());
    },
    /** テキストの形式の中の、サンプルの行のメトリクスの名前（重複なし）。コメントの行は除く。 */
    sampleNames(text: string): string[] {
      const names = text
        .split("\n")
        .map((line) => /^([a-zA-Z_:][a-zA-Z0-9_:]*)(\{[^}]*\})?\s+\S+/.exec(line)?.[1])
        .filter((n): n is string => n !== undefined);
      return [...new Set(names)];
    },
  },

  /** 新しいDBで初期化（`yomi-server init`）し、サーバー管理者を作る。 */
  createIsolatedInstance(): Promise<IsolatedInstance> {
    return createIsolatedInstance();
  },

  /** 緊急停止: すべてのセッションと個人トークンを失効させる（サーバー上のCLI）。 */
  emergencyRevokeAllSessions(config: ServerConfig): Promise<CliResult> {
    return runServerCli(config, ["revoke-all-sessions", "--yes"]);
  },

  /** 署名の鍵を入れ替える（サーバー上のCLI。workspaceId を省くと、すべてのワークスペース）。 */
  rotateSigningKeys(config: ServerConfig, workspaceId?: string): Promise<CliResult> {
    return runServerCli(config, ["rotate-signing-keys", "--yes", ...(workspaceId ? ["--workspace", workspaceId] : [])]);
  },

  /** 暗号化の鍵を入れ替える（サーバー上のCLIで新しい鍵を加えて再暗号化し、古い鍵を外した設定を返す）。 */
  rotateEncryptionKey(config: ServerConfig): Promise<{ config: ServerConfig; result: CliResult }> {
    return rotateEncryptionKeyWithCli(config);
  },

  /** Markdownの取り込みCLI（Node.js）を実行する。 */
  runImport(yomiUrl: string, options: ImportOptions): Promise<CliResult> {
    return runImportCli(yomiUrl, options);
  },

  /** テンプレートのフォルダーを、CLI（`yomi deploy`）でデプロイする。token はデプロイの範囲の個人トークン。 */
  deployTemplateFolder(yomiUrl: string, token: string, templateDir: string): Promise<CliResult> {
    return runNodeCli(["deploy", templateDir, "--url", yomiUrl], { YOMI_TOKEN: token });
  },

  /**
   * テンプレートのフォルダーから、CLI（`yomi schema sdl`）で配信APIの SDL を書き出す。サーバーには問い合わせない。
   * 書き出した SDL（書き出せなかったら null）と、CLI の結果を返す。
   */
  async exportSdl(templateDir: string): Promise<{ result: CliResult; sdl: string | null }> {
    const dir = mkdtempSync(join(tmpdir(), "yomi-sdl-"));
    const out = join(dir, "schema.graphql");
    try {
      const result = await runNodeCli(["schema", "sdl", templateDir, "--out", out], {});
      return { result, sdl: existsSync(out) ? readFileSync(out, "utf8") : null };
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },

  /**
   * SDL の書き出しの約束（INV-SCH-10）で確かめるテンプレートのフォルダー（名前はフォルダーの名前）。
   * 同梱の見本（templates/）と、すべての型のフィールドを持つテスト用のもの（fixtures/sdl-all-fields）。
   */
  sdlTemplateDirs(): { name: string; dir: string }[] {
    const repo = (path: string) => fileURLToPath(new URL(`../../../${path}`, import.meta.url));
    return [
      ...["blog", "docs", "news"].map((name) => ({ name, dir: repo(`templates/${name}`) })),
      { name: "sdl-all-fields", dir: repo("tests/invariants/fixtures/sdl-all-fields") },
    ];
  },

  /** 取り込みCLIが書き出したリダイレクト設定を読む（Nuxt の routeRules。cli/src/import/run.ts）。 */
  async readRedirectFile(path: string): Promise<{ from: string; to: string }[]> {
    const parsed = JSON.parse(readFileSync(path, "utf8")) as { routeRules?: Record<string, { redirect?: { to?: unknown } }> };
    if (typeof parsed.routeRules !== "object" || parsed.routeRules === null) throw new Error(`リダイレクト設定に routeRules がない: ${path}`);
    return Object.entries(parsed.routeRules).map(([from, rule]) => {
      if (typeof rule.redirect?.to !== "string") throw new Error(`リダイレクト設定の ${from} に redirect.to がない: ${path}`);
      return { from, to: rule.redirect.to };
    });
  },

  /** 公式のDocker Composeファイルのパス。 */
  officialComposeFile(): string {
    return fileURLToPath(new URL("../../../deploy/docker-compose.yml", import.meta.url));
  },

  /** ライブプレビュー（M2）。 */
  livePreview: {
    /**
     * ライブプレビューのメッセージの受け手（packages/preview の acceptPreviewMessage）に、正しい形のメッセージを1つ渡し、
     * 受け付けたかを返す。origin は送り元のオリジン、fromExpectedWindow は送り元が期待した窓（iframe や親の窓）か。
     * allowedOrigins は受け手に設定したオリジンの一覧。
     */
    async accepts(message: { origin: string; fromExpectedWindow: boolean }, allowedOrigins: string[]): Promise<boolean> {
      const mod = (await import(new URL("../../../packages/preview/dist/index.js", import.meta.url).href)) as {
        acceptPreviewMessage: (event: { origin: string; source: unknown; data: unknown }, expected: { origins: string[]; source: unknown }) => unknown;
      };
      const expectedWindow = {};
      const accepted = mod.acceptPreviewMessage(
        { origin: message.origin, source: message.fromExpectedWindow ? expectedWindow : {}, data: { type: "yomi:preview:ready" } },
        { origins: allowedOrigins, source: expectedWindow },
      );
      return accepted !== null;
    },
  },

  /** 本文以外のフィールドの値。 */
  fields: {
    // 画像のフィールドの値（server/src/content/fields.rs）。本文の画像のノードと同じ属性を持つ
    image: (media: { mediaId: string; alt?: string; decorative?: boolean }): Record<string, unknown> =>
      Object.fromEntries(Object.entries({ mediaId: media.mediaId, alt: media.alt, decorative: media.decorative }).filter(([, v]) => v !== undefined)),
    /**
     * 配信APIの応答（記事1件か一覧）から、記事 entryId の画像のフィールドの値を取り出す。null は画像がないこと。
     * 記事が応答にないか、形が違えば例外を投げる。
     */
    deliveredImage: (body: string, field: string, entryId: string): { url: string; alt: string | null; decorative: boolean } | null => {
      const v = JSON.parse(body) as { data?: Record<string, Record<string, unknown> | Record<string, unknown>[] | null> };
      const entries = Object.values(v.data ?? {}).flatMap((x) => (Array.isArray(x) ? x : x ? [x] : []));
      const entry = entries.find((e) => e["id"] === entryId);
      if (!entry || !(field in entry)) throw new Error(`応答に記事 ${entryId} の ${field} がない: ${body.slice(0, 200)}`);
      const img = entry[field] as { url?: unknown; alt?: unknown; decorative?: unknown } | null;
      if (img === null) return null;
      if (typeof img.url !== "string") throw new Error(`画像のフィールドの形が違う: ${JSON.stringify(img)}`);
      return { url: img.url, alt: typeof img.alt === "string" ? img.alt : null, decorative: img.decorative === true };
    },
  },

  /** 本文のCMS固有のノード。 */
  body: {
    // CMSの画像のノード（属性は server/src/content/body.rs）
    image: (media: { mediaId: string; alt?: string; decorative?: boolean }): TiptapNode => ({
      type: "image",
      attrs: Object.fromEntries(Object.entries({ mediaId: media.mediaId, alt: media.alt, decorative: media.decorative }).filter(([, v]) => v !== undefined)),
    }),
    embed: (url: string): TiptapNode => ({ type: "embed", attrs: { src: url } }),
    /** 見出しにアンカーIDを付けたもの（アンカーIDは見出しの属性 `id`）。 */
    withAnchor: (headingNode: TiptapNode, anchorId: string): TiptapNode => ({ ...headingNode, attrs: { ...headingNode.attrs, id: anchorId } }),
    anchorIdOf: (headingNode: TiptapNode): string | undefined => {
      const id = headingNode.attrs?.["id"];
      return typeof id === "string" ? id : undefined;
    },
  },

  /** リダイレクト一覧（配信APIの redirects）の読み取り。 */
  redirects: {
    /** 応答の本文を、{from, to, status} の一覧にする（to は 410 のとき null）。形が違えば例外を投げる。 */
    parse: (body: string): RedirectRule[] => {
      const v = JSON.parse(body) as { data?: { redirects?: unknown } };
      const list = v.data?.redirects;
      if (!Array.isArray(list)) throw new Error(`リダイレクト一覧の応答ではない: ${body.slice(0, 200)}`);
      return list.map((r: { from?: unknown; to?: unknown; status?: unknown }) => {
        if (typeof r.from !== "string" || (r.to !== null && typeof r.to !== "string") || typeof r.status !== "number") {
          throw new Error(`リダイレクト一覧の項目の形が違う: ${JSON.stringify(r)}`);
        }
        return { from: r.from, to: r.to as string | null, status: r.status };
      });
    },
  },

  /**
   * リンクと引用元の見張りの結果の読み取り（M5、06-corrections-and-freshness.md「リンクと引用元の見張り」）。
   * 書式: `{ links: [{ url, status, checkedAt }] }`。
   */
  linkCheck: LINK_CHECK,

  /**
   * 公開版の署名の読み取り（M5、06-corrections-and-freshness.md「改ざんの検知」）。
   * 書式: 署名は Ed25519。公開鍵は生の32バイト、署名の値は64バイトを、どちらも Base64（パディングあり）で表す。
   * 署名の対象は、署名した JSON の文字列（content）の UTF-8 のバイト列そのもの。
   */
  signature: SIGNATURE,

  /** Webhookの読み取り。 */
  // 種類の名前・本文・署名の書式は server/src/webhooks.rs に合わせる
  webhook: {
    eventTypes: (): Record<WebhookEventKind, string> => ({
      published: "entry.published",
      updated: "entry.updated",
      unpublished: "entry.unpublished",
      deleted: "entry.deleted",
      corrected: "entry.corrected",
      erased: "entry.version_erased",
      settingsChanged: "entry.settings_changed",
      urlChanged: "entry.url_changed",
      scheduled: "entry.scheduled",
      scheduleCancelled: "entry.schedule_cancelled",
    }),
    /** 関連記事の一覧が変わった記事を知らせるイベントの種類。 */
    relatedChangedType: (): string => "entries.related_changed",
    parseRelatedChanged: (body: string): ParsedRelatedChanged => {
      const v = JSON.parse(body) as { type?: unknown; workspaceId?: unknown; runId?: unknown; part?: unknown; parts?: unknown; entries?: unknown };
      const entries = Array.isArray(v.entries) ? (v.entries as { entryId?: unknown }[]) : null;
      if (
        typeof v.type !== "string" ||
        typeof v.workspaceId !== "string" ||
        typeof v.runId !== "string" ||
        typeof v.part !== "number" ||
        typeof v.parts !== "number" ||
        entries === null ||
        entries.some((e) => typeof e?.entryId !== "string")
      ) {
        throw new Error(`関連記事のイベントのWebhookの本文ではない: ${body.slice(0, 200)}`);
      }
      return { type: v.type, workspaceId: v.workspaceId, runId: v.runId, part: v.part, parts: v.parts, entryIds: entries.map((e) => e.entryId as string) };
    },
    parse: (body: string): ParsedWebhook => {
      const v = JSON.parse(body) as { type?: unknown; workspaceId?: unknown; entryId?: unknown };
      if (typeof v.type !== "string" || typeof v.workspaceId !== "string" || typeof v.entryId !== "string") {
        throw new Error(`記事のイベントのWebhookの本文ではない: ${body.slice(0, 200)}`);
      }
      return { type: v.type, workspaceId: v.workspaceId, entryId: v.entryId };
    },
    // ヘッダー: `Webhook-Signature: t=<UNIX秒>,id=<イベントID>,v1=<16進>[,v1=<16進>]`。署名の対象は `<t>.<id>.<本文>`
    signing: (headers: Record<string, string>, body: string): WebhookSigning => {
      const raw = headers["webhook-signature"];
      if (raw === undefined) throw new Error("Webhookに署名のヘッダー（webhook-signature）がない");
      const parts = raw.split(",").map((p) => {
        const at = p.indexOf("=");
        return at < 0 ? [p.trim(), ""] : [p.slice(0, at).trim(), p.slice(at + 1).trim()];
      });
      const one = (key: string): string => {
        const found = parts.filter(([k]) => k === key);
        if (found.length !== 1) throw new Error(`署名のヘッダーの ${key} が1つではない: ${raw}`);
        return found[0]![1]!;
      };
      const t = one("t");
      if (!/^[0-9]+$/.test(t)) throw new Error(`署名のヘッダーの t が数ではない: ${raw}`);
      const eventId = one("id");
      return {
        timestamp: Number(t),
        eventId,
        signingInput: `${t}.${eventId}.${body}`,
        signatures: parts.filter(([k]) => k === "v1").map(([, v]) => v!),
        algorithm: "hmac-sha256",
        encoding: "hex",
        // HMACの鍵は、秘密の文字列（whsec_...）のバイト列そのもの
        keyBytes: (secret: string) => Buffer.from(secret, "utf8"),
      };
    },
  },

  /** 監査ログの操作の種類の名前。 */
  // 名前は server/src/audit.rs の action に合わせる
  auditActions: (): Record<AuditActionKind, string> => ({
    login: "auth.login",
    roleChanged: "member.role_changed",
    apiKeyIssued: "api_key.issued",
    apiKeyRevoked: "api_key.revoked",
    personalTokenIssued: "personal_token.issued",
    personalTokenRevoked: "personal_token.revoked",
    correctionPublished: "entry.published_as_correction",
    versionErased: "version.erased",
    passwordResetIssued: "password_reset.issued",
    mfaResetIssued: "mfa_reset.issued",
    loginFailuresAlert: "alert.login_failures",
    mcpDraftCreated: "entry.mcp_created",
    mcpDraftSaved: "entry.mcp_draft_saved",
    schemaDeployed: "template.deployed",
    // 指定と延長は同じ種類（SSO必須の実装で audit.rs に足す）
    ssoExemptionSet: "organization.sso_exemption_set",
    ssoExemptionRemoved: "organization.sso_exemption_removed",
  }),

  /** テスト環境のメールの受け口（SMTPの受け手）。 */
  mail: {
    // テスト環境の準備（support/global-setup.ts）が起動したSMTPの受け手のメールを読む
    list: async (to: string): Promise<MailMessage[]> => {
      const dir = process.env["YOMI_TEST_MAIL_DIR"];
      if (!dir) return todo("mail.list（YOMI_TEST_MAIL_DIR がない）");
      return listMail(dir, to);
    },
    /** リセット・招待のメールから、トークンを取り出す。 */
    tokenFrom: (message: MailMessage, kind: "reset" | "invite"): string | null => {
      // リンクの形は server/src/invitations.rs と server/src/resets.rs の link() に合わせる
      const path = kind === "invite" ? "/admin/invitations/accept" : "/admin/reset-password";
      const at = message.text.indexOf(`${path}#token=`);
      if (at < 0) return null;
      return /^[A-Za-z0-9_-]+/.exec(message.text.slice(at + path.length + "#token=".length))?.[0] ?? null;
    },
  },

  // ワークスペースのスキーマとロールの名前は、CMSが共通のスキーマ（yomi.workspaces）に登録した値を読む
  db: {
    workspaceSchema: async (workspaceId: string): Promise<string> => (await registeredDbNames(workspaceId)).schema,
    workspaceRole: async (workspaceId: string): Promise<string> => (await registeredDbNames(workspaceId)).role,
    schemaExists: (schema: string): Promise<boolean> =>
      withClient(env.dbSuperuserUrl, async (c) => (await c.query("SELECT 1 FROM pg_namespace WHERE nspname = $1", [schema])).rowCount === 1),
    roleExists: (role: string): Promise<boolean> =>
      withClient(env.dbSuperuserUrl, async (c) => (await c.query("SELECT 1 FROM pg_roles WHERE rolname = $1", [role])).rowCount === 1),
    // 共通のスキーマ（server/src/migrate.rs の SHARED_SCHEMA）
    sharedSchemas: async (): Promise<string[]> => ["yomi"],
    // 監査ログのテーブル（server/migrations/0001_init.sql）
    auditLogTables: async (): Promise<string[]> => ["yomi.audit_log"],
  } satisfies DbLayout,
};

/**
 * 他のテストと共有しない、新しいインスタンス。テスト環境と同じロールで新しいDBを作り、
 * サーバーを一度起動して移行し、サーバー管理者（多要素認証あり）を作り、BASE_TEMPLATE をデプロイする。
 * 暗号化の鍵のファイルは写しを使う（鍵の入れ替えのテストが、テスト環境の鍵を変えないように）。
 */
/** 設定の databaseUrl のDBに、スーパーユーザーでつなぐ接続先。 */
function superuserUrlFor(config: ServerConfig): string {
  const u = new URL(env.dbSuperuserUrl);
  u.pathname = new URL(config.databaseUrl).pathname;
  return u.toString();
}

async function createIsolatedInstance(): Promise<IsolatedInstance> {
  const base = validServerConfigFromEnv();
  const dbName = `yomi_iso_${randomUUID().replace(/-/g, "").slice(0, 16)}`;
  const roleOf = (url: string) => decodeURIComponent(new URL(url).username);
  await withClient(env.dbSuperuserUrl, async (c) => {
    await c.query(`CREATE DATABASE ${ident(dbName)} OWNER ${ident(roleOf(base.migrationDatabaseUrl))}`);
    await c.query(`GRANT CONNECT ON DATABASE ${ident(dbName)} TO ${ident(roleOf(base.databaseUrl))}`);
  });
  // 検索用データのベクトルの拡張は、スーパーユーザーが前もって作る（scripts/test-env/setup.sh と同じ）
  const isolatedSuperuserUrl = new URL(env.dbSuperuserUrl);
  isolatedSuperuserUrl.pathname = `/${dbName}`;
  await withClient(isolatedSuperuserUrl.toString(), async (c) => {
    await c.query("CREATE EXTENSION IF NOT EXISTS vector");
  });
  const withDb = (url: string) => {
    const u = new URL(url);
    u.pathname = `/${dbName}`;
    return u.toString();
  };
  const keyDir = mkdtempSync(join(tmpdir(), "yomi-iso-key-"));
  const keyFile = join(keyDir, "encryption.key");
  if (base.encryptionKeyFile === null) throw new Error("テスト環境の暗号化の鍵のファイルがない");
  copyFileSync(base.encryptionKeyFile, keyFile);
  const config: ServerConfig = {
    ...base,
    databaseUrl: withDb(base.databaseUrl),
    migrationDatabaseUrl: withDb(base.migrationDatabaseUrl),
    encryptionKeyFile: keyFile,
  };

  const started = await driver.startServer(config);
  try {
    if (started.outcome !== "ready" || !started.client) throw new Error(`新しいインスタンスのサーバーが起動しない:\n${started.output}`);
    const yomi = started.client;
    const email = `inv-iso-root-${randomUUID().slice(0, 8)}@inv.test`;
    const created = await runServerCli(config, ["create-server-admin", "--email", email]);
    const password = created.output.match(/Password \(shown only once\): (\S+)/)?.[1];
    if (created.exitCode !== 0 || !password) throw new Error(`新しいインスタンスのサーバー管理者を作れない:\n${created.output}`);
    const first = await yomi.loginPasswordOnly({ email, password });
    const totpSecret = await yomi.enrollTotp(first, { email, password });
    const creds = { email, password, totpSecret };
    const session = await yomi.login(creds);
    const { userId } = await yomi.me(session);
    const token = await yomi.deployToken(session, creds);
    const res = await yomi.deployTemplateRaw(asBearer(token), BASE_TEMPLATE);
    if (res.status < 200 || res.status >= 300) throw new Error(`新しいインスタンスに BASE_TEMPLATE をデプロイできない（${res.status}）: ${res.text}`);
    return { config, serverAdmin: { ...creds, userId } };
  } finally {
    await started.stop();
  }
}

/**
 * 取り込みのCLI（cli/、ビルド済みの dist/index.js）を実行する。YOMI_TEST_CLI_BIN で別の場所を指定できる。
 * 取り込みの設定はJSONのファイルに書いて渡し、トークンは環境変数 YOMI_TOKEN で渡す（cli/src/index.ts）。
 */
async function runImportCli(yomiUrl: string, options: ImportOptions, timeoutMs = 120_000): Promise<CliResult> {
  const dir = mkdtempSync(join(tmpdir(), "yomi-import-config-"));
  const configPath = join(dir, "import.json");
  const config: Record<string, unknown> = { originalUrlKey: options.originalUrlKey, componentMap: options.componentMap ?? {} };
  if (options.translationKey) config["translationKey"] = options.translationKey;
  if (options.translationOf) config["translationOf"] = options.translationOf;
  writeFileSync(configPath, JSON.stringify(config));
  try {
    const args = ["import", options.sourceDir, "--url", yomiUrl, "--workspace", options.workspaceId, "--config", configPath, "--redirects", options.redirectOutput];
    return await runNodeCli(args, { YOMI_TOKEN: options.token }, timeoutMs);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** CLI（cli/、ビルド済みの dist/index.js）を実行する。YOMI_TEST_CLI_BIN で別の場所を指定できる。 */
async function runNodeCli(args: string[], env: Record<string, string>, timeoutMs = 120_000): Promise<CliResult> {
  const bin = process.env["YOMI_TEST_CLI_BIN"] ?? fileURLToPath(new URL("../../../cli/dist/index.js", import.meta.url));
  const child = spawn(process.execPath, [bin, ...args], { stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, ...env } });
  let output = "";
  child.stdout.on("data", (c: Buffer) => (output += c.toString("utf8")));
  child.stderr.on("data", (c: Buffer) => (output += c.toString("utf8")));
  const exitCode = await new Promise<number>((resolve, reject) => {
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      reject(new Error(`CLI（${args[0]}）が ${timeoutMs}ms 以内に終わらなかった:\n${output}`));
    }, timeoutMs);
    child.on("error", reject);
    child.on("exit", (code) => {
      clearTimeout(timer);
      resolve(code ?? -1);
    });
  });
  return { exitCode, output };
}

/** CMSが登録したワークスペースのDBの名前（スキーマとロール）。 */
async function registeredDbNames(workspaceId: string): Promise<{ schema: string; role: string }> {
  return withClient(env.dbSuperuserUrl, async (c) => {
    const r = await c.query<{ db_schema: string; db_role: string }>("SELECT db_schema, db_role FROM yomi.workspaces WHERE id = $1", [workspaceId]);
    const row = r.rows[0];
    if (!row) throw new Error(`ワークスペース ${workspaceId} がDBに登録されていない`);
    return { schema: row.db_schema, role: row.db_role };
  });
}
