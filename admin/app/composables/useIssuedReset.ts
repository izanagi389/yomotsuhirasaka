// パスワード・多要素認証のリセットの発行（Q104）。所属者の画面・組織の設定・サーバーの管理で共有する。
// 発行したリンクは本人にメールで届く。SMTP がなければ、応答のリンクを一度だけ表示する（IssuedReset.vue）。
import type { Ref } from "vue";

import type { Issued } from "~/utils/admin";

export type ResetKind = "password" | "mfa";
export interface IssuedReset {
  email: string;
  kind: ResetKind;
  result: Issued;
}

/**
 * 失敗は `issueError` に入る。ほかの操作と同じ欄にエラーを出す画面は、その ref を渡す（前の操作のエラーを残さない）。
 * `usersPath` は、利用者のIDの手前までのパス（例: `/workspaces/{ws}/members`）。
 */
export function useIssuedReset(usersPath: () => string, issueError: Ref<unknown> = ref(null)) {
  const { t } = useI18n();
  const api = useApi();
  const { confirm } = useConfirm();
  const issued = ref<IssuedReset | null>(null);
  const issuing = ref(false);

  async function issueReset(user: { id: string; email: string }, kind: ResetKind) {
    const password = kind === "password";
    const ok = await confirm({
      title: t(password ? "confirmations.passwordReset.title" : "confirmations.mfaReset.title", { email: user.email }),
      description: t(password ? "confirmations.passwordReset.description" : "confirmations.mfaReset.description"),
      confirmLabel: t(password ? "members.issuePasswordReset" : "members.issueMfaReset"),
    });
    if (!ok) return;
    issuing.value = true;
    issueError.value = null;
    issued.value = null;
    try {
      const result = await api.post<Issued>(`${usersPath()}/${user.id}/${password ? "password-reset" : "mfa-reset"}`);
      issued.value = { email: user.email, kind, result };
    } catch (e) {
      issueError.value = e;
    } finally {
      issuing.value = false;
    }
  }

  return { issued, issueError, issuing, issueReset };
}
