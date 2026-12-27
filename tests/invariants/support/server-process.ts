// ドライバーの一部: サーバーの設定ファイルの書き出しと、プロセスの起動・停止。
// 設定ファイルの書式は server/src/config.rs に合わせる。

import { spawn } from "node:child_process";
import { appendFileSync, chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { CliResult, YomiClient, ServerConfig, StartedServer } from "./driver.js";

function requiredEnv(name: string): string {
  const v = process.env[name];
  if (!v) throw new Error(`環境変数 ${name} が設定されていません（tests/invariants/README.md の「テスト環境」）`);
  return v;
}

/** サーバーの設定の秘密の値の名前（server/src/config.rs の SECRET_SETTING_NAMES と同じ）。 */
export const SECRET_SETTING_NAMES = ["database.password", "migration_database.password"] as const;

/** テスト環境のCMSと同じDB・鍵を使う、本番の設定として正しい設定。 */
export function validServerConfigFromEnv(): ServerConfig {
  return {
    production: true,
    devMode: false,
    secrets: {
      "database.password": requiredEnv("YOMI_TEST_SERVER_DB_PASSWORD"),
      "migration_database.password": requiredEnv("YOMI_TEST_SERVER_MIGRATION_DB_PASSWORD"),
    },
    encryptionKeyFile: requiredEnv("YOMI_TEST_SERVER_KEY_FILE"),
    databaseUrl: requiredEnv("YOMI_TEST_SERVER_DB_URL"),
    migrationDatabaseUrl: requiredEnv("YOMI_TEST_SERVER_MIGRATION_DB_URL"),
    publicUrl: requiredEnv("YOMI_TEST_PUBLIC_URL"),
    // テストの実行環境（受信サーバー・擬似IdPなど）を、外部への送信の例外として許す（README「テストの実行環境」）
    internalDestinationExceptions: process.env["YOMI_TEST_HARNESS_ALLOWED_IP"] ? [process.env["YOMI_TEST_HARNESS_ALLOWED_IP"]] : [],
    // 舞台に多要素認証のない所属者（編集者など）を作るため、全員への必須を無効にする（Q197）
    mfaRequiredForEveryone: false,
    // 舞台の準備のログインは同じ接続元（127.0.0.1）に集まる。接続元ごとのログインの回数はDBで全プロセスの合計を数えるので
    // （INV-HA-01）、同じDBを使うどのサーバーでも上限を大きくする（回数制限を確かめるテストは、接続元を名乗るか、上限を指定する）
    loginAttemptsPerIpPerMinute: 100_000,
    // 舞台の準備の招待も、同じ組織（初めからある組織）に集まる。組織ごとの数はDBで数えるので、同じように上限を大きくする
    // （上限そのものは、サーバー側のテスト server/tests/account_mail_limit.rs で確かめる）
    accountMailsPerOrganizationPerHour: 100_000,
    // 擬似LLM（global-setup.ts が起動する。テストの実行環境のアドレスなので、上の例外で http も届く）
    ...(process.env["YOMI_TEST_MOCK_LLM_URL"] ? { llm: stageLlm(process.env["YOMI_TEST_MOCK_LLM_URL"]) } : {}),
  };
}

/** テストの舞台のCMSが使う、擬似LLMへの接続（決まったキー）。 */
export const STAGE_LLM_API_KEY = "inv-stage";
function stageLlm(baseUrl: string): NonNullable<ServerConfig["llm"]> {
  // 検索の約束のテストが埋め込みを作れるよう、天井の既定値を十分に大きくする（予算の約束は別のインスタンスで確かめる）
  return {
    baseUrl,
    apiKey: STAGE_LLM_API_KEY,
    embeddingModel: "mock-embed-64",
    embeddingDimensions: 64,
    defaultWorkspaceTokensPerMonth: 50_000_000,
    defaultWorkspaceTokensPerDay: 5_000_000,
  };
}

/** URLにパスワードが入っていれば取り出す（設定ファイルでは、パスワードは別の項目に書く）。 */
function splitPassword(url: string, fallback: string): { url: string; password: string } {
  const u = new URL(url);
  if (!u.password) return { url, password: fallback };
  const password = decodeURIComponent(u.password);
  u.password = "";
  return { url: u.toString(), password };
}

const tomlString = (s: string): string => JSON.stringify(s); // TOMLの基本文字列は、JSONの文字列と同じエスケープで書ける

/** メトリクスを返すパス（管理用のポート）。 */
export const METRICS_PATH = "/metrics";

/**
 * メディアの保存先を S3互換のサーバーにする設定（環境変数 YOMI_TEST_MEDIA_S3_* があるときだけ。CI は、メディアの約束のテストをこれでも流す）。
 * 秘密のキーは、設定のとおりファイルに書いて渡す。
 */
let mediaS3SecretFile: string | undefined;
/** 接続を断られる宛先（ポート1は、ふつう待ち受けがない）。 */
const UNREACHABLE_S3_ENDPOINT = "http://127.0.0.1:1";
function mediaS3FromEnv(unavailable: boolean): { lines: string[]; hostPort: string } | null {
  const configured = process.env["YOMI_TEST_MEDIA_S3_ENDPOINT"];
  if (!configured) return null;
  // 保存先に届かないサーバー（ServerConfig.mediaStorageUnavailable）: 待ち受けのないポートを接続先にする
  const endpoint = unavailable ? UNREACHABLE_S3_ENDPOINT : configured;
  // どのサーバーも同じキーなので、ファイルはプロセスごとに1つだけ作る
  if (mediaS3SecretFile === undefined) {
    mediaS3SecretFile = join(mkdtempSync(join(tmpdir(), "yomi-s3-")), "secret");
    writeFileSync(mediaS3SecretFile, requiredEnv("YOMI_TEST_MEDIA_S3_SECRET_ACCESS_KEY"), { mode: 0o600 });
  }
  const secretFile = mediaS3SecretFile;
  return {
    lines: [
      `endpoint = ${tomlString(endpoint)}`,
      `bucket = ${tomlString(requiredEnv("YOMI_TEST_MEDIA_S3_BUCKET"))}`,
      `access_key_id = ${tomlString(requiredEnv("YOMI_TEST_MEDIA_S3_ACCESS_KEY_ID"))}`,
      `secret_access_key_file = ${tomlString(secretFile)}`,
    ],
    hostPort: new URL(endpoint).host,
  };
}

/** mediaRoot はメディアの保存先（省けばテストが調べるファイルシステムの範囲の中）。 */
export function renderConfig(config: ServerConfig, listen: string, mediaRoot?: string, metricsListen?: string): string {
  const db = splitPassword(config.databaseUrl, config.secrets["database.password"] ?? "");
  const migration = splitPassword(config.migrationDatabaseUrl, config.secrets["migration_database.password"] ?? "");
  const lines = [
    `production = ${config.production}`,
    `dev_mode = ${config.devMode}`,
    `public_url = ${tomlString(config.publicUrl)}`,
    `listen = ${tomlString(listen)}`,
    `log_level = ${tomlString(config.logLevel ?? "info")}`,
    // テストの実行環境（同じホスト）を信頼するプロキシにし、接続元のIPアドレスを X-Forwarded-For で渡せるようにする（Q106）
    `trusted_proxies = ["127.0.0.1", "::1"]`,
  ];
  if (config.encryptionKeyFile !== null) lines.push(`encryption_key_file = ${tomlString(config.encryptionKeyFile)}`);
  lines.push("", "[database]", `url = ${tomlString(db.url)}`, `password = ${tomlString(db.password)}`);
  lines.push("", "[migration_database]", `url = ${tomlString(migration.url)}`, `password = ${tomlString(migration.password)}`);
  const limits: string[] = [];
  if (config.loginAttemptsPerIpPerMinute !== undefined) limits.push(`login_attempts_per_ip_per_minute = ${config.loginAttemptsPerIpPerMinute}`);
  if (config.accountMailsPerOrganizationPerHour !== undefined) {
    limits.push(`account_mails_per_organization_per_hour = ${config.accountMailsPerOrganizationPerHour}`);
  }
  if (limits.length > 0) lines.push("", "[limits]", ...limits);
  // メールの送信: テスト環境の準備が起動したSMTPの受け手（ループバックなので暗号化なし）
  const smtpPort = process.env["YOMI_TEST_SMTP_PORT"];
  if (smtpPort) lines.push("", "[smtp]", `host = "127.0.0.1"`, `port = ${Number(smtpPort)}`, `security = "none"`, `from = "CMS <yomi@inv.test>"`);
  // メディアの保存先: テストが調べるファイルシステムの範囲（YOMI_TEST_FS_ROOT）の中に置く
  lines.push("", "[media]", `root = ${tomlString(mediaRoot ?? join(process.env["YOMI_TEST_FS_ROOT"] ?? tmpdir(), "media"))}`);
  const transforms = config.imageTransforms;
  if (transforms?.widths !== undefined) lines.push(`transform_widths = [${transforms.widths.join(", ")}]`);
  if (transforms?.maxConcurrent !== undefined) lines.push(`max_concurrent_transforms = ${transforms.maxConcurrent}`);
  const s3 = mediaS3FromEnv(config.mediaStorageUnavailable === true);
  if (s3) lines.push("", "[media.s3]", ...s3.lines);
  const session: string[] = [];
  if (config.sessionLifetimeSeconds !== undefined) session.push(`absolute_lifetime_seconds = ${config.sessionLifetimeSeconds}`);
  if (config.reauthWindowSeconds !== undefined) session.push(`reauth_window_seconds = ${config.reauthWindowSeconds}`);
  if (config.oneTimeTokenLifetimeSeconds !== undefined) session.push(`one_time_token_lifetime_seconds = ${config.oneTimeTokenLifetimeSeconds}`);
  if (session.length > 0) lines.push("", "[session]", ...session);
  // undefined ならサーバーの既定（有効）に任せる
  const auth: string[] = [];
  if (config.mfaRequiredForEveryone !== undefined) auth.push(`mfa_required_for_everyone = ${config.mfaRequiredForEveryone}`);
  if (auth.length > 0 || config.breachedPasswordApi) lines.push("", "[auth]", ...auth);
  // 漏えいしたパスワードの照会（server/src/config.rs の BreachedPasswordsConfig）
  if (config.breachedPasswordApi) lines.push("", "[auth.breached_passwords]", `base_url = ${tomlString(config.breachedPasswordApi.baseUrl)}`);
  // 外部のOIDC/SSO: 擬似IdP（support/oidc-idp.ts）を接続先にする（scripts/test-env/setup.sh が YOMI_TEST_OIDC_* に書く）
  const oidcIssuer = process.env["YOMI_TEST_OIDC_ISSUER"];
  if (oidcIssuer) {
    lines.push(
      "",
      "[auth.oidc]",
      `issuer = ${tomlString(oidcIssuer)}`,
      `client_id = ${tomlString(requiredEnv("YOMI_TEST_OIDC_CLIENT_ID"))}`,
      `client_secret = ${tomlString(requiredEnv("YOMI_TEST_OIDC_CLIENT_SECRET"))}`,
      `jit_domains = [${tomlString(requiredEnv("YOMI_TEST_OIDC_JIT_DOMAIN"))}]`,
    );
  }
  // 配信API: キーごとの上限は、用途（ビルド用・サーバー配信用）の両方に同じ値を使う
  const delivery: string[] = [];
  if (config.rateLimits?.deliveryPerKey !== undefined) {
    delivery.push(`build_key_requests_per_minute = ${config.rateLimits.deliveryPerKey}`, `server_key_requests_per_minute = ${config.rateLimits.deliveryPerKey}`);
  }
  if (config.rateLimits?.deliveryPerWorkspace !== undefined) delivery.push(`workspace_requests_per_minute = ${config.rateLimits.deliveryPerWorkspace}`);
  if (config.sharedCache !== undefined) delivery.push(`shared_cache = ${config.sharedCache}`);
  if (delivery.length > 0) lines.push("", "[delivery]", ...delivery);
  // 回答APIの回数制限（server/src/config.rs の AnswerConfig）
  const answer: string[] = [];
  const ar = config.answerRateLimits;
  if (ar?.keyPerMinute !== undefined) answer.push(`key_requests_per_minute = ${ar.keyPerMinute}`);
  if (ar?.visitorPerMinute !== undefined) answer.push(`visitor_requests_per_minute = ${ar.visitorPerMinute}`);
  if (ar?.visitorPerDay !== undefined) answer.push(`visitor_requests_per_day = ${ar.visitorPerDay}`);
  if (answer.length > 0) lines.push("", "[answer]", ...answer);
  if (config.loginHistoryRetention) {
    const r = config.loginHistoryRetention;
    lines.push("", "[login_history]", `retention_seconds = ${r.retentionSeconds}`, `sweep_interval_seconds = ${r.sweepIntervalSeconds}`);
  }
  // 外部への送信（server/src/config.rs の EgressConfig）。テストの実行環境のTLSの証明書のCAを信頼する
  const egress: string[] = [];
  // S3互換の保存先は、サーバー管理者の決める宛先の例外にだけ入れる（ワークスペースの宛先からは届かないまま）
  const serverExceptions = [...config.internalDestinationExceptions, ...(s3 ? [s3.hostPort] : [])];
  if (serverExceptions.length > 0) egress.push(`internal_destination_exceptions = [${serverExceptions.map(tomlString).join(", ")}]`);
  if (config.internalDestinationExceptions.length > 0) {
    egress.push(`workspace_internal_destination_exceptions = [${config.internalDestinationExceptions.map(tomlString).join(", ")}]`);
  }
  const harnessCa = process.env["YOMI_TEST_HARNESS_TLS_CA"];
  if (harnessCa) egress.push(`extra_ca_files = [${tomlString(harnessCa)}]`);
  if (egress.length > 0 || config.egressProxy) lines.push("", "[egress]", ...egress);
  if (config.egressProxy) lines.push("", "[egress.proxy]", `url = ${tomlString(config.egressProxy.url)}`);
  // リンクと引用元の見張り（M5）。見張りだけの内部の宛先の例外と、同じホストへの間隔、「今すぐ確かめる」の回数
  if (config.linkCheck) {
    const lc = config.linkCheck;
    lines.push("", "[link_check]", `internal_destinations = [${lc.internalDestinations.map(tomlString).join(", ")}]`);
    if (lc.hostIntervalSeconds !== undefined) lines.push(`host_interval_seconds = ${lc.hostIntervalSeconds}`);
    if (lc.checkNowPerHour !== undefined) lines.push(`check_now_per_hour = ${lc.checkNowPerHour}`);
  }
  // LLMの接続先（server/src/config.rs の LlmConfig）
  if (config.llm) {
    lines.push(
      "",
      "[llm]",
      `base_url = ${tomlString(config.llm.baseUrl)}`,
      `api_key = ${tomlString(config.llm.apiKey)}`,
      `embedding_model = ${tomlString(config.llm.embeddingModel)}`,
      `embedding_dimensions = ${config.llm.embeddingDimensions}`,
    );
    if (config.llm.chatModel !== undefined) lines.push(`chat_model = ${tomlString(config.llm.chatModel)}`);
    if (config.llm.visionModel !== undefined) lines.push(`vision_model = ${tomlString(config.llm.visionModel)}`);
    if (config.llm.pricePerMillionTokens !== undefined) lines.push(`embedding_price_per_million_tokens = ${config.llm.pricePerMillionTokens}`);
    if (config.llm.defaultWorkspaceTokensPerMonth !== undefined) {
      lines.push(`default_workspace_embedding_tokens_per_month = ${config.llm.defaultWorkspaceTokensPerMonth}`);
    }
    if (config.llm.defaultWorkspaceTokensPerDay !== undefined) {
      lines.push(`default_workspace_embedding_tokens_per_day = ${config.llm.defaultWorkspaceTokensPerDay}`);
    }
    for (const e of config.llm.allowedEndpoints ?? []) {
      lines.push("", "[[llm.allowed_endpoints]]", `name = ${tomlString(e.name)}`, `base_url = ${tomlString(e.baseUrl)}`);
    }
    for (const m of config.llm.allowedEmbeddingModels ?? []) {
      lines.push("", "[[llm.allowed_embedding_models]]", `model = ${tomlString(m.model)}`, `dimensions = ${m.dimensions}`);
    }
    const next = config.llm.nextEmbedding;
    if (next) {
      lines.push("", "[llm.next_embedding]", `model = ${tomlString(next.model)}`, `dimensions = ${next.dimensions}`);
      if (next.baseUrl !== undefined) lines.push(`base_url = ${tomlString(next.baseUrl)}`);
      if (next.apiKey !== undefined) lines.push(`api_key = ${tomlString(next.apiKey)}`);
      if (next.pricePerMillionTokens !== undefined) lines.push(`embedding_price_per_million_tokens = ${next.pricePerMillionTokens}`);
    }
  }
  if (config.scriptLimits) {
    lines.push(
      "",
      "[scripts]",
      `memory_limit_bytes = ${config.scriptLimits.memoryBytes}`,
      `time_limit_ms = ${config.scriptLimits.timeMs}`,
      `async_time_limit_ms = ${config.scriptLimits.asyncTimeMs}`,
    );
  }
  // 管理者への通知の急増のしきい値（server/src/config.rs の AlertsConfig）
  if (config.alerts) {
    const a = config.alerts;
    const alerts: string[] = [];
    if (a.loginFailures !== undefined) alerts.push(`login_failures = ${a.loginFailures}`);
    if (a.rateLimited !== undefined) alerts.push(`rate_limited = ${a.rateLimited}`);
    if (a.windowSeconds !== undefined) alerts.push(`window_seconds = ${a.windowSeconds}`);
    if (a.cooldownSeconds !== undefined) alerts.push(`cooldown_seconds = ${a.cooldownSeconds}`);
    lines.push("", "[alerts]", ...alerts);
  }
  // インスタンス全体の監査ログの書き出し先（server/src/config.rs の AuditExportConfig）。秘密はファイルに書いて渡す
  for (const hook of config.auditExportWebhooks ?? []) {
    const secretFile = join(tmpdir(), `yomi-audit-secret-${Math.random().toString(36).slice(2)}`);
    writeFileSync(secretFile, hook.secret, { mode: 0o600 });
    lines.push("", "[[audit_export.webhooks]]", `url = ${tomlString(hook.url)}`, `secret_file = ${tomlString(secretFile)}`);
  }
  // ジョブの取り出し（server/src/config.rs の JobsConfig）
  if (config.jobLockSeconds !== undefined) lines.push("", "[jobs]", `lock_seconds = ${config.jobLockSeconds}`);
  // メトリクス（server/src/config.rs の MetricsConfig）。管理用のポートは、公開するポートとは別に選ぶ
  if (metricsListen !== undefined) lines.push("", "[metrics]", `listen = ${tomlString(metricsListen)}`);
  // 管理画面: ビルドした SPA（admin/.output/public。scripts/test-env/setup.sh が YOMI_TEST_ADMIN_DIST に書く）
  const adminDist = process.env["YOMI_TEST_ADMIN_DIST"];
  if (adminDist) lines.push("", "[admin]", `dist_dir = ${tomlString(adminDist)}`);
  lines.push("");
  return lines.join("\n");
}

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const s = createServer();
    s.once("error", reject);
    s.listen(0, "127.0.0.1", () => {
      const port = (s.address() as { port: number }).port;
      s.close(() => resolve(port));
    });
  });
}

