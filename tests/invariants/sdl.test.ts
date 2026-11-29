// 配信APIの SDL の書き出しの約束: INV-SCH-10
//
// - CLI（`yomi schema sdl`）が、サーバーに問い合わせずにテンプレートから書き出した SDL を、同じテンプレートを
//   デプロイしたサーバーの配信APIのスキーマと比べる（02-schema-and-delivery-api.md「SDL の書き出し」）。
// - サーバーのスキーマは、開発モードの配信APIのイントロスペクションで取り出す。本番モードではイントロスペクションが
//   無効なので（INV-GQL-04）、他のテストと共有しない新しいインスタンスを、開発モードで起動して使う。
// - 比べるときは、どちらも graphql-js で読み、型とフィールドを名前の順に並べ替えてから書き出し直す（並びの順と書式の
//   違いは問わない。型・フィールド・引数・説明・既定値は一致しなければならない）。
// - 確かめるテンプレートは、同梱の見本（blog・docs・news）と、すべての型のフィールドを持つテスト用のもの。

import { randomUUID } from "node:crypto";
import { buildClientSchema, buildSchema, getIntrospectionQuery, lexicographicSortSchema, printSchema, type IntrospectionQuery } from "graphql";
import { expect } from "vitest";
import { inv } from "./support/inv.js";
import { driver } from "./support/driver.js";
import { expectSuccess } from "./support/assert.js";

const normalized = (schema: ReturnType<typeof buildSchema>) => printSchema(lexicographicSortSchema(schema));

inv("inv_sch_10", "CLIが書き出す配信APIのSDLは、同じテンプレートをデプロイしたサーバーの配信APIのスキーマと一致する", async () => {
  const iso = await driver.createIsolatedInstance();
  const server = await driver.startServer({ ...iso.config, production: false, devMode: true });
  try {
    expect(server.outcome, `開発モードのサーバーが起動しない:\n${server.output}`).toBe("ready");
    const yomi = server.client!;
    const session = await yomi.login(iso.serverAdmin);
    const token = await yomi.deployToken(session, iso.serverAdmin);

    for (const { name, dir } of driver.sdlTemplateDirs()) {
      const deployed = await driver.deployTemplateFolder(yomi.baseUrl, token, dir);
      expect(deployed.exitCode, `${name} をデプロイできない:\n${deployed.output}`).toBe(0);

      // サーバーの配信APIのスキーマ（開発モードのイントロスペクション）
      await yomi.reauthenticate(session, iso.serverAdmin);
      const { id } = await yomi.createWorkspace(session, `sdl-${name}-${randomUUID().slice(0, 6)}`, { template: name });
      const admin = await yomi.createMember(session, id, "admin");
      const adminSession = await yomi.login(admin);
      await yomi.reauthenticate(adminSession, admin);
      const readKey = await yomi.createApiKey(adminSession, id, ["read"]);
      const res = await yomi.deliveryAdHocRaw(id, readKey.secret, { kind: "text", text: getIntrospectionQuery({ descriptions: true }) });
      expectSuccess(res, `${name} の配信APIのイントロスペクション（開発モード）`);
      const body = JSON.parse(res.text) as { data?: IntrospectionQuery; errors?: unknown };
      expect(body.errors, `${name} のイントロスペクションがエラーを返した: ${res.text.slice(0, 500)}`).toBeUndefined();
      const fromServer = normalized(buildClientSchema(body.data!));

      // CLI が書き出す SDL（サーバーに問い合わせない）
      const exported = await driver.exportSdl(dir);
      expect(exported.result.exitCode, `${name} の SDL を書き出せない:\n${exported.result.output}`).toBe(0);
      expect(exported.sdl, `${name} の SDL のファイルがない`).not.toBeNull();
      const fromCli = normalized(buildSchema(exported.sdl!));

      expect(fromCli, `${name}: CLI が書き出した SDL が、サーバーの配信APIのスキーマと一致しない`).toBe(fromServer);
    }
  } finally {
    await server.stop();
  }
}, 600_000);
