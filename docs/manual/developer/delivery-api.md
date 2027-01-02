# 配信API

GraphQL の API です。サイトのサーバーから呼びます。**ブラウザから直接呼ばせないでください。** 公開のキーはありません。

Nuxt を使うなら、[Nuxtモジュール](nuxt-module.md) がこの章の内容を扱います。ほかのフレームワークでの使い方は [API だけで連携する](api-only.md) にあります。

## エンドポイント

| メソッド | パス | 内容 | キーの権限 |
|---|---|---|---|
| POST | `/ws/{ワークスペースID}/graphql/queries` | クエリを登録する（`{ "query": "…" }`）。応答は 201 で `{ "id": "…" }` | `register` |
| GET | `/ws/{ワークスペースID}/graphql?id=…&variables=…` | 登録済みのクエリを実行する | `read` |
| POST | `/ws/{ワークスペースID}/graphql` | 同じ（`{ "id": "…", "variables": { } }`）。回答と検索は POST だけ | `read`（回答は `answer`） |
| GET | `/ws/{ワークスペースID}/preview` | プレビュー用トークンを確かめる | `read` |

- キーは `Authorization: Bearer <キー>` でだけ受け付けます。URL に入っていれば断ります（`credential_in_url`）。送ってしまったキーは失効させてください。
- URL のワークスペースとキーのワークスペースが違えば断ります（404 `not_found`）。
- 本番では**登録済みのクエリ（persisted query）だけ**を実行します。イントロスペクションと複数クエリの一括送信はできません。
- 登録は、サイトのビルドやデプロイのときに行います（SSR のサイトも、閲覧のたびではなくデプロイのときに）。

## 名前の決まり方

コンテンツタイプ `blog_post` から、次の名前が決まります。

| 種類 | 名前 |
|---|---|
| 型 | `BlogPost` |
| 1件 | `blogPost(id: ID!, locale: String)` |
| スラッグで1件 | `blogPostBySlug(slug: String!, locale: String!)` |
| 一覧 | `blogPostList(locale: String!, limit: Int, offset: Int, where: BlogPostWhere, orderBy: BlogPostOrderBy)` |
| グループの各件（フィールド `faq`） | `BlogPostFaqItem` |

テンプレートのフィールドは名前をそのまま使います。CMS が決める名前とぶつかるテンプレートは、デプロイで止まります。

## フィールドの型ごとの返り方

