# API だけで連携する

Nuxt 以外のフレームワーク（Next.js、Astro、Vite で作る Vue や React のサイトなど）では、連携部品を使わずに、HTTP の API だけで CMS とつなぎます。この章では、そのやりとりを HTTP の形で説明し、フレームワークごとの短い例を載せます。Nuxt を使うなら、[Nuxtモジュール](nuxt-module.md) がこの章の内容をすべて扱います。

**配信 API と回答 API を呼ぶのは、サイトのサーバー（またはビルド）だけです。ブラウザから直接呼ばせないでください。** キーをブラウザに渡すことになるうえ、CMS の回数の制限と予算を訪問者が直接使えてしまいます。ブラウザに見せたいデータは、ビルドのときに HTML や JSON にするか、自分のサーバーで中継します。

例のコードは、同梱の見本のテンプレート `blog` のコンテンツタイプ `post`（題名 `title`、スラッグ `slug`、本文 `body` など）を使います。

## 全体の形

| いつ | どこで | すること | 使うキー |
|---|---|---|---|
| ビルドのとき | CI のビルド | クエリを登録する | 登録用（`register`） |
| ビルドのとき、または閲覧のとき | ビルド、サイトのサーバー | 登録したクエリを実行する | 読み取り用（`read`） |
| 編集者がプレビューを開いたとき | サイトのサーバー | プレビュー用トークンを確かめ、下書きを取る | 読み取り用 |
| 記事が変わったとき | サイトのサーバー | Webhook を受けて、サイトのキャッシュを消す | Webhook の署名の秘密 |
| 訪問者が質問したとき | サイトのサーバー | 回答を SSE で中継する | 回答用（`answer`） |

