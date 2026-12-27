# 設定ファイル

`yomi-server init` が作る TOML のファイルです（公式の Docker Compose では `./data/yomi/config.toml`）。知らない項目があると起動しません。変えたらサーバーを再起動してください。

相対パスは、設定ファイルのあるディレクトリを基準にします。ただし `login_history.geoip_database`、`audit_export.file`、`audit_export.webhooks` の `secret_file` は基準にしないので、絶対パスで書いてください。

**このファイルには DB のパスワードなどの秘密の値が入ります。** ほかの人が読めないようにしてください。

## 全体

| 項目 | 既定 | 内容 |
|---|---|---|
| `production` | 必須 | 本番の設定か。本番では起動時の検査に1つでも当てはまると起動しません |
| `dev_mode` | `false` | 開発モード（任意のクエリを受け付ける）。本番では有効にできません |
| `public_url` | 必須 | 公開する URL。本番では `https://`。リセットや招待のリンクはこれだけから作ります |
| `listen` | 必須 | 待ち受けるアドレス |
| `log_level` | `info` | ログの詳しさ（`error`、`warn`、`info`、`debug`、`trace`） |
| `encryption_key_file` | | 暗号化の鍵のファイル |
| `trusted_proxies` | `[]` | `X-Forwarded-For` を信頼するプロキシの IP アドレス。ここにないところからの値は無視します |
| `default_locale` | `en` | インスタンスの既定の言語（`ja`、`en`）。言語を設定していない利用者へのメールに使います |

### 起動時の検査

本番の設定では、次のどれかに当てはまると、理由を表示して起動を止めます。

- 秘密の値（DB と SMTP のパスワード、OIDC のクライアントの秘密の値、S3 の秘密のアクセスキー、監査ログの書き出し先の署名の秘密）が空、16文字より短い、既知の初期値、同じ文字の繰り返し
- DB の接続に使うユーザーがスーパーユーザー
- `[database]` のユーザーに `CREATEROLE` がある、または `[migration_database]` のユーザーに `CREATEROLE` がない
- `dev_mode` が有効
- `public_url` が https でない
- LLM の接続先、監査ログの書き出し先の Webhook、メディアの S3互換の保存先（`media.s3.endpoint`）のどれかが https でない（`egress.internal_destination_exceptions` に入れた宛先を除く）
- 暗号化されない SMTP を、ループバック以外の宛先に指定している
- ループバック以外の DB の URL に、`sslmode` を書いていない（または `prefer`、`allow`）

次のような誤りは、本番でなくても起動を止めます: 暗号化の鍵がない、PostgreSQL が16より古い、接続先の URL にパスワードが入っている、`media.transform_widths` の値が範囲の外、`[media.s3]` の接続先やバケットの名前の形が正しくない、設定に書いたファイル（S3 の秘密のアクセスキー、監査ログの書き出し先の署名の秘密、`geoip_database` など）が読めない。

## データベース（`[database]`、`[migration_database]`）

| 項目 | 内容 |
|---|---|
| `url` | 接続先の URL。**パスワードは含めません** |
| `password` | パスワード |

`[database]` は普段の処理用です（DDL はできません）。`[migration_database]` は移行とワークスペースのロールの作成用で、`CREATEROLE` と DDL の権限を持ちます。どちらもスーパーユーザーにはできません。

DB が同じホストの外にあるときは、URL に `sslmode` を書きます。

- `sslmode=verify-full`（推奨）: 暗号化し、証明書とホスト名を確かめます。
- `sslmode=require`: 暗号化しますが、証明書は確かめません。
- `sslmode=disable`: 暗号化しません。同じ Docker のネットワークのように、信頼できる閉じたネットワークのときだけ使います。公式の Docker Compose はこれを使います。

書かないと `prefer` になり、TLS が使えないときに黙って暗号化なしで接続します。そのため、本番の設定では起動を止めます。

## セッション（`[session]`）