/**
 * サーバーの出力を書き写すファイル。`YOMI_TEST_SERVER_LOG_DIR` があれば、起動したサーバーごとに1つ作る
 * （CI で、テストが失敗したときにサーバー側で何が起きたかを読むため）。なければ書き写さない。
 */
function serverLogFile(port: number): string | undefined {
  const dir = process.env["YOMI_TEST_SERVER_LOG_DIR"];
  if (!dir) return undefined;
  mkdirSync(dir, { recursive: true });
  return join(dir, `server-${Date.now()}-${port}.log`);
}

export async function startServerProcess(config: ServerConfig, connect: (baseUrl: string) => YomiClient, timeoutMs = 60_000): Promise<StartedServer> {
  const bin = requiredEnv("YOMI_TEST_SERVER_BIN");
  const dir = mkdtempSync(join(tmpdir(), "yomi-server-"));
  const port = await freePort();
  const listen = `127.0.0.1:${port}`;
  const configPath = join(dir, "config.toml");
  // 保存先に届かないサーバー: 自分だけの保存先で起動し、起動した後でその場所をただのファイルに置き換える
  // （起動時には保存先を用意するため）。ほかのサーバーの保存先には触れない
  const unavailableMediaRoot = config.mediaStorageUnavailable ? join(dir, "media") : undefined;
  const metricsListen = config.metrics ? `127.0.0.1:${await freePort()}` : undefined;
  writeFileSync(configPath, renderConfig(config, listen, unavailableMediaRoot, metricsListen), { mode: 0o600 });

  const child = spawn(bin, ["serve", "--config", configPath], { stdio: ["ignore", "pipe", "pipe"] });
  let output = "";
  const logFile = serverLogFile(port);
  const collect = (c: Buffer): void => {
    output += c.toString("utf8");
    if (logFile !== undefined) appendFileSync(logFile, c);
  };
  child.stdout.on("data", collect);
  child.stderr.on("data", collect);
  let exitCode: number | null = null;
  let exited = false;
  const exitPromise = new Promise<void>((resolve) => {
    child.on("exit", (code) => {
      exitCode = code;
      exited = true;
      resolve();
    });
  });

  const baseUrl = `http://${listen}`;
  const deadline = Date.now() + timeoutMs;
  let outcome: "ready" | "exited" = "exited";
  while (Date.now() < deadline) {
    if (exited) break;
    try {
      const res = await fetch(`${baseUrl}/healthz`);
      if (res.ok) {
        outcome = "ready";
        break;
      }
    } catch {
      // まだ受け付けていない
    }
    await new Promise((r) => setTimeout(r, 200));
  }
  if (!exited && outcome !== "ready") {
    child.kill("SIGKILL");
    await exitPromise;
    rmSync(dir, { recursive: true, force: true });
    throw new Error(`サーバーが ${timeoutMs}ms 以内に受け付けを始めず、終了もしなかった:\n${output}`);
  }
  if (outcome === "exited") await exitPromise;
  if (outcome === "ready" && unavailableMediaRoot !== undefined) {
    rmSync(unavailableMediaRoot, { recursive: true, force: true });
    writeFileSync(unavailableMediaRoot, "");
  }

  let client: YomiClient | null = null;
  return {
    outcome,
    get exitCode() {
      return exitCode;
    },
    get output() {
      return output;
    },
    get client() {
      if (outcome !== "ready") return null;
      client ??= connect(baseUrl);
      return client;
    },
    metricsUrl: outcome === "ready" && metricsListen !== undefined ? `http://${metricsListen}${METRICS_PATH}` : null,
    async stop() {
      if (!exited) {
        child.kill("SIGTERM");
        const timer = setTimeout(() => child.kill("SIGKILL"), 10_000);
        await exitPromise;
        clearTimeout(timer);
      }
      rmSync(dir, { recursive: true, force: true });
    },
    async kill() {
      if (!exited) {
        child.kill("SIGKILL");
        await exitPromise;
      }
      rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** サーバーのバイナリのサブコマンド（緊急停止などのCLI）を、設定ファイルを書き出して実行する。 */
export async function runServerCli(config: ServerConfig, args: string[], timeoutMs = 120_000): Promise<CliResult> {
  const bin = requiredEnv("YOMI_TEST_SERVER_BIN");
  const dir = mkdtempSync(join(tmpdir(), "yomi-cli-"));
  const configPath = join(dir, "config.toml");
  // CLIは待ち受けないが、設定ファイルには必要
  writeFileSync(configPath, renderConfig(config, "127.0.0.1:0"), { mode: 0o600 });
  try {
    const child = spawn(bin, [...args, "--config", configPath], { stdio: ["ignore", "pipe", "pipe"] });
    let output = "";
    child.stdout.on("data", (c: Buffer) => (output += c.toString("utf8")));
    child.stderr.on("data", (c: Buffer) => (output += c.toString("utf8")));
    const exitCode = await new Promise<number>((resolve, reject) => {
      const timer = setTimeout(() => {
        child.kill("SIGKILL");
        reject(new Error(`CLI（${args.join(" ")}）が ${timeoutMs}ms 以内に終わらなかった:\n${output}`));
      }, timeoutMs);
      child.on("error", reject);
      child.on("exit", (code) => {
        clearTimeout(timer);
        resolve(code ?? -1);
      });
    });
    return { exitCode, output };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** 鍵のファイルにある鍵のバージョン（`v<版>:<Base64>` の行。書式は server/src/keys.rs）。 */
function keyVersions(path: string): number[] {
  return readFileSync(path, "utf8")
    .split("\n")
    .map((l) => /^\s*v(\d+):/.exec(l)?.[1])
    .filter((v): v is string => v !== undefined)
    .map(Number);
}

/**
 * 暗号化の鍵の入れ替え: 鍵のファイルを別の場所に写し、サーバーのCLIで
 * 新しい鍵を加える → 保存済みの秘密を暗号化し直す → 元からあった鍵を外す、を順に行う。
 * 写した鍵のファイルを使う設定を返す（元の鍵のファイルは変えない）。
 */
export async function rotateEncryptionKeyWithCli(config: ServerConfig): Promise<{ config: ServerConfig; result: CliResult }> {
  if (config.encryptionKeyFile === null) throw new Error("暗号化の鍵のファイルが設定されていません");
  const dir = mkdtempSync(join(tmpdir(), "yomi-key-"));
  const keyFile = join(dir, "encryption.key");
  copyFileSync(config.encryptionKeyFile, keyFile);
  chmodSync(keyFile, 0o600);
  const next: ServerConfig = { ...config, encryptionKeyFile: keyFile };
  const steps = [
    ["add-encryption-key"],
    ["reencrypt-secrets", "--yes"],
    ...keyVersions(config.encryptionKeyFile).map((v) => ["remove-encryption-key", "--version", String(v), "--yes"]),
  ];
  let output = "";
  for (const step of steps) {
    const r = await runServerCli(next, step);
    output += `$ yomi-server ${step.join(" ")}\n${r.output}\n`;
    if (r.exitCode !== 0) return { config: next, result: { exitCode: r.exitCode, output } };
  }
  return { config: next, result: { exitCode: 0, output } };
}