キーの発行は [最初のサイトを作るまでの流れ](getting-started.md#4-配信apiのキーを発行する) を見てください。例のコードは、次の環境変数を読みます。

| 環境変数 | 置く場所 | 内容 |
|---|---|---|
| `YOMI_URL` | ビルド、サイトのサーバー | CMS の URL（例: `https://yomi.example.com`） |
| `YOMI_WORKSPACE_ID` | ビルド、サイトのサーバー | ワークスペースの ID |
| `YOMI_REGISTER_KEY` | ビルドだけ | 登録用のキー |
| `YOMI_READ_KEY` | ビルド（SSG）、サイトのサーバー | 読み取り用のキー |
| `YOMI_WEBHOOK_SECRET` | サイトのサーバー | Webhook の署名の秘密。入れ替え中はカンマで区切って新旧の両方を書く |
| `YOMI_ANSWER_KEY` | サイトのサーバー | 回答用のキー（回答を使うときだけ） |

どの値も、ブラウザ向けのバンドルに入る設定（`NEXT_PUBLIC_`、`PUBLIC_`、`VITE_` で始まる名前など）に置かないでください。

## クエリを登録する

本番の配信 API は、登録済みのクエリだけを実行します。クエリは1ファイル1つで `yomi/queries/<名前>.graphql` に置き、ビルドの前に登録します。

```graphql
# yomi/queries/postBySlug.graphql
query ($slug: String!, $locale: String!) {
  postBySlug(slug: $slug, locale: $locale) {
    id slug title summary url publishedAt bodyHtml
    thumbnail { url width height alt decorative }
  }
}
```

```graphql
# yomi/queries/postList.graphql
query ($locale: String!, $offset: Int) {
  postList(locale: $locale, limit: 50, offset: $offset) { slug title url publishedAt }
}
```

登録は `POST /ws/{ワークスペースID}/graphql/queries` に `{ "query": "…" }` を送ります。応答の `id` が、実行のときに使う ID です。ID はクエリの文の SHA-256 なので、同じ文なら何度登録しても同じ ID になります。

```js
// scripts/yomi-register.mjs（ビルドの前に実行する。例: "prebuild": "node scripts/yomi-register.mjs"）
import { readFileSync, readdirSync, writeFileSync } from "node:fs";

const dir = "yomi/queries";
const ids = {};
for (const file of readdirSync(dir).filter((f) => f.endsWith(".graphql"))) {
  const res = await fetch(`${process.env.YOMI_URL}/ws/${process.env.YOMI_WORKSPACE_ID}/graphql/queries`, {
    method: "POST",
    headers: { Authorization: `Bearer ${process.env.YOMI_REGISTER_KEY}`, "Content-Type": "application/json" },
    body: JSON.stringify({ query: readFileSync(`${dir}/${file}`, "utf8") }),
    redirect: "error",
  });
  if (!res.ok) throw new Error(`cannot register ${file}: HTTP ${res.status}`);
  ids[file.replace(/\.graphql$/, "")] = (await res.json()).id;
}
writeFileSync("yomi/queries.json", `${JSON.stringify(ids, null, 2)}\n`);
```

- 深さや複雑さの上限を超えるクエリ、テンプレートにないフィールドを使うクエリは、登録のときに断られます（[配信API の上限](delivery-api.md#上限)）。
- SSR のサイトも、閲覧のたびではなく、ビルドやデプロイのときに登録します。

## クエリを実行する

登録したクエリは `GET /ws/{ワークスペースID}/graphql?id=…&variables=…` で実行します（`variables` は JSON の文字列）。応答は GraphQL の `{ "data": …, "errors": [ … ] }` です。次の関数を、サイトのサーバーとビルドの中だけで使います。

```js
// yomi.mjs（サイトのサーバーとビルドの中だけで使う。ブラウザ向けのバンドルに入れない）
import ids from "./yomi/queries.json" with { type: "json" };

/** 登録したクエリを実行して、data を返す。previewToken はプレビューのときだけ渡す。 */
export async function yomiQuery(name, variables = {}, { previewToken } = {}) {
  const url = new URL(`${process.env.YOMI_URL}/ws/${process.env.YOMI_WORKSPACE_ID}/graphql`);
  url.searchParams.set("id", ids[name]);
  url.searchParams.set("variables", JSON.stringify(variables));
  const res = await fetch(url, {
    headers: {
      Authorization: `Bearer ${process.env.YOMI_READ_KEY}`,
      ...(previewToken ? { "X-Yomi-Preview-Token": previewToken } : {}),
    },
    ...(previewToken ? { cache: "no-store" } : {}),
    redirect: "error",
    signal: AbortSignal.timeout(15_000),
  });
  const body = await res.json().catch(() => null);
  if (!res.ok || body?.errors?.length) throw new Error(`the CMS refused the query ${name} (HTTP ${res.status})`);
  return body.data;
}
```

- キーは `Authorization` ヘッダーでだけ送ります。URL に入れると断られます（`credential_in_url`）。
- 非公開・削除された記事は返りません（1件なら `null`）。サイトは 404 にしてください。
- 一覧は、コンテンツタイプの `listLimit` を超える件数を1回では返しません。全件が要るときは `offset` を進めて取ります。クエリの `limit` は `listLimit` 以下にしてください（例のコードは、返った件数が `limit` より少なければ終わりとみなします）。
- 回数の制限を超えると 429 と `Retry-After` が返ります。**SSR のサイトは、必ずサイトの側でキャッシュしてください**（[キャッシュについて](getting-started.md#キャッシュについて)）。

型が欲しいときは、[`yomi schema sdl`](templates-and-cli.md#配信apiの-sdl-の書き出し) で書き出した SDL と、好きな道具（GraphQL Code Generator など）で、クエリの結果の型を作れます。本番の配信 API はイントロスペクションに答えないので、SDL はこのコマンドで作ります。

## 本文を描く

本文（`richtext`）のフィールドは、3つの形で取れます。フィールドの名前が `body` なら次のとおりです。

| フィールド | 形 | 向いている使い方 |
|---|---|---|
| `bodyHtml` | 構造だけの HTML | そのまま描く |
| `body` | Tiptap の JSON | 部品ごとに自分で描く |
| `bodyMarkdown` | Markdown | 外部に渡す、全文を別の形にする |

`bodyHtml` は、CMS が公開のときに作った HTML です。

- 要素は `p`、`h2`〜`h6`、`ul`・`ol`・`li`、`blockquote`、`pre`・`code`、`strong`・`em`・`a`、`img`、`hr`、`br` などです。**クラスもスタイルも付きません**（例外は、コードのかたまりの `class="language-…"` と、カスタムノードの変換関数が付けたもの）。見た目はサイトの CSS で決めます。
- 文字はすべてエスケープ済みで、リンクの URL は CMS の規則（http、https など）で確かめてあります。リンクには `rel="noopener noreferrer"` が付きます。
- 画像の URL は、配信のときのメディアの URL です。GIF のほかは、縮めた WebP の `srcset` と `sizes` も付きます。メディアが削除されていれば、`src` は空になります。
- 見出しには、CMS が振った固定のアンカー ID が `id` に付きます。`_` で始まる名前と `teleports` は Nuxt などが使うので、`id` に付けません。JSON から自分で描くときも、同じ名前を `id` にしないでください。
- 埋め込み（動画など）は、元の URL へのリンク（`<p><a href="…">…</a></p>`）になります。iframe にしたいときは、JSON を使って自分で描いてください。
- テンプレートのカスタムノードは、HTML への変換関数（`toHtml`）があればその結果、なければ `<div data-node="ノードの名前">`（インラインのものは `<span>`）に Markdown 版の文字を入れたものです。`data-node` の印で探して置き換えられます。

`bodyHtml` は、各フレームワークの「HTML をそのまま入れる」機能（`dangerouslySetInnerHTML`、`set:html`、`v-html` など）で入れます。**そうしてよいのは、配信 API から受け取った `bodyHtml` だけです。** 訪問者の入力や、ほかの文字列を混ぜないでください。JSON から自分で描くときは、すべての文字列をエスケープし、リンクの URL を確かめてください。

## プレビュー

編集者が管理画面で「プレビュー」を押すと、ブラウザが `<サイトのオリジン><プレビュー用のパス>?token=<プレビュー用トークン>` を開きます。オリジンとパスは、ワークスペースの管理者が「管理」→「設定」の「プレビューを許すサイト」と「サイトのプレビュー用のパス」に設定します（例: `https://example.com` と `/preview`）。

サイトのサーバーは、次のように受けます。

1. `GET /ws/{ワークスペースID}/preview` に、読み取り用のキーと `X-Yomi-Preview-Token: <トークン>` を付けて送り、トークンを確かめます。有効なら 200 で `{ "entryId": "…", "url": "…" | null, "expiresAt": "…" }` が返ります。
2. トークンを HttpOnly のクッキーに入れ、記事の URL のパスへリダイレクトします。**トークンを URL に残さないでください。**
3. クッキーがあるあいだは、記事を取るときに `X-Yomi-Preview-Token` を付けます。対象の記事だけが下書きで返ります（1件を取るクエリだけ）。
4. プレビューの応答は、**サイトのキャッシュにも CDN にも載せないでください**（`Cache-Control: private, no-store`）。

```js
// preview.mjs: GET /preview?token=…（Web 標準の Request と Response。フレームワークのルートから呼ぶ）
export async function startPreview(request) {
  const token = new URL(request.url).searchParams.get("token") ?? "";
  const res = await fetch(`${process.env.YOMI_URL}/ws/${process.env.YOMI_WORKSPACE_ID}/preview`, {
    headers: { Authorization: `Bearer ${process.env.YOMI_READ_KEY}`, "X-Yomi-Preview-Token": token },
    redirect: "error",
  });
  if (!res.ok) return new Response("This preview link is not valid.", { status: 401, headers: { "Cache-Control": "no-store" } });
  const { url, expiresAt } = await res.json();
  const maxAge = Math.min(600, Math.max(0, Math.floor((Date.parse(expiresAt) - Date.now()) / 1000)));
  const target = url ? new URL(url) : null;
  const path = target ? `${target.pathname}${target.search}` : "/";
  return new Response(null, {
    status: 302,
    headers: {
      Location: path.startsWith("//") ? "/" : path, // 別のホストへは飛ばさない
      "Set-Cookie": `yomi_preview=${token}; Max-Age=${maxAge}; Path=/; HttpOnly; Secure; SameSite=None; Partitioned`,
      "Cache-Control": "no-store",
      "Referrer-Policy": "no-referrer",
    },
  });
}
```

- クッキーに入れるのは、CMS で確かめたトークンだけです。
- 管理画面のライブプレビューは、サイトを iframe の中で開きます。そのため、クッキーに `SameSite=None` と `Partitioned` を付けています。対応しないブラウザでは、プレビューを別のタブで開いてもらいます。
- プレビューを抜けるルート（クッキーを消す）も用意してください。
- 編集のたびに iframe を自動で読み直す仕組みは、Nuxt モジュールだけが持っています。ほかのフレームワークでは、編集者がページを読み直します。

## Webhook でキャッシュを消す

記事の公開・更新・非公開・削除などは、Webhook で知らされます。署名の確かめ方と、そのまま使える関数 `verifyWebhook` は [Webhookの受け方と署名の書式](webhooks.md) にあります。確かめたら、サイトのキャッシュを消して、すぐに 2xx を返してください。

| サイトの形 | 受けたときにすること |
|---|---|
| SSG | ホスティングのビルドのフック（Deploy Hook など）を呼んで、作り直す |
| ISR | 該当するページを作り直させる（Next.js なら `revalidatePath`） |
| SSR とサーバーのキャッシュ | サーバーのキャッシュと、CDN のキャッシュを消す |

本文の内容は Webhook に入っていません。必要なら、受けた後に配信 API で取り直します。

## 回答を中継する

チャットボットの回答は、サイトのサーバーで受けて SSE のまま中継します。ルールは [回答API の「自分で中継する」](answer-api.md#自分で中継する) にあります。特に次を守ってください。

- `cached` をクエリで選ばない（訪問者に渡さない）。
- CMS のエラーのメッセージを渡さず、コードだけを渡す。
- 訪問者ごとの識別子（IP アドレスのハッシュ）を `visitorId` に渡し、サイトの側でも回数を制限する。
- JSON でないリクエストと、ほかのオリジンのページからのリクエストを断る。
- 応答をキャッシュしない。

回答 API の `answerStream` のクエリ（[回答API](answer-api.md#呼び方) の `AskStream`）を `yomi/queries/askStream.graphql` として登録しておきます。CMS には `POST /ws/{ワークスペースID}/graphql` に `{ "id": "…", "variables": { … } }` を `Accept: text/event-stream` で送ります。返る SSE は、`event: next` の `data` に GraphQL の応答が入り、最後に `event: complete` が来ます。

```js
// POST /api/answer（本文は { "question": "…", "locale": "ja" }）。呼ぶ前に、訪問者ごとの回数を自分で制限する
import { createHmac } from "node:crypto";
import ids from "./yomi/queries.json" with { type: "json" };

export async function relayAnswer(request, visitorIp) {
  // ほかのサイトのページからの呼び出しを断る
  const site = request.headers.get("sec-fetch-site");
  const isJson = request.headers.get("content-type")?.split(";")[0].trim().toLowerCase() === "application/json";
  if (!isJson || (site !== null && site !== "same-origin")) {
    return Response.json({ code: "ANSWER_FAILED" }, { status: isJson ? 403 : 415, headers: { "Cache-Control": "no-store" } });
  }
  const { question, locale } = await request.json();
  const visitor = createHmac("sha256", process.env.YOMI_ANSWER_KEY).update(visitorIp).digest("hex");
  const res = await fetch(`${process.env.YOMI_URL}/ws/${process.env.YOMI_WORKSPACE_ID}/graphql`, {
    method: "POST",
    headers: { Authorization: `Bearer ${process.env.YOMI_ANSWER_KEY}`, Accept: "text/event-stream", "Content-Type": "application/json" },
    body: JSON.stringify({ id: ids.askStream, variables: { q: String(question), locale: String(locale), visitor } }),
    redirect: "error",
    signal: request.signal,
  });
  if (!res.ok || !res.headers.get("content-type")?.startsWith("text/event-stream")) {
    const status = res.status === 429 ? 429 : 502;
    return Response.json({ code: status === 429 ? "RATE_LIMITED" : "ANSWER_FAILED" }, { status, headers: { "Cache-Control": "no-store" } });
  }
  let rest = "";
  const events = new TransformStream({
    transform(chunk, out) {
      const blocks = (rest + chunk).split("\n\n");
      rest = blocks.pop();
      for (const block of blocks) {
        const lines = block.split("\n");
        if (!lines.includes("event: next")) continue;
        const { data, errors } = JSON.parse(lines.filter((l) => l.startsWith("data:")).map((l) => l.slice(5)).join("\n"));
        // エラーはコードだけ。ほかは answerStream の中身（__typename で見分ける）をそのまま渡す
        const event = errors?.length ? { error: errors[0].extensions?.code ?? "ANSWER_FAILED" } : data?.answerStream;
        if (event) out.enqueue(`data: ${JSON.stringify(event)}\n\n`);
      }
    },
  });
  const body = res.body.pipeThrough(new TextDecoderStream()).pipeThrough(events).pipeThrough(new TextEncoderStream());
  return new Response(body, { headers: { "Content-Type": "text/event-stream; charset=utf-8", "Cache-Control": "no-store" } });
}
```

ブラウザは、自分のサイトの `/api/answer` を `fetch` で呼び（`Content-Type: application/json` を付けます）、ストリームを読みます。回答の本文は Markdown なので、**表示する前に必ずエスケープしてください。** `YomiAnswerFinal` が届いたら、それまでの本文をその本文で置き換えます。

## サイトマップを作る

`sitemap.xml` は、配信 API の [`sitemap`](delivery-api.md#サイトマップ) で公開中の記事を取り、サイトの側で作ります。

```graphql
# yomi/queries/sitemap.graphql
query ($after: ID) {
  sitemap(after: $after) { entryId locale url lastModified alternates { locale url } }
}
```

```js
// sitemap.mjs（サイトのサーバーとビルドの中だけで使う）
import { yomiQuery } from "./yomi.mjs";

const escapeXml = (s) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const href = (url) => escapeXml(new URL(url).href); // 日本語などは符号化する

/** sitemap.xml の中身。pages は、トップページなど CMS にないページの URL。 */
export async function sitemapXml(pages = []) {
  const entries = [];
  for (let after = null; ; after = entries.at(-1).entryId) {
    const { sitemap } = await yomiQuery("sitemap", { after });
    if (sitemap.length === 0) break;
    entries.push(...sitemap);
  }
  const urls = pages.map((url) => `<url><loc>${href(url)}</loc></url>`);
  for (const entry of entries) {
    // hreflang には、記事自身も並べる
    const links = entry.alternates.length > 0 ? [entry, ...entry.alternates] : [];
    const hreflang = links.map((l) => `<xhtml:link rel="alternate" hreflang="${escapeXml(l.locale)}" href="${href(l.url)}"/>`);
    urls.push(`<url><loc>${href(entry.url)}</loc><lastmod>${entry.lastModified}</lastmod>${hreflang.join("")}</url>`);
  }
  return `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">
${urls.join("\n")}
</urlset>
`;
}
```

- **閲覧のたびに作らず、キャッシュするか、ビルドのときに書き出してください。** 記事が変わったら、Webhook を受けて作り直します。作り直すまで、公開を終えた記事も載ったままになります。
- 1つのファイルに書けるのは5万件、50MB までです。超えるサイトでは、ファイルを分けて `<sitemapindex>` で並べてください（[サイトマップの仕様](https://www.sitemaps.org/protocol.html)）。
- 記事の URL がいくつかのドメインに分かれているなら、ドメインごとに、そのドメインの記事だけを載せてください。

フレームワークでの置き場所は、[Next.js](#nextjsapp-router) と [Astro](#astro) の例にあります。ほかのフレームワークでは、ビルドの前に `writeFileSync("public/sitemap.xml", await sitemapXml([…]))` のようにして、静的ファイルのフォルダ（多くは `public/`）へ書き出します。

## フレームワークごとの例

以下の例は、上の `yomi.mjs`（`yomiQuery`）と `startPreview` を使います。環境変数の読み方は、フレームワークの決まりに合わせてください。

### Next.js（App Router）

サーバーコンポーネントで取ります。ページは ISR にし、Webhook で作り直させます。

```tsx
// app/[locale]/blog/[slug]/page.tsx
import { cookies, draftMode } from "next/headers";
import { notFound } from "next/navigation";
import { yomiQuery } from "@/yomi.mjs";

export const revalidate = 300; // 5分ごとに作り直す（Webhook でも作り直す）

// 空でも要る。ないと ISR にならず、閲覧のたびに描く。ページは初めて開かれたときに作る
export function generateStaticParams() {
  return [];
}

export default async function Page({ params }: { params: Promise<{ locale: string; slug: string }> }) {
  const { locale, slug } = await params;
  const previewToken = (await draftMode()).isEnabled ? (await cookies()).get("yomi_preview")?.value : undefined;
  const { postBySlug: post } = await yomiQuery("postBySlug", { slug, locale }, { previewToken });
  if (!post) notFound();
  return (
    <article>
      <h1>{post.title}</h1>
      <div dangerouslySetInnerHTML={{ __html: post.bodyHtml }} />
    </article>
  );
}
```

```ts
// app/preview/route.ts（プレビュー。Next.js の Draft Mode を有効にしてから記事へ）
import { draftMode } from "next/headers";
import { startPreview } from "@/preview.mjs";

export async function GET(request: Request) {
  const res = await startPreview(request);
  if (res.status === 302) (await draftMode()).enable();
  return res;
}
```

```ts
// app/api/yomi-webhook/route.ts
import { revalidatePath } from "next/cache";
import { verifyWebhook } from "@/verify-webhook.mjs"; // 「Webhookの受け方」の関数

export async function POST(request: Request) {
  const raw = Buffer.from(await request.arrayBuffer());
  const id = verifyWebhook(request.headers.get("webhook-signature") ?? "", raw, (process.env.YOMI_WEBHOOK_SECRET ?? "").split(",").filter(Boolean));
  if (!id) return new Response(null, { status: 401 });
  revalidatePath("/", "layout"); // すべてのページを作り直させる
  return new Response(null, { status: 204 });
}
```

```ts
// app/sitemap.xml/route.ts
import { sitemapXml } from "@/sitemap.mjs";

export const revalidate = 300; // 5分ごとに作り直す

export async function GET() {
  return new Response(await sitemapXml(["https://example.com/"]), { headers: { "Content-Type": "application/xml" } });
}
```

- Next.js の Cache Components を有効にしているサイトでは、`generateStaticParams` が空の配列を返すとエラーになります。実際の記事を1件以上返してください。
- `yomi.mjs` などは、`import "server-only"` を先頭に足すと、クライアントのコンポーネントから誤って読み込んだときにビルドが止まります。
- `verifyWebhook` は、同じイベントの再送（同じ `id`）を断る処理を足して使ってください。作り直しは何度行っても同じなので、この例では省いています。

### Astro

静的なサイト（SSG）として、ビルドのときに取ります。

```astro
---
// src/pages/[locale]/blog/[slug].astro
import { yomiQuery } from "../../../../yomi.mjs";

export async function getStaticPaths() {
  const paths = [];
  for (const locale of ["ja", "en"]) {
    for (let offset = 0; ; offset += 50) {
      const { postList } = await yomiQuery("postList", { locale, offset });
      paths.push(...postList.map((p) => ({ params: { locale, slug: p.slug } })));
      if (postList.length < 50) break;
    }
  }
  return paths;
}

const { locale, slug } = Astro.params;
const { postBySlug: post } = await yomiQuery("postBySlug", { slug, locale });
---
<article>
  <h1>{post.title}</h1>
  <Fragment set:html={post.bodyHtml} />
</article>
```

```ts
// src/pages/sitemap.xml.ts（ビルドのときに /sitemap.xml を書き出す）
import { sitemapXml } from "../../sitemap.mjs";

export async function GET() {
  return new Response(await sitemapXml(["https://example.com/"]), { headers: { "Content-Type": "application/xml" } });
}
```

- 記事が変わったら、Webhook を受けたサーバー（またはホスティングの機能）からビルドのフックを呼んで、作り直します。
- プレビューにはサイトのサーバーが要ります。アダプターを入れ、プレビュー用のページとルートだけを、閲覧のたびに描く形（`export const prerender = false`）にします。
- 閲覧のたびに描くページを増やすときは、CDN やサーバーでキャッシュしてください。

### Nuxt

[公式の Nuxt モジュール](nuxt-module.md) を使ってください。クエリの登録、取得、本文の描画、プレビュー、Webhook の受け口、回答の中継をモジュールが持っています。同じものを自分で作る必要はありません。

```ts
// nuxt.config.ts
export default defineNuxtConfig({
  modules: ["@yomotsuhirasaka/nuxt"],
  yomi: { url: "https://yomi.example.com", workspaceId: "<ワークスペースID>" },
});
```

### Vue と React（Vite）

ブラウザで動く画面（SPA）から、配信 API を直接呼ばないでください。次の2つのどちらかにします。

#### ビルドのときに取る

ビルドの前に記事を取って JSON に書き出し、画面はその JSON を読み込みます。サイトのサーバーは要りません。記事が変わったら、Webhook からビルドのフックを呼んで作り直します。

```js
// scripts/fetch-posts.mjs
// "build": "node scripts/yomi-register.mjs && node scripts/fetch-posts.mjs && vite build"
import { mkdirSync, writeFileSync } from "node:fs";
import { yomiQuery } from "../yomi.mjs";

const posts = [];
for (let offset = 0; ; offset += 50) {
  const { postList } = await yomiQuery("postList", { locale: "ja", offset });
  for (const { slug } of postList) {
    const { postBySlug: post } = await yomiQuery("postBySlug", { slug, locale: "ja" });
    if (post) posts.push(post);
  }
  if (postList.length < 50) break;
}
mkdirSync("src/content", { recursive: true });
writeFileSync("src/content/posts.ja.json", JSON.stringify(posts));
```

```vue
<!-- Vue: src/components/PostPage.vue -->
<script setup lang="ts">
import posts from "../content/posts.ja.json";

const props = defineProps<{ slug: string }>();
const post = posts.find((p) => p.slug === props.slug);
</script>

<template>
  <article v-if="post">
    <h1>{{ post.title }}</h1>
    <div v-html="post.bodyHtml" />
  </article>
</template>
```

```tsx
// React: src/PostPage.tsx
import posts from "./content/posts.ja.json";

export function PostPage({ slug }: { slug: string }) {
  const post = posts.find((p) => p.slug === slug);
  if (!post) return null;
  return (
    <article>
      <h1>{post.title}</h1>
      <div dangerouslySetInnerHTML={{ __html: post.bodyHtml }} />
    </article>
  );
}
```

#### 自分のサーバーで中継する

画面が呼ぶのは自分のサーバーだけにし、そのサーバーが配信 API を呼びます。

```js
// server.mjs（サイトのサーバー。node server.mjs）
import { createServer } from "node:http";
import { yomiQuery } from "./yomi.mjs";

const cache = new Map(); // slug → { at, post }。5分だけ覚える

createServer(async (req, res) => {
  const slug = /^\/api\/posts\/([a-z0-9-]{1,200})$/.exec(new URL(req.url, "http://localhost").pathname)?.[1];
  if (req.method !== "GET" || !slug) return res.writeHead(404).end();
  try {
    let hit = cache.get(slug);
    if (!hit || Date.now() - hit.at > 300_000) {
      hit = { at: Date.now(), post: (await yomiQuery("postBySlug", { slug, locale: "ja" })).postBySlug };
      if (hit.post) cache.set(slug, hit);
    }
    if (!hit.post) return res.writeHead(404).end();
    res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify(hit.post));
  } catch {
    res.writeHead(502).end();
  }
}).listen(3000);
```

```vue
<!-- Vue -->
<script setup lang="ts">
import { ref, watchEffect } from "vue";

const props = defineProps<{ slug: string }>();
const post = ref<{ title: string; bodyHtml: string } | null>(null);
watchEffect(async () => {
  const res = await fetch(`/api/posts/${encodeURIComponent(props.slug)}`);
  post.value = res.ok ? await res.json() : null;
});
</script>

<template>
  <article v-if="post">
    <h1>{{ post.title }}</h1>
    <div v-html="post.bodyHtml" />
  </article>
</template>
```

```tsx
// React
import { useEffect, useState } from "react";

export function PostPage({ slug }: { slug: string }) {
  const [post, setPost] = useState<{ title: string; bodyHtml: string } | null>(null);
  useEffect(() => {
    fetch(`/api/posts/${encodeURIComponent(slug)}`).then(async (res) => setPost(res.ok ? await res.json() : null));
  }, [slug]);
  if (!post) return null;
  return (
    <article>
      <h1>{post.title}</h1>
      <div dangerouslySetInnerHTML={{ __html: post.bodyHtml }} />
    </article>
  );
}
```

- 中継のルートは、**決まったクエリを、決まった形の変数で呼ぶもの**だけにします。ブラウザからクエリの ID や変数を自由に受け取って配信 API に渡すルート（何でも通す中継）は作らないでください。
- この例のキャッシュはプロセスのメモリの中だけです。本番では、使っているサーバーのフレームワークのキャッシュや CDN を使い、Webhook を受けたら消してください。
- プレビューも同じサーバーで受けます（上の `startPreview` と、クッキーのトークンを `yomiQuery` に渡す処理）。
- 記事の中身が初めの HTML に入らないので、検索エンジンや SNS のカード（OGP）に記事を見せたいサイトは、「ビルドのときに取る」形か、Next.js・Astro・Nuxt のようなサーバーで描く形にしてください。