| 項目 | 既定 | 内容 |
|---|---|---|
| `absolute_lifetime_seconds` | 43200（12時間） | ログインからの最大時間 |
| `idle_timeout_seconds` | 7200（2時間） | 無操作の期限 |
| `reauth_window_seconds` | 600（10分） | 再認証が有効な時間 |
| `one_time_token_lifetime_seconds` | 1800（30分） | リセットと招待のリンクの有効期限 |

## 回数の制限（`[limits]`）

| 項目 | 既定 | 意味 |
|---|---|---|
| `invalid_api_keys_per_ip_per_minute` | 600 | 接続元ごとの、無効な配信 API のキーの上限 |
| `request_timeout_seconds` | 120 | リクエストの処理時間（本文の読み込みを含みます）。デプロイ、取り込み、テンプレートの切り替えでは、本文を受け取る時間だけを数えます。遅い回線から大きな取り込みを行うときは、分けて送るか、延ばしてください。超えると `request_timeout`（503） |
| `max_concurrent_requests` | 2048 | 同時に処理するリクエストの数。超えると `server_busy`（503）。公開・予約・公開の確認・取り込みが混んでいるときも、同じコードを返します |


| 項目 | 既定 | 内容 |
|---|---|---|
| `login_attempts_per_ip_per_minute` | 30 | IP アドレス（IPv6 は /64）ごとの、1分あたりのログインの試行 |
| `admin_requests_per_user_per_minute` | 600 | 利用者ごとの、1分あたりの管理 API のリクエスト。個人トークンも合わせて数えます |
| `admin_requests_per_workspace_per_minute` | 3000 | ワークスペースごとの、1分あたりの管理 API のリクエスト。所属する人のリクエストだけを数えます |
| `max_entries_per_workspace` | 100000 | ワークスペースごとの記事の数。翻訳は別の記事として数え、物理削除を待つ記事も含みます |
| `max_versions_per_entry` | 1000 | 1つの記事の版の数。公開のたびに版が1つ増えます。古い版は消さないので、上限に達すると公開できません |
| `max_versions_per_workspace` | 500000 | ワークスペースごとの版の数 |
| `max_queries_per_workspace` | 1000 | ワークスペースごとの登録クエリの数 |
| `query_registrations_per_workspace_per_minute` | 60 | ワークスペースごとの、1分あたりのクエリの新規登録。登録済みの文の登録し直しは数えません |

## 認証（`[auth]`）

| 項目 | 既定 | 内容 |
|---|---|---|
| `mfa_required_for_everyone` | `true` | 全員に多要素認証を必須にする |

### 漏えいしたパスワードの照会（`[auth.breached_passwords]`）

既定では照会しません。**有効にすることを勧めます。** パスワードの SHA-1 の先頭5文字だけを送ります。届かないときは、登録を止めずに長さとパターンの検査だけで通します。

```toml
[auth.breached_passwords]
base_url = "https://api.pwnedpasswords.com"
timeout_seconds = 3
```

### SSO（`[auth.oidc]`）

```toml
[auth.oidc]
issuer = "https://idp.example.com"
client_id = "…"
client_secret = "…"
display_name = "社内SSO"          # ログインの画面のボタンの名前。既定は SSO
jit_domains = []                  # 空なら招待制（既定）
```

- IdP のリダイレクト先には `<public_url>/api/admin/session/oidc/callback` を登録します。
- `jit_domains` を書くと、ID トークンの `email_verified` が真で、ドメインが一致する人のアカウントを初回のログインで作ります。
- メールアドレスが同じというだけで、既存のアカウントにはひも付けません。招待の承諾か、ログイン中の本人の操作でひも付けます。
- サーバー管理者と、組織やワークスペースの管理者は、SSO でも CMS 側のパスキーの登録が要ります。
- ここで設定するのは、サーバー全体の接続先です。アカウントを自動で作ったとき、その人は既定の組織に入ります。[組織](organizations.md)ごとの IdP は、組織の管理者が管理画面で設定します（設定ファイルには書きません）。
- **社内の IdP につなぐときは、そのホストを `[egress] internal_destination_exceptions` に入れてください。** 組織の IdP なら `workspace_internal_destination_exceptions` に入れます。 OIDC の設定の取得も外部への送信の共通の仕組みを通るので、内部のアドレスには届きません。

