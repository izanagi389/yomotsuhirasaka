// 組織のSSO必須の例外（13-security.md「SSO必須」、INV-ORG-14・16）。組織の設定の「シングルサインオン」「招待」「管理者」「所属者」で共有する。
import type { SsoExemption, SsoExemptions } from "~/utils/organization";

/**
 * SSO必須の設定と例外を変えられそうか。組織の入口でログインした管理者と、サーバー管理者。
 * 組織の入口のセッションが届くのは入口の組織だけなので、どの組織かは確かめない。画面の出し分けだけに使う（判断はサーバー）。
 */
export function useSsoManager() {
  const { me } = useAuth();
  const viaEntrance = computed(() => inOrganizationSession(me.value));
  return { viaEntrance, canManage: computed(() => viaEntrance.value || !!me.value?.isServerAdmin) };
}

export function useSsoExemptions(organizationId: string) {
  const api = useApi();
  const path = `/organizations/${organizationId}/sso-exemptions`;
  const { data, error, refresh } = useFreshAsyncData(`sso-exemptions:${organizationId}`, () => api.get<SsoExemptions>(path));
  const { canManage } = useSsoManager();

  const set = (userId: string, days: number) => api.put(`${path}/${userId}`, { expiresAt: rfc3339InDays(days) });

  /** 取り消す。ほかの管理者が先に取り消したか、期限が切れていれば、何もしない。 */
  async function revoke(userId: string): Promise<void> {
    try {
      await api.del(`${path}/${userId}`);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 404)) throw e;
    }
  }

  return { data, error, refresh, canManage, set, revoke };
}

/** 管理者や所属者を外す前に、その人が最後に決めた例外を見直す。既定では、すべて取り消す。 */
export function useSsoExemptionReview(organizationId: string) {
  const { data, error, refresh, canManage, revoke } = useSsoExemptions(organizationId);
  const reviewed = ref<SsoExemption[]>([]);
  const chosen = ref<string[]>([]);
  /** 人はもう外したか（例外の取り消しだけが残っているとき、外す操作を繰り返さないため）。 */
  const removed = ref(false);

  /** 一覧を読み直して、見直すものを選ぶ。読めなければ失敗にする（見直さないまま外させない）。 */
  async function review(userId: string): Promise<void> {
    removed.value = false;
    await refresh();
    if (error.value) throw error.value;
    // 外す本人が例外なら、組織から外れると例外も消える
    reviewed.value = (data.value?.exemptions ?? []).filter((e) => e.designatedBy === userId);
    chosen.value = canManage.value ? reviewed.value.map((e) => e.userId) : [];
  }

  /**
   * 人を外し、選んだ例外を取り消す。途中で失敗しても、もう一度呼べば続きから行う。
   * 外せなかったときに例外だけを消さないよう、先に外す。自分を外すときは、外した後では取り消せないので、先に取り消す。
   */
  async function removeAndRevoke(remove: () => Promise<unknown>, self: boolean): Promise<void> {
    if (self) await revokeChosen();
    if (!removed.value) {
      await remove();
      removed.value = true;
    }
    if (!self) await revokeChosen();
  }

  async function revokeChosen(): Promise<void> {
    if (chosen.value.length === 0) return;
    for (const userId of chosen.value) await revoke(userId);
    await refresh();
  }

  return { reviewed, chosen, removed, canManage, review, removeAndRevoke };
}
