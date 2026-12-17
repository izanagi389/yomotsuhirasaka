// サイトのサーバーが持つ、CMSから取ったもののキャッシュ（Q145）。CMSのWebhookを受けたら消す（Q146）。
// サイトのサーバーが複数のプロセスで動くときは、Webhookを受けたプロセスだけが消える。ほかのプロセスは、保持する時間（ttl）の後に取り直す。

/** 保持する時間（ミリ秒）。Webhookが届かなかったときの取り直しの間隔でもある。 */
export const TTL_MS = 5 * 60 * 1000;

const entries = new Map<string, { value: unknown; at: number }>();

/** 取っている途中のもの。同じものを同時に何度も取りに行かないように、終わるまで共有する。 */
const loading = new Map<string, Promise<unknown>>();

/** 消した回数。取っている途中に消されたら、その結果は古いかもしれないので入れない。 */
let generation = 0;

/** キャッシュにあればそれを、なければ load の結果を入れて返す。load が失敗したら、古い値があればそれを返す。 */
export async function cached<T>(key: string, load: () => Promise<T>, now: number = Date.now()): Promise<T> {
  const hit = entries.get(key);
  if (hit && now - hit.at < TTL_MS) return hit.value as T;
  const running = loading.get(key);
  if (running) return running as Promise<T>;
  const promise = refresh(key, load, now).finally(() => {
    // 途中で消された後に始まった、次の取得は消さない
    if (loading.get(key) === promise) loading.delete(key);
  });
  loading.set(key, promise);
  return promise;
}

async function refresh<T>(key: string, load: () => Promise<T>, now: number): Promise<T> {
  const startedAt = generation;
  try {
    const value = await load();
    if (startedAt === generation) entries.set(key, { value, at: now });
    return value;
  } catch (e) {
    const old = entries.get(key);
    if (old) return old.value as T;
    throw e;
  }
}

/** すべて消す（CMSの記事の状態が変わったとき）。 */
export function clearAll(): void {
  entries.clear();
  loading.clear();
  generation += 1;
}
