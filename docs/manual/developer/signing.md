# 公開版の署名（改ざんの検知）

CMS は、記事を公開するたびに、その版に署名します。サイトや読者、AI は、配信 API が返した記事が「CMS で公開したときのまま」かを、公開鍵で確かめられます。

署名が示すのは次のことだけです。

- **示すこと**: その値が、CMS が公開したときに署名した値と同じであること。
- **示さないこと**: 内容が正しいこと。署名は、書いた内容の真偽を保証しません。
- **示さないこと**: それが今の版であること。古い版の署名（`content` と `value` の組）をそのまま見せることもできます。署名した JSON に版の番号は入っていますが、配信 API は版の番号を返さないので、比べられません。今の版かどうかは、CMS から直接取った値と比べて確かめます（[`yomi verify`](#yomi-verify) をネットにつないで使うとき）。

## 鍵

| 項目 | 内容 |
|---|---|
| 方式 | Ed25519 |
| 単位 | ワークスペースごとに1つの鍵を使います |
| 作るとき | ワークスペースで初めて要るとき（初めての公開や、[前に公開した版への署名](#この機能より前に公開した版)） |
| 秘密鍵 | 暗号化して保存します。どの API からも返しません |
| 入れ替え | サーバー管理者がコマンドで行います（[事故対応](../operator/incident.md#署名の鍵を入れ替える)） |

公開鍵は、次の2か所で取れます。中身は同じです。

| 取り方 | キー |
|---|---|
| `GET /.well-known/yomi-signing-keys/<ワークスペースID>` | 不要 |
| 配信 API のルートのフィールド `signingKeys`（[`YomiSigningKey`](delivery-api.md#yomisigningkey)） | 読み取り用（`read`） |

`/.well-known/` の応答は、次の形です。

```json
{
  "keys": [
    {
      "keyId": "…",
      "algorithm": "Ed25519",
      "publicKey": "<生の32バイトを Base64 にしたもの>",
      "createdAt": "2026-12-01T09:00:00Z",
      "retiredAt": null
    }
  ]
}
```

- 一覧は作った順です。入れ替えで使い終えた鍵も、`retiredAt`（使い終えた日時）を付けて載り続けます。入れ替えの前に作った署名を確かめるためです。
- 応答には `Cache-Control: public, max-age=60` が付きます。入れ替えの後、新しい鍵が届くまで最大60秒ほど遅れることがあります。
- ないワークスペースの ID には、空の一覧を返します。ワークスペースがあるかどうかは、この応答からはわかりません。

## 署名する内容

公開するとき、次の値を1つの JSON にまとめて署名します。

| キー | 内容 |
|---|---|
| `workspaceId` | ワークスペースの ID |
| `entryId` | 記事の ID |
| `locale` | ロケール |
| `version` | 版の番号 |
| `url` | 公開したときの公開 URL |
| `publishedAt` | 公開日時（配信 API の `publishedAt` と同じ書式） |
| `signedAt` | 署名した日時（同じ書式） |
| `keyId` | 署名した鍵の ID |
| `fields` | 版のフィールドの値（保存した形のまま） |

- `fields` は保存した形のままです。画像は `{"mediaId":"<ID>",…}` のまま（URL は入りません）、リッチテキストは保存した構造のまま、参照は翻訳グループの ID のままです。
- 画像の URL、本文の HTML 版・Markdown 版など、フィールドから作る値には署名しません。サーバーの設定や変換器で変わりうるためです。
- `fields` には、クエリで選ばなかったフィールドも含め、版のすべてのフィールドの値が入ります。`content` を読者に見せるときは、そのことに気をつけてください。
- JSON は、オブジェクトのキーを辞書順に並べ、空白を入れずに書きます。
- 署名は、その JSON の文字列の UTF-8 のバイト列に、Ed25519 で行います。別にハッシュは取りません。

例（読みやすいように改行しています。実際は1行で、空白はありません）:

```json
{"entryId":"…","fields":{"slug":"hello","thumbnail":{"mediaId":"…","alt":"…"},"title":"こんにちは"},
 "keyId":"…","locale":"ja","publishedAt":"2026-12-01T09:00:00Z","signedAt":"2026-12-01T09:00:00Z",
 "url":"https://example.com/ja/blog/hello","version":3,"workspaceId":"…"}
```

## 配信 API での返し方

記事の `versionSignature`（[`YomiVersionSignature`](delivery-api.md#yomiversionsignature)）で返ります。`content` は署名した JSON の文字列そのものです。**確かめる側は JSON を組み立て直しません。** 受け取った `content` に署名を当て、合っていたら `content` の中の値と、表示している値を比べます。

```graphql
# yomi/queries/postSigned.graphql
query ($id: ID!) {
  post(id: $id) {
    id locale url publishedAt title
    versionSignature { keyId value content }
  }
}
```

`versionSignature` は、次のときに `null` です。

- プレビュー
- 本文を抹消した版
- まだ署名していない版（下の「この機能より前に公開した版」と「テンプレートを切り替えたとき」）

### この機能より前に公開した版

この機能のある版にサーバーを更新すると、裏の処理が、公開中の版のうちまだ署名のないものに順に署名します。終わるまでの間は `versionSignature` が `null` の記事があります。後から署名した版は、`signedAt` が `publishedAt` より後になるので見分けられます。

### テンプレートを切り替えたとき

ワークスペースのテンプレートを切り替えると、フィールドの値や名前が変わった版の署名は消えます。消えた値を、署名した JSON に残さないためです。公開中の版には、裏の処理が新しい値で署名し直します。ふだんは1時間以内に始まり、終わるまでの間は `versionSignature` が `null` になり、`yomi verify --require-signed` は失敗します。値も名前も変わらない版の署名は、そのまま残ります。

フィールドを消すなど、[値を消すデプロイ](templates-and-cli.md#破壊的な変更)でも同じです。

### URL を計算し直したとき

署名の `url` は公開したときの URL です。URL の作り方（テンプレートの URL の決め方や URL 生成関数）を変えて URL を計算し直すと、配信 API が返す `url` だけが変わり、署名の `url` と違ってきます。`yomi verify` はこれを失敗ではなく警告にします。

## 自分で確かめる

次の順に確かめます。

1. ワークスペースの公開鍵の一覧から、`keyId` が `versionSignature.keyId` と同じ鍵を選びます。
2. `content` の UTF-8 のバイト列と `value`（Base64）を、その公開鍵で Ed25519 の署名として確かめます。
3. `content` を JSON として読み、`workspaceId` が確かめたいワークスペース、`keyId` が選んだ鍵であることを確かめます。
4. 鍵に `retiredAt` があれば、`signedAt` がそれより後でないことを確かめます。
5. `entryId`、`locale`、`publishedAt` と、表示しているフィールドの値が、配信 API の `id`、`locale`、`publishedAt` と表示の値と同じであることを確かめます。

Node.js の例です（`node:crypto` を使います）。

```js
import { createPublicKey, verify } from "node:crypto";

// Ed25519 の公開鍵（生の32バイト）を、Node.js が読める SPKI の DER にする
const SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

function checkSignature(entry, keys) {
  const sig = entry.versionSignature;
  if (sig === null) return false; // 署名がない
  const key = keys.find((k) => k.keyId === sig.keyId);
  if (!key) return false;
  const publicKey = createPublicKey({
    key: Buffer.concat([SPKI_PREFIX, Buffer.from(key.publicKey, "base64")]),
    format: "der",
    type: "spki",
  });
  return verify(null, Buffer.from(sig.content, "utf8"), publicKey, Buffer.from(sig.value, "base64"));
}
// true のときだけ JSON.parse(sig.content) を読み、上の3〜5を確かめる
```

## yomi verify

[CLI](templates-and-cli.md) の `yomi verify` が、上の確かめをまとめて行います。

### ネットにつないで確かめる

登録済みのクエリを CMS で実行し、応答の中の記事をすべて確かめます。読み取り用のキーは環境変数 `YOMI_READ_KEY` で渡します（引数に書くと、プロセスの一覧に出るためです）。

```bash
YOMI_READ_KEY=<読み取り用のキー> yomi verify --url https://yomi.example.com --workspace <ワークスペースID> --query <登録済みのクエリのID> --variables '{"id":"<記事のID>"}'
```

- `--query` には、クエリを登録したときに返った ID を渡します。`--variables` は JSON のオブジェクトです（省くと `{}`）。
- クエリは POST で実行します。変数は URL に載りません。
- 公開鍵は、キーなしで `/.well-known/yomi-signing-keys/<ワークスペースID>` から取ります。
- `--url` は `https://` だけです（`localhost` だけは `http://` も使えます）。

### 保存した応答を確かめる

ネットにつながずに、保存した配信 API の応答と、保存した公開鍵の一覧を確かめます。

```bash
yomi verify --file response.json --keys signing-keys.json --workspace <ワークスペースID>
```

- `--keys` には、`/.well-known/` の応答（`{ "keys": [...] }`）、配信 API の `signingKeys` の応答、鍵の配列のどれでも渡せます。
- **応答と鍵の一覧をまとめて作り変えられると、この方法では見抜けません。** 誰かから受け取った応答を確かめるなら、鍵の一覧は自分で CMS から取るか、ネットにつないで確かめてください。

### 比べるもの

応答の中の、`versionSignature` を持つ記事をすべて確かめます。

| 項目 | 扱い |
|---|---|
| 署名 | 合わなければ失敗 |
| `workspaceId`、`keyId` | `--workspace` と、選んだ鍵と違えば失敗 |
| 使い終えた鍵 | `retiredAt` より前に作った署名は確かめられます。`signedAt` が `retiredAt` より後なら失敗 |
| `id`、`locale`、`publishedAt` | **クエリで `versionSignature` と同じ階層に選んでください。** 選んでいなければ失敗、違えば失敗 |
| `url` | 違っても警告だけ（[URL を計算し直したとき](#url-を計算し直したとき)） |
| フィールド | 署名した `fields` と同じ名前のフィールドだけを比べます。比べるのは `text`、`slug`、`number`、`boolean`、`date`、`datetime`、`select` の値で、違えば失敗 |
| 画像、リッチテキスト、参照、グループ | 「比べていない」と警告します |

- `id`、`locale`、`publishedAt` を必ず比べるのは、別の記事や古い版の署名を付け替えられても気づけるようにするためです。
- 署名した値が ID（UUID）だけで、配信の値が空のときも、失敗ではなく「比べていない」と警告します。参照先がどれも公開されていないと、正しい記事でもこうなるためです。`text` などのフィールドに UUID だけを入れていて、その値が応答から消されたときも、警告だけになります。
- フィールドは、配信 API の名前で比べます。**別名（`headline: title` など）を付けないでください。** 別名を付けたフィールドは比べられないか、違うフィールドと比べてしまいます。
- `id`、`locale`、`publishedAt` があるのに `versionSignature` の欄そのものがない記事も、署名のない記事として数えます。

### 結果と終了コード

記事ごとに、応答の中の場所（例: `data.post`）と記事の ID、`verified`（確かめられた）、`unsigned`（署名がない）、`not verified`（確かめられない）のどれかを出します。理由と警告はその下に出し、最後に件数をまとめます。

| 終了コード | 意味 |
|---|---|
| 0 | 署名のある記事をすべて確かめられた |
| 1 | 確かめられない記事がある。`--require-signed` のときは、署名のない記事がある。応答に確かめる記事が1件もない（記事が `null` のときも含む）、応答や鍵の一覧が読めない、CMS がエラーを返した、なども 1 |
| 2 | 使い方の誤り（引数が足りない・多すぎる、`YOMI_READ_KEY` がない、`--variables` が JSON のオブジェクトでない、など） |

署名のない記事は、ふだんは警告だけです。`--require-signed` を付けると失敗にします。署名の欄を消して書き換えた応答も見逃さないように、CI などで確かめるときは付けてください（裏の処理が前に公開した版に署名し終えてから）。