## メール（`[smtp]`）

```toml
[smtp]
host = "smtp.example.com"
port = 587                 # 省略できます（starttls は 587、tls は 465）
security = "starttls"      # starttls（既定）、tls、none
username = "…"
password = "…"
from = "CMS <yomi@example.com>"
```

`none` は同じホストの中継（ループバックの宛先）にだけ使えます。

SMTP を設定しないと、次のようになります。

- 本人への通知（新しい端末からのログイン、パスワードの変更など）は送りません。
- リセットと招待のリンクは、発行した人の画面に一度だけ出ます。
- 招待とリセットの発行ができるのはサーバー管理者だけになります（リンクを受け取った人は、対象の人になりすませるため）。
- 「パスワードを忘れた場合」のメールは届きません。

## ログインの履歴（`[login_history]`）

| 項目 | 既定 | 内容 |
|---|---|---|
| `retention_seconds` | 7776000（90日） | 保存期間 |
| `sweep_interval_seconds` | 3600 | 削除の間隔 |
| `geoip_database` | なし | 国を調べるデータ（MaxMind DB 形式）。指定したときだけ、履歴に国を残し、国の変化を本人に知らせます。データは同梱しません |

## メディア（`[media]`）

| 項目 | 既定 | 内容 |
|---|---|---|
| `root` | 必須 | ローカルに保存するときの保存先のディレクトリ。`[media.s3]` を書いたときは使いません（項目は必要です） |
| `public_base_url` | `public_url` の `/media` | 配信に使う URL の先頭 |
| `max_pixels` | 50000000 | 1枚の画像の画素数の上限 |
| `max_file_bytes` | 20971520（20MB） | 1つのファイルの大きさの上限 |
| `default_workspace_quota_bytes` | 5368709120（5GB） | ワークスペースの容量の上限 |
| `processing_timeout_seconds` | 20 | 画像の処理の時間の上限 |
| `max_concurrent_serves` | 512 | 同時に配信するファイルの数の上限。超えた分は 503 を返します |
| `requests_per_ip_per_minute` | 1200 | 接続元の IP アドレス（IPv6 は /64）ごとの、1分あたりのメディアのリクエストの上限。超えたら 429 を返します。0 で数えません。**CDN を CMS の前に置くときは、CDN を `trusted_proxies` に入れてください。** 入れないと、CDN からのリクエストがまとめて数えられ、429 になります |
| `transform_widths` | `[320, 640, 960, 1280, 1920]` | 画像を縮めるときに指定できる幅の一覧（最大32個、1〜8192、重複なし）。空 `[]` にすると変換しません |
| `max_concurrent_transforms` | CPU の数の半分（最低1） | 同時に行う画像の変換の数の上限。超えた分は待たせずに 503（`Retry-After` 付き）を返します |

**メディアは管理画面とは別のドメイン（例: `https://media.example.com`）から配信することを勧めます。** 設定がなくてもスクリプトの実行を禁じるヘッダーは付きますが、別のドメインなら、より安全です。

下書きや非公開の記事で使っているメディアも、URL を知っていれば取得できます。名前はランダムで推測できません。メディアを削除するとファイルも消えます。

### 画像の変換

画像の URL に `?w=640` を付けると幅を縮めた画像、`?w=640&format=webp` で WebP の画像を返します。幅は `transform_widths` にあるものだけを受け付け（ほかは 400）、元の画像より大きくはしません。配信 API の `url(width:, format:)` と `widths`、本文の HTML の `srcset` も、この一覧から作ります。

- 変換した画像は、最初に求められたときに作って保存先に保存し、次からはそれを返します。ワークスペースの容量には数えません。
- 元の画像を削除すると、変換した画像もすぐに返さなくなり、後から消えます。
- 幅を変えても、作り直しは起きません。新しい幅は、求められたときに作ります。使わなくなった幅の画像は残ります（元の画像を削除すると一緒に消えます）。
- 変換は CPU を使います。CPU の少ないサーバーで 503 が多いときは、CDN を前に置いて、同じ画像の変換を繰り返し求められないようにしてください。

