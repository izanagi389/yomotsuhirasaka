// 管理者への通知のうち、まだ確認していないもの。通知の一覧と、タブの件数で共有する。
import type { AuditEntry } from "~/utils/admin";

/** `basePath` は `/organizations/{org}`。省略するとインスタンス単位。 */
export function useNotifications(basePath = "") {
  const api = useApi();
  return useFreshAsyncData(`notifications:${basePath}`, () => api.get<AuditEntry[]>(`${basePath}/notifications`));
}