| 型 | GraphQL の型 |
|---|---|
| `text`、`slug` | `String` |
| `number` | `integer: true` なら `Int`、なければ `Float` |
| `boolean` | `Boolean` |
| `date` | `String`（`YYYY-MM-DD`） |
| `datetime` | `String`（UTC の `YYYY-MM-DDTHH:MM:SSZ`） |
| `select` | `String`（`multiple: true` なら `[String!]!`）。値は `options` の `value` で、表示名は返りません。表示の文言はサイト側で持ってください |
| `reference` | 参照先の記事の型（`multiple: true` ならその一覧） |
| `image` | 下の「画像」 |
| `group` | 各件の型の一覧。各件は `id`（固定の ID）と中のフィールドを持ちます（例: `faq { id question answer }`） |
| `richtext` | `JSON`（Tiptap の構造）。フィールドの名前に `Html` と `Markdown` を付けたフィールド（例: `bodyHtml`、`bodyMarkdown`）で、変換したものも返ります（[本文を描く](api-only.md#本文を描く)） |

日時はサイトの訪問者の時間帯にして見せてください。

## 記事の型にCMSが置くフィールド

| フィールド | 内容 |
|---|---|
| `id`、`locale`、`url` | 記事の ID、ロケール、公開 URL |
| `publishedAt`、`firstPublishedAt` | 今の版と初回の公開日時 |
| `translationGroupId`、`alternates` | 翻訳グループと、ほかのロケールの記事 |
| `corrections`、`deletedAnchors` | 訂正の履歴と、削除されたセクション |
| `lastVerifiedAt`、`reviewDueAt`、`reviewExpired` | 鮮度 |
| `aiMarkdown`、`readingTime`、`aiTrainingOptOut` | AI 向けの素材 |
| `relatedEntries(first: Int)` | 関連記事。`first` は既定で5、最大10。`searchable` なフィールドがあり、記事の埋め込みができているときに計算されます |
| `versionSignature` | 公開版の署名（[`YomiVersionSignature`](#yomiversionsignature)）。プレビュー、本文を抹消した版、まだ署名していない版では `null`。確かめ方は [公開版の署名](signing.md) |

本文（`richtext`）の JSON を自分で描くときは、**すべての文字列をエスケープし、リンクの URL を確かめてください。**

**画像**のフィールド（`image`）は [`YomiImage`](#yomiimage) で返ります（例: `thumbnail { url width height alt decorative }`）。メディアが削除されていれば `null` です。`decorative` が `true` の画像は、`alt=""` で描いてください。SNS の共有ボタンや OGP（`og:image` など）は、この値と題名・要約・URL からサイト側で作ります。

## CMS が決める値の型

記事の型のフィールドやルートのフィールドが返す、CMS が決める型です。テンプレートによらず同じ形です。型の `!` は `null` にならないことを表します。回答 API の型は [回答API](answer-api.md#返る型) にあります。

ここの表は、CMS のテストでスキーマと照らし合わせています。

### `YomiImage`

画像のフィールドの値です。

| フィールド | 型 | 内容 |
|---|---|---|
| `url` | `String!` | 画像の URL。`width`（サーバーの変換の幅の一覧のどれか）を渡すと縮めた画像の URL、`format: WEBP` も渡すと WebP の URL になる。元の画像より大きくはならない。一覧にない `width` や、`width` のない `format` はエラーになる |
| `widths` | `[Int!]!` | 変換の幅の一覧のうち、元の画像の幅を超えないもの（小さい順）。`srcset` を組むときに使う |
| `width` | `Int!` | 幅（ピクセル） |
| `height` | `Int!` | 高さ（ピクセル） |
| `alt` | `String` | 代替テキスト |
| `decorative` | `Boolean!` | 飾りの画像か。`true` なら `alt=""` で描く |

### `YomiImageFormat`

`YomiImage` の `url` の `format` に渡す、変換した画像の形式です。

| 値 | 内容 |
|---|---|
| `ORIGINAL` | 元の画像と同じ形式（既定） |
| `WEBP` | WebP |

### `YomiAlternate`

同じ翻訳グループの、ほかのロケールの公開中の記事です（記事の `alternates`）。

| フィールド | 型 | 内容 |
|---|---|---|
| `id` | `ID!` | 記事の ID |
| `locale` | `String!` | ロケール |
| `url` | `String!` | 公開 URL |

### `YomiCorrection`

訂正として公開した版です（記事の `corrections`、古い順）。

| フィールド | 型 | 内容 |
|---|---|---|
| `correctedAt` | `String!` | 訂正として公開した日時 |
| `description` | `String` | 訂正の説明 |
| `sections` | `[String!]!` | 訂正したセクションのアンカー ID |

### `YomiDeletedAnchor`

今の版にはもうないアンカー ID です（記事の `deletedAnchors`）。古いリンクから来た訪問者に、セクションが消えたことを知らせるのに使います。

| フィールド | 型 | 内容 |
|---|---|---|
| `anchor` | `String!` | アンカー ID |
| `deletedAt` | `String!` | なくなった日時 |
| `description` | `String` | 訂正で消したときの、訂正の説明 |

### `YomiCorrectionFeedItem`

サイト全体の訂正フィードの1件です（ルートの `corrections`、新しい順）。

| フィールド | 型 | 内容 |
|---|---|---|
| `entryId` | `ID!` | 記事の ID |
| `contentType` | `String!` | コンテンツタイプの名前 |
| `url` | `String!` | 公開 URL |
| `title` | `String` | 題名（`titleField` のあるコンテンツタイプだけ） |
| `correctedAt` | `String!` | 訂正として公開した日時 |
| `description` | `String` | 訂正の説明 |
| `sections` | `[String!]!` | 訂正したセクションのアンカー ID |

### `YomiAiCatalogItem`

AI 向けの目録の1件です（ルートの `aiCatalog`、更新の新しい順）。

| フィールド | 型 | 内容 |
|---|---|---|
| `entryId` | `ID!` | 記事の ID |
| `contentType` | `String!` | コンテンツタイプの名前 |
| `url` | `String!` | 公開 URL |
| `title` | `String` | 題名 |
| `locale` | `String!` | ロケール |
| `updatedAt` | `String!` | 今の版を公開した日時 |

### `YomiSitemapEntry`

サイトマップを作るための一覧の1件です（ルートの `sitemap`）。

| フィールド | 型 | 内容 |
|---|---|---|
| `entryId` | `ID!` | 記事の ID。続きを取るときに `after` に渡します |
| `contentType` | `String!` | コンテンツタイプの名前 |
| `locale` | `String!` | ロケール |
| `url` | `String!` | 公開 URL |
| `lastModified` | `String!` | 今の版を公開した日時（「訂正として公開」を含む。「確認済みとして記録」では変わりません） |
| `alternates` | `[YomiAlternate!]!` | 同じ記事の、ほかのロケールの公開中の翻訳 |

### `YomiSigningKey`

公開版の署名を確かめる公開鍵です（ルートの `signingKeys`）。同じ一覧は `/.well-known/yomi-signing-keys/<ワークスペースID>` でも返ります。

| フィールド | 型 | 内容 |
|---|---|---|
| `keyId` | `ID!` | 鍵の ID（署名の `keyId` と同じ） |
| `algorithm` | `String!` | 署名の方式（`Ed25519`） |
| `publicKey` | `String!` | 公開鍵（生の32バイトを Base64 にしたもの） |
| `createdAt` | `String!` | 鍵を作った日時 |
| `retiredAt` | `String` | 鍵を使い終えた日時。使っている鍵は `null` |

### `YomiVersionSignature`

公開したときに作った署名です（記事の `versionSignature`）。CMS が公開したときの内容と同じかを示すだけで、内容が正しいことは示しません。署名の対象と確かめ方は [公開版の署名](signing.md) にあります。

| フィールド | 型 | 内容 |
|---|---|---|
| `keyId` | `ID!` | 署名した鍵の ID |
| `value` | `String!` | `content`（UTF-8）の Ed25519 の署名（64バイトを Base64 にしたもの） |
| `content` | `String!` | 署名した JSON の文字列そのもの。中の値と、返ってきた値を比べます |

### `YomiRedirect`

リダイレクトの1件です（ルートの `redirects`）。

| フィールド | 型 | 内容 |
|---|---|---|
| `from` | `String!` | 古い公開 URL |
| `to` | `String` | 今の公開 URL。記事を削除したときは `null` |
| `status` | `Int!` | 返す HTTP のステータス（`301`、削除したときは `410`） |

### `YomiSearchResult`

サイト内検索の結果です（ルートの `search`）。

| フィールド | 型 | 内容 |
|---|---|---|
| `hits` | `[YomiSearchHit!]!` | 見つかった記事。1つの記事から1件で、よく合うものから順に並ぶ |
| `vectorSearch` | `YomiSearchAvailability!` | 意味での検索を行えたか |
| `keywordSearch` | `YomiSearchAvailability!` | キーワードでの検索を使えるか |

### `YomiSearchHit`

検索で見つかった、1つの記事のいちばん合うセクションです。

| フィールド | 型 | 内容 |
|---|---|---|
| `entryId` | `ID!` | 記事の ID |
| `locale` | `String!` | ロケール |
| `url` | `String` | 公開 URL（アンカーなし）。セクションへは `url#anchor` でリンクする |
| `anchor` | `String` | セクションのアンカー ID。アンカーのない箇所（最初の見出しより前の本文など）に当たったときは `null` で、`url` だけでリンクする |
| `breadcrumb` | `[String!]!` | セクションまでの見出し |
| `excerpt` | `String!` | 抜粋 |
| `matches` | `[YomiSearchMatch!]!` | 抜粋の中で検索語と一致した箇所。意味での検索だけで見つかったときは空 |
| `score` | `Float!` | 並べるための値。同じ応答の中でだけ比べられる |

### `YomiSearchMatch`

抜粋の中で検索語と一致した箇所です。位置と長さは、JavaScript の文字列と同じ UTF-16 の単位で数えます。

| フィールド | 型 | 内容 |
|---|---|---|
| `start` | `Int!` | 始まりの位置 |
| `length` | `Int!` | 長さ |

### `YomiSearchAvailability`

検索の方式を使えたかどうかです。

| 値 | 内容 |
|---|---|
| `AVAILABLE` | 使える（`mode` で選ばなかった方式では、設定の上で使えるかだけを示す） |
| `BUDGET_EXHAUSTED` | 訪問者の分の埋め込みの予算切れ（キーワード検索の結果だけを返す） |
| `DISABLED` | 使えない（意味での検索なら埋め込みを使えない設定、キーワード検索なら日本語の全文検索の拡張がないサーバー） |

### `YomiSearchMode`

ルートの `search` の `mode` に渡す、検索の方式です。

| 値 | 内容 |
|---|---|
| `HYBRID` | 意味とキーワードの両方で探して混ぜる（既定） |
| `VECTOR` | 意味だけで探す |
| `KEYWORD` | キーワードだけで探す |

### `YomiRelatedEntry`

関連記事の1件です（記事の `relatedEntries`）。同じコンテンツタイプ・同じロケールの記事で、固定した記事が先に並びます。

| フィールド | 型 | 内容 |
|---|---|---|
| `id` | `ID!` | 記事の ID |
| `contentType` | `String!` | コンテンツタイプの名前 |
| `locale` | `String!` | ロケール |
| `url` | `String!` | 公開 URL |
| `title` | `String` | 題名 |
| `pinned` | `Boolean!` | 編集者が固定した記事か |
| `score` | `Float!` | 並べるための値（候補にない固定の記事は `0`） |

### `YomiSortDirection`

一覧の `orderBy` に渡す、並べ替えの向きです。

| 値 | 内容 |
|---|---|
| `ASC` | 小さいもの・古いものから |
| `DESC` | 大きいもの・新しいものから |

## 一覧の絞り込みと並べ替え

一覧には `where`（絞り込み）と `orderBy`（並べ替え）を渡せます。テンプレートに何かを書く必要はなく、コンテンツタイプの直下の次のフィールドが自動で使えます。グループの中のフィールドは使えません。

| 型 | 条件 |
|---|---|
| `select` | `eq`（等しい）。`multiple: true` なら `contains`（含む） |
| `boolean` | `eq` |
| `reference` | `eq`（参照先の翻訳グループの ID）。`multiple: true` なら `contains` |
| `number`、`date`、`datetime` | `gte`（以上）と `lte`（以下）。片方だけでもかまいません |

```graphql
query ($category: String) {
  postList(locale: "ja", where: { category: { eq: $category }, rating: { gte: 4 } }, orderBy: { rating: DESC }) {
    title url rating
  }
}
```

- 条件はすべてを満たすもの（AND）で、5つまでです。
- 並べ替えのキーは1つだけです。使えるのは `number`、`date`、`datetime` のフィールドと `publishedAt` で、向きは `ASC` か `DESC` です。値のない記事は、向きにかかわらず最後に並びます。`orderBy` がなければ、初回の公開日時の新しい順です。
- 条件の数やキーの数が多すぎるとき、使えないフィールドを指定したとき、値の書式が違うとき（日付が `YYYY-MM-DD` でない、日時に時差がない、など）は断ります。クエリに直接書いた条件は登録のときに、変数で渡した条件は実行のたびに確かめます。
- 値が `null` の条件や、渡さなかった変数の条件は、ないものとして扱います。上の例で `$category` を渡さなければ、すべてのカテゴリーの記事が返ります。
- 変数を必須（`String!` や `BlogPostWhere!` など）で宣言した条件は、実行のたびに値を渡す必要があります。`date` と `datetime` の値の書式は、登録のときではなく実行のときに確かめます。
- 件数（`limit`）は、既定も上限もコンテンツタイプの `listLimit` です。超える値はエラーにならず、上限まで減らします。
- 条件は公開中の版の値に当てます。下書きの値では絞り込めません。
- 参照の条件は、参照先に一覧と同じロケールの公開中の記事があるときだけ一致します（配信で参照を返すときと同じ照合です）。

## ルートのフィールド

| フィールド | 内容 |
|---|---|
| `redirects` | リダイレクトの一覧（`from`、`to`、`status`）。連鎖は解消済みで、削除した記事は 410 |
| `corrections(locale, limit, offset)` | サイト全体の訂正フィード（1回に100件まで） |
| `aiCatalog(locale, limit, offset)` | AI 向けの目録（1回に1,000件まで） |
| `aiMarkdownByUrl(url)` | 公開 URL から記事の Markdown 版 |
| `aiTrainingOptOuts` | 学習への利用を拒否した記事の URL |
| `sitemap(limit, after)` | [サイトマップ](#サイトマップ)を作るための、公開中の記事の一覧（すべてのロケール） |
| `signingKeys` | 公開版の署名を確かめる公開鍵の一覧（[`YomiSigningKey`](#yomisigningkey)。使い終えた鍵も含む、古い順。[公開版の署名](signing.md)） |
| `search(text, locale, mode, first)` | サイト内検索。`mode` は `HYBRID`（既定）、`VECTOR`、`KEYWORD`、`first` は既定で10、50まで。`text` は500文字までで、超えた分は切り捨てます。検索語を URL に載せない（プロキシやアクセスログに残さない）ため、POST でだけ実行できる（GET は `search_requires_post`） |
| `answer`、`answerStream` | [回答API](answer-api.md) |

検索の応答の `vectorSearch` と `keywordSearch` の値は [`YomiSearchAvailability`](#yomisearchavailability) を見てください。`HYBRID` と `VECTOR` では、LLM の接続先の障害などで検索語の埋め込みを作れなければ、検索全体がエラーになります（キーワード検索だけの結果にはなりません）。

非公開、削除、対象外の記事は、返すたびに今の状態と照合して落とします。

### サイトマップ

CMS は `sitemap.xml` を作りません。`sitemap` で公開中の記事の URL を取り、サイトの側で作ります。Nuxt なら[公式のモジュール](nuxt-module.md#サイトマップsitemap-を設定したとき)が作ります。ほかのフレームワークでは、[作り方の例](api-only.md#サイトマップを作る)を見てください。

```graphql
query Sitemap($after: ID) {
  sitemap(after: $after) {
    entryId
    url
    lastModified
    alternates { locale url }
  }
}
```

- 1回に返すのは1,000件までです（`limit` で減らせます）。続きは、最後の記事の `entryId` を `after` に渡して取り、空の一覧が返るまで繰り返します。途中で記事が非公開になっても、残りの記事に抜けや重なりは出ません。
- ロケールが多いサイトや URL が長いサイトで `response_too_large` になるときは、`limit` を小さくしてください。
- 並びは記事の ID の順で、新しい順ではありません。
- `alternates` に、その記事自身は入りません。`hreflang` のリンクを書くときは、自身の `locale` と `url` も足してください。
- 載せないコンテンツタイプは、テンプレートで `"sitemap": false` にします（[テンプレートと CLI](templates-and-cli.md)）。記事ごとに外す設定はありません。
- トップページなど、CMS にないページの URL は、サイトの側で足してください。

## 上限

| 項目 | 既定 |
|---|---|
| クエリの深さ | 15（登録のときに断ります） |
| クエリの複雑さ（選ぶフィールドの数） | 500（登録のときに断ります） |
| キーごとの回数（用途がビルド用） | 1分600回 |
| キーごとの回数（用途がサーバー用） | 1分6000回 |
| ワークスペースごとの回数 | 1分30000回 |
| 応答の大きさ | 5MB |

値はサーバーの設定 [`[delivery]`](../operator/config.md#配信apidelivery) で決まります。このほかに、実行時間、解決する記事の数、同時に実行する数の上限があります。回数の制限を超えると 429 と `Retry-After` を返します。

## キャッシュ

応答は既定で `Cache-Control: private` です。サイトの側でキャッシュしてください（[キャッシュについて](getting-started.md#キャッシュについて)）。

サーバー管理者が共有キャッシュを有効にすると（[共有キャッシュ](../operator/config.md#共有キャッシュ)）、`read` の範囲だけのキーの応答に `s-maxage` が付きます。CDN に載った応答は、**キーの照合なしに URL を知っている人なら誰でも取れます**。また、記事を非公開にしても、CDN に残った応答は CMS から消せません。必ず Webhook で CDN のキャッシュを消してください。

## プレビュー

読み取り用のキーに加えて `X-Yomi-Preview-Token` ヘッダーでプレビュー用トークンを送ると、その記事だけが下書きで返ります（1件を取るクエリだけ）。トークンだけでは使えません。発行した人が記事を編集できなくなると（所属やロールが変わったとき）、期限の前でもトークンは使えなくなります（`invalid_preview_token`）。応答は `Cache-Control: private, no-store` です。**共有キャッシュやサイトのキャッシュに載せないでください。**

## エラー

入口のエラーは [エラーコード](../reference/error-codes.md) を見てください。内部の詳細（SQL、スタックトレース、内部の名前）は返しません。
