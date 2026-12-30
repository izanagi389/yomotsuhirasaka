// ワークスペースの一覧で、どの組織のものを出すか（11-permissions-and-audit.md「組織」）。
// 組織が2つ以上あるときだけ選ぶ欄を出し、選んだ組織のワークスペースだけを並べる。1つだけなら、今までと同じ見え方にする。
// 選んだ組織はこのブラウザにだけ覚える（サーバーには送らない）。

const KEY = "yomi:organization";

function stored(): string | null {
  try {
    return localStorage.getItem(KEY);
  } catch {
    return null;
  }
}

/** 最後に選んだ組織。もう所属していない組織のこともあるので、使う側で一覧と照合する。 */
export function usePreferredOrganization() {
  const preferred = useState<string | null>("organization:preferred", () => (import.meta.client ? stored() : null));

  function prefer(id: string) {
    preferred.value = id;
    try {
      localStorage.setItem(KEY, id);
    } catch {
      // 覚えられなくても、この画面には反映する
    }
  }

  return { preferred, prefer };
}

export async function useOrganizationScope() {
  const { me } = useAuth();
  const { preferred, prefer } = usePreferredOrganization();
  // サーバー管理者は、所属していない組織のワークスペースも使えるので、すべての組織から選ぶ
  const { data, error } = await (me.value?.isServerAdmin ? useManagedOrganizations() : useOwnOrganizations());
  // SSO必須のために今のログインでは届かない組織は、選んでも中身を見られないので、選ぶ欄に出さない（SsoRequiredNotice で案内する）
  const organizations = computed(() => data.value?.filter((o) => !("ssoSignInRequired" in o && o.ssoSignInRequired)));
  /** 届かない組織しかないか。 */
  const allClosed = computed(() => !!data.value?.length && organizations.value?.length === 0);

  /** 今見ている組織。一覧を取れなかったとき（と、どの組織にも所属していないとき）だけ null。 */
  const current = computed(() => organizations.value?.find((o) => o.id === preferred.value) ?? organizations.value?.[0] ?? null);
  const selectable = computed(() => (organizations.value?.length ?? 0) > 1);
  /** 今見ている組織に、ワークスペースを作れるか。 */
  const canCreate = computed(() => {
    if (me.value?.isServerAdmin) return true;
    return !!current.value && "isAdmin" in current.value && current.value.isAdmin;
  });

  return { organizations, allClosed, error, current, selectable, canCreate, select: prefer };
}
