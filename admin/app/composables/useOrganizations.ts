// 組織の一覧。画面の出し分けにだけ使う（権限の判断はサーバーがリクエストのたびに行う）。
import type { OrganizationInfo, OwnOrganization } from "~/utils/organization";

/** 本人が所属する組織（組織の入口のセッションでは、その組織だけ）。 */
export function useOwnOrganizations() {
  const api = useApi();
  return useFreshAsyncData("organizations:own", () => api.get<OwnOrganization[]>("/me/organizations"));
}

/**
 * 設定を変えられる組織（サーバー管理者はすべて、ほかの人は自分が管理者の組織）。
 * 多要素認証を設定していないサーバー管理者は一覧を取れない（mfa_required）。そのときは空として扱う。
 */
export function useManagedOrganizations() {
  const api = useApi();
  return useFreshAsyncData("organizations:managed", () =>
    api.get<OrganizationInfo[]>("/organizations").catch((e: unknown) => {
      if (e instanceof ApiError && e.code === "mfa_required") return [];
      throw e;
    }),
  );
}
