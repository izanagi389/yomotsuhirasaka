// 組織のOIDCの接続先（組織の擬似IdP）の準備。organizations.test.ts と sso-required.test.ts で使う。

import { randomBytes } from "node:crypto";
import { expectSuccess } from "./assert.js";
import { asSession } from "./driver.js";
import { env } from "./env.js";
import { startOidcIdp, type MockIdp } from "./oidc-idp.js";
import type { OrganizationFixture, World } from "./world.js";

/** 組織の接続先に設定するクライアントID。 */
export const ORGANIZATION_CLIENT_ID = "yomi-inv-org";

/** 組織 X のIdPを起動し、X の接続先に設定して、X にドメインを割り当てる。 */
export async function connectIdp(w: World, x: OrganizationFixture, domain: string): Promise<MockIdp> {
  const { yomi, serverAdmin, serverAdminSession } = w;
  const port = env.oidc.port + 1;
  const client = { clientId: ORGANIZATION_CLIENT_ID, clientSecret: randomBytes(24).toString("hex") };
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