### S3互換の保存先（`[media.s3]`）

メディアを、ローカルのディレクトリの代わりに S3互換の保存先（AWS S3、Cloudflare R2、SeaweedFS など）に保存します。配信は、これまでどおり CMS を通します（保存先の URL を訪問者に見せません）。

```toml
[media.s3]
endpoint = "https://s3.ap-northeast-1.amazonaws.com"
bucket = "yomi-media"
region = "ap-northeast-1"
path_style = true
access_key_id = "AKIA..."
secret_access_key_file = "s3-secret-access-key"
```

| 項目 | 既定 | 内容 |
|---|---|---|
| `endpoint` | 必須 | 接続先。スキームとホスト（とポート）だけを書きます。パスや認証情報は書けません |
| `bucket` | 必須 | バケットの名前（3〜63文字、英小文字・数字・`.`・`-`） |
| `region` | `us-east-1` | リージョン。Cloudflare R2 は `auto` |
| `path_style` | `true` | `true` は `<endpoint>/<bucket>/…`、`false` は `<bucket>.<endpoint ホスト>/…` の形で送ります |
| `access_key_id` | 必須 | アクセスキーの ID |
| `secret_access_key_file` | 必須 | 秘密のアクセスキーを書いたファイル。**設定ファイルに直接は書けません** |

