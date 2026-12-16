// 外部のOIDC/SSO（13-security.md「OIDC/SSO」）。IdPへはページごと移動し、戻り先は /sso/complete。
//
// - IdPへ移動する前に、戻った後に開く画面（この管理画面の中のパス）を sessionStorage に覚えておく。
// - 組織の入口（/login?org=<短い名前>）でログインしたら、その名前も覚えておく。失敗したときやログアウトしたときに、
//   同じ入口の画面へ戻すため（パスワードのない人は、ふつうのログインの画面からは入れない）。
// - IdPから戻ったら、サーバーが /admin/sso/complete?purpose=…[&error=…] へ転送する（pages/sso/complete.vue）。

const RETURN_KEY = "yomi:sso:return";
const LOGIN_PATH = "/session/oidc/start";
const ORGANIZATION_KEY = "yomi:sso:organization";
const SESSION_KEY = "yomi:sso:session-organization";

export interface SsoInfo {
  enabled: boolean;
  displayName?: string;
}

/** この管理画面の中のパスだけを戻り先にする（別のサイトへの転送に使わせない）。 */
export function safeReturnPath(path: unknown): string | null {
  return typeof path === "string" && path.startsWith("/") && !path.startsWith("//") && !path.startsWith("/\\") ? path : null;
}

export function takeSsoReturn(): string | null {
  try {
    const v = sessionStorage.getItem(RETURN_KEY);
    sessionStorage.removeItem(RETURN_KEY);
    return safeReturnPath(v);
  } catch {
    return null;
  }
}

/** このタブで最後に使った入口を覚える。組織の入口でなければ、前に覚えたものを消す。 */
export function rememberLoginEntrance(organizationSlug: string | null): void {
  try {
    if (organizationSlug) sessionStorage.setItem(ORGANIZATION_KEY, organizationSlug);
    else sessionStorage.removeItem(ORGANIZATION_KEY);
  } catch {
    // 覚えられなければ、ふつうのログインの画面へ戻す
  }
}

function readEntrance(key: string): string | null {
  try {
    return sessionStorage.getItem(key);
  } catch {
    return null;
  }
}

/** SSOでのログインが済んだら、どの入口のセッションかを覚える（始めただけで取りやめたログインとは分ける）。 */
export function rememberSessionEntrance(): void {
  const org = readEntrance(ORGANIZATION_KEY);
  try {
    if (org) sessionStorage.setItem(SESSION_KEY, org);
    else sessionStorage.removeItem(SESSION_KEY);
  } catch {
    // 覚えられなければ、できない操作はサーバーが断ったときに知らせる
  }
}

/**
 * 組織の入口のセッションか（できない操作を先に知らせるためだけに使う。判断はサーバー）。
 * 入口はログインしたタブで覚えている。状態を変える操作ができるのも、CSRF トークンを受け取ったそのタブだけ。
 */
export const inOrganizationSession = (me: { sso: boolean } | null): boolean => !!me?.sso && readEntrance(SESSION_KEY) !== null;

/** ログインの画面の行き先。最後に組織の入口を使っていれば、その入口。`next` はログインの後に開く画面。 */
export function loginLocation(next?: string): { path: string; query: Record<string, string> } {
  const org = readEntrance(ORGANIZATION_KEY);
  return { path: "/login", query: { ...(org ? { org } : {}), ...(next && next !== "/" ? { next } : {}) } };
}

/** ログインの開始のAPIに渡す値。`organizationSlug` があれば、その組織の入口。 */
interface LoginRequest {
  organizationSlug?: string;
  invitationToken?: string;
}

export function useSso() {
  const info = useState<SsoInfo | null>("sso:info", () => null);
  const api = useApi();

  async function load(): Promise<SsoInfo> {
    if (!info.value) {
      try {
        info.value = await api.get<SsoInfo>("/session/oidc", { noReauth: true });
      } catch {
        info.value = { enabled: false };
      }
    }
    return info.value;
  }

  /** 組織の入口でSSOが使えるか（組織がないときも、IdPが未設定のときも false）。 */
  async function organizationEnabled(slug: string): Promise<boolean> {
    return (await api.get<SsoInfo>(`/session/oidc?org=${encodeURIComponent(slug)}`, { noReauth: true })).enabled;
  }

  /** SSOでのログイン（または招待の承諾）を始める。 */
  async function startLogin(request: LoginRequest, returnTo: string): Promise<void> {
    rememberLoginEntrance(request.organizationSlug ?? null);
    await start(LOGIN_PATH, request, returnTo);
  }

  /** SSOを始め、IdPへ移動する。`path` は開始のAPI、`returnTo` は戻った後に開く画面。 */
  async function start(path: string, body: unknown, returnTo: string | null): Promise<void> {
    const res = await api.post<{ authorizationUrl: string }>(path, body, { noReauth: path === LOGIN_PATH });
    try {
      if (returnTo) sessionStorage.setItem(RETURN_KEY, returnTo);
      else sessionStorage.removeItem(RETURN_KEY);
    } catch {
      // 覚えられなければ、戻った後はホームを開く
    }
    window.location.assign(res.authorizationUrl);
  }

  return { info, load, start, startLogin, organizationEnabled };
}
