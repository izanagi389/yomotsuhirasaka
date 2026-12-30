// メールのリンクのトークンは、URL の断片（#token=…）で受け取り、読んだらすぐに URL から消す（履歴やアクセスログに残さない）。
// 消すときはルーターを通す。通さないとルーターの側の URL に残り、IdP へ移る前に覚える戻り先（useSso）にも入ってしまう。

/** 招待のリンク。`org` は、招待した組織の短い名前（組織の入口で承諾するときに使う）。 */
interface LinkParts {
  token: string | null;
  organizationSlug: string | null;
}

/** 断片にトークンがあれば `receive` に渡し、URL から消す。同じタブでリンクを開き直したとき（断片だけが変わる）も受け取る。 */
function onLink(receive: (link: LinkParts) => void) {
  const route = useRoute();
  const router = useRouter();
  async function read() {
    const { hash, path, query } = route;
    if (!hash) return;
    receive({
      token: /(?:^#|&)token=([A-Za-z0-9_-]+)/.exec(hash)?.[1] ?? null,
      organizationSlug: /(?:^#|&)org=([a-z0-9-]+)/.exec(hash)?.[1] ?? null,
    });
    await router.replace({ path, query, hash: "" });
  }
  onMounted(read);
  watch(() => route.hash, read);
}

/**
 * 招待のリンク。このタブのメモリにだけ持つので、ログインの画面へ移って戻っても、続きから承諾できる
 * （ページを読み込み直すと消える。sessionStorage などには書かない）。
 */
export function useInvitationLink() {
  const link = useState<LinkParts>("invitation:link", () => ({ token: null, organizationSlug: null }));
  onLink((l) => (link.value = l));
  const forget = () => (link.value = { token: null, organizationSlug: null });
  return { token: computed(() => link.value.token), organizationSlug: computed(() => link.value.organizationSlug), forget };
}

/** リセットのリンクのトークン。 */
export function useLinkToken() {
  const token = ref<string | null>(null);
  onLink((l) => (token.value = l.token));
  return token;
}