- 通信は [外部への送信](#外部への送信egress) の仕組みを通ります。**同じネットワークの内部の保存先（自前の SeaweedFS など）は、`egress.internal_destination_exceptions` に `host:port` を入れてください。** 入れないと送れません。http で送れるのも、ここに入れた宛先だけです（本番で https でない宛先は起動しません）。
- キーには、そのバケットへの読み書き・削除・一覧の権限だけを与えてください。
- 保存先に届かなくても、サーバーは起動します。そのあいだ、メディアの配信とアップロードは 503 を返します。ローカルに代わりに保存することはしません。
- バケットは CMS 専用にしてください。ワークスペースを削除すると、そのワークスペースの接頭辞の下をすべて消します。

#### ローカルから移す

保存先の中の配置は、ローカルと S3 で同じです（`<ワークスペース>/<ファイル>`、変換した画像は `<ワークスペース>/variants/…`）。移すコマンドは用意していません。[rclone](https://rclone.org/) などで、`root` の中身をバケットの最上位へ写してください。

1. サーバーを止めます（止めている間のアップロードを取りこぼさないため）。
2. `root` の中身をバケットへ写します。名前が `.deleted-` で始まるディレクトリは、消しかけのものなので写しません。

   ```bash
   rclone copy /var/lib/yomi/media remote:yomi-media --exclude ".deleted-*/**"
   ```

3. `[media.s3]` を書いて起動し、既存の画像が表示されることを確かめます。
4. 確かめたら、ローカルのファイルを消してかまいません。戻すときは、逆向きに写してから `[media.s3]` を消します。

## 配信API（`[delivery]`）

クエリの実行には次の上限があります。超えると、`query_timeout`（503）、`query_too_large`（422）、`delivery_busy`（503）を返します。

| 項目 | 既定 | 意味 |
|---|---|---|
| `max_query_seconds` | 15 | 1回のクエリの実行時間 |
| `max_resolved_entries` | 10000 | 1回のクエリで解決する記事の数 |
| `max_concurrent_queries_per_workspace` | 6 | ワークスペースごとの同時に実行するクエリの数 |
| `max_concurrent_queries` | 12 | インスタンス全体の同時に実行するクエリの数（DB の接続は全体で16本です） |

ワークスペースのある組織が2つ以上あるときは、1つの組織が同時に実行できるクエリは `max_concurrent_queries` の4分の3までです。

| 項目 | 既定 | 内容 |
|---|---|---|
| `max_depth` | 15 | クエリの深さの上限 |
| `max_complexity` | 500 | クエリの複雑さの上限 |
| `build_key_requests_per_minute` | 600 | 用途がビルド用のキーの回数 |
| `server_key_requests_per_minute` | 6000 | 用途がサーバー用のキーの回数 |
| `workspace_requests_per_minute` | 30000 | ワークスペースごとの回数 |
| `max_response_bytes` | 5242880（5MB） | 応答の大きさの上限。同じ項目を同じ名前で重ねて選ぶ（フラグメントなど）と応答では1つにまとまりますが、重なりも含めた合計がこの4倍を超えたときも断ります |
| `shared_cache` | `false` | 共有キャッシュを許すか |
| `shared_cache_seconds` | 60 | 共有キャッシュに載せる時間 |
| `query_check_unused_days` | 90 | デプロイのときに検証するクエリの範囲（これより長く使われていないものは検証しません） |

### 共有キャッシュ

`shared_cache = true` にすると、`read` の範囲だけのキーで実行した登録済みのクエリの応答に `s-maxage` が付きます。有効にする前に、次を理解してください。

- **CDN に載った応答は、API キーの照合なしに、URL を知っている人なら誰でも取得できます。**
- 記事を非公開にしたときの即時性は、CMS の応答についての約束です。CDN に残った応答は CMS の外にあります。記事の状態の Webhook で CDN のキャッシュを消してください。

## 回答API（`[answer]`）

| 項目 | 既定 | 内容 |
|---|---|---|
| `key_requests_per_minute` | 60 | キーごとの1分あたりの回答の回数 |
| `visitor_requests_per_minute` | 10 | 訪問者ごとの1分あたりの回数 |
| `visitor_requests_per_day` | 100 | 訪問者ごとの1日あたりの回数 |

## 外部への送信（`[egress]`）

Webhook、監査ログの書き出し、フックからの通信、LLM、OIDC、メディアの S3互換の保存先、[リンクと引用元の見張り](#リンクと引用元の見張りlink_check) のすべてがこの仕組みを通ります。送信先は原則 https で、内部向けのアドレス（プライベート、ループバック、リンクローカル、メタデータサーバーなど）には送りません。リダイレクトはたどりません。`HTTP_PROXY` などの環境変数は読みません。

| 項目 | 既定 | 内容 |
|---|---|---|
| `internal_destination_exceptions` | `[]` | サーバー管理者が設定した宛先（LLM、OIDC、インスタンスの監査ログの書き出し先、メディアの S3互換の保存先）で、例外として許す内部の宛先。http での送信も許します |
| `workspace_internal_destination_exceptions` | `[]` | ワークスペースや組織の管理者が決める宛先（Webhook、フックの送信、ワークスペースと組織の監査ログの書き出し先、組織の IdP）で、例外として許す内部の宛先。自前のビルドサーバーなどに使います |
| `extra_ca_files` | `[]` | 追加で信頼する CA の証明書（PEM）のファイル |
| `connect_timeout_seconds` | 10 | 接続の上限の時間 |
| `request_timeout_seconds` | 30 | 1回の送信全体の上限の時間 |

どちらも、ホスト名か IP アドレスで書きます。`ollama.internal:11434` や `[::1]:8080` のようにポートを付けると、そのポートだけを許します。

例外には必要な宛先とポートだけを書いてください。`workspace_internal_destination_exceptions` に書いた宛先には、どのワークスペースや組織の管理者も送れるようになります。

この2つの例外は、リンクと引用元の見張りには効きません。

### 出口のプロキシ（`[egress.proxy]`）

```toml
[egress.proxy]
url = "http://proxy.example.com:3128"
connect_by = "ip"       # ip（既定）か hostname
```

- `ip` は、CMS が検査した IP アドレスを中継の宛先にします。検査したアドレスへの固定を保てます。
- `hostname` は、ホスト名でしか中継を許さないプロキシ向けです。**送信前の検査は行いますが、検査の後に名前解決の結果が変わる攻撃を防げるかはプロキシ次第になります。** このため、`hostname` ではリンクと引用元の見張りを動かしません（起動時に警告します）。
- プロキシの認証には対応していません。URL に認証情報を書かないでください。

## リンクと引用元の見張り（`[link_check]`）

公開中の記事の本文にある外部へのリンクを定期的に確かめる仕組みです（[結果の見方](../editor/editor.md#リンクと引用元の見張り)）。**既定で動きます。** この機能のない版から上げたときは、起動の後すぐに、すべてのワークスペースで最初の確かめが始まります。確かめる間隔（既定は7日）と停止は、ワークスペースごとに管理画面で決めます。インスタンス全体で止める設定はありません。

| 項目 | 既定 | 内容 |
|---|---|---|
| `internal_destinations` | `[]` | 見張りで接続を許す内部の宛先。社内の文書サイトなどに使います。書き方は `[egress]` の例外と同じですが、https だけです |
| `host_interval_seconds` | 5 | 同じホストへの接続の間隔（秒）。すべてのワークスペースとプロセスの合計で守ります。1以上 |
| `check_now_per_hour` | 1 | 「今すぐ確かめる」を使える、ワークスペースごとの1時間あたりの回数。1以上 |

```toml
[link_check]
internal_destinations = ["10.0.0.20:443"]
```

- **`internal_destinations` に書いた宛先には、どのワークスペースの記事のリンクからも、公開されると CMS が接続します。** 応答の内容は見せませんが、つながったかどうかは分かります。必要な宛先とポートだけを、できれば IP アドレスで書いてください（ホスト名で書くと、名前解決の結果のアドレスは検査しません）。
- 相手のサイトには `yomi-link-check/<版>` と名乗り、GET で読みます。CMS の URL は伝えません。`robots.txt` で `yomi-link-check` に禁じられた URL にはつなぎません。`robots.txt` の内容は24時間覚えます。
- 1回に確かめるのは、ワークスペースごとに2,000の URL までです。残りは次の回に回します。
- LLM は使わないので、予算は減りません。

## LLM（`[llm]`）

[LLMの設定](llm.md) を見てください。

## 検索（`[search]`）

| 項目 | 既定 | 内容 |
|---|---|---|
| `related_batch_hour_utc` | 18 | 関連記事の毎日の一括計算を始める時刻（UTC の時。18 は日本時間の3時） |

## 管理画面（`[admin]`）

| 項目 | 内容 |
|---|---|
| `dist_dir` | 管理画面のファイルのディレクトリ。なければ管理画面を配信しません（管理 API は使えます） |

## 組み込みJS（`[scripts]`）

| 項目 | 既定 | 内容 |
|---|---|---|
| `memory_limit_bytes` | 134217728（128MB） | 1回の実行のメモリの上限 |
| `time_limit_ms` | 5000 | 同期の実行（URL生成関数、保存前と公開前のフック）の時間の上限 |
| `async_time_limit_ms` | 30000 | 非同期のフックの時間の上限 |

テンプレートの関数は、実行のたびに `yomi-server` 自身を別のプロセスとして起動して動かし、上限を過ぎたらプロセスごと止めます。プロセスを起動できない設定では、サーバーは起動しません。systemd の `TasksMax` などでプロセスの数を絞ると、混んだときに関数の実行だけが失敗することがあります。同時に動く数は、同期の実行がCPUの数まで（1つなら2）、非同期のフックがその半分までです。メモリの上限は、関数が使う分に掛かります。プログラム自体や受け渡しの分が加わるので、本体のほかに「上限×同時に動く数」より少し多めに見込んでください。

## ジョブ（`[jobs]`）

| 項目 | 既定 | 内容 |
|---|---|---|
| `lock_seconds` | 300 | 取り出したジョブを、他のプロセスから隠しておく時間（10〜3600秒）。実行中のプロセスが止まると、この時間の後に残りのプロセスがやり直します。ジョブ1つの実行にかかる時間より長くしてください。`[egress]` の `request_timeout_seconds` 以下にすると、起動時に警告します |

## メトリクス（`[metrics]`）

| 項目 | 既定 | 内容 |
|---|---|---|
| `listen` | なし（出さない） | メトリクスを返す管理用のポート（例 `127.0.0.1:9464`）。認証はないので外に開けないでください。[監視と監査ログ](monitoring.md) |

## 監査ログ（`[audit]`、`[audit_export]`）と通知（`[alerts]`）

[監視と監査ログ](monitoring.md) を見てください。
