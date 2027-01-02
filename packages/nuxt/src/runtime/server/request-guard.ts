// 検索と回答のルートが受け付けるリクエストを確かめる（Nitro に依存しない）。
// ほかのサイトのページが、開いた人のブラウザからこのルートを呼ぶと、その人の回数とワークスペースの予算が減る。
// - 本文は JSON（`Content-Type: application/json`）だけ。フォームや、事前確認（プリフライト）なしで送れる形の本文を断る
// - ブラウザが付ける `Sec-Fetch-Site` が、同じオリジン以外を示すものは断る。付けないブラウザとサーバーからの呼び出しは通す

/** 断る理由に応じた状態コード。 */
export type RefusedStatus = 403 | 415;

/** 受け付けないリクエストなら状態コード、受け付けるなら null。ヘッダーの名前は小文字。 */
export function refusedStatus(headers: Record<string, string | undefined>): RefusedStatus | null {
  const site = headers["sec-fetch-site"];
  if (site !== undefined && site.trim().toLowerCase() !== "same-origin") return 403;
  const type = (headers["content-type"] ?? "").split(";")[0]?.trim().toLowerCase();
  return type === "application/json" ? null : 415;
}
