# エラーコードの一覧

## 管理API と配信API の入口のエラー

本文は `{"error": "<コード>", "message": "<英語の説明>"}` です。プログラムで判別するときはコードを見ます。管理画面はコードから日本語の文言を出します。

状態コードの考え方: 認証の失敗は 401、権限と CSRF は 403、見つからないものは 404、検証の失敗は 4xx、回数の制限は 429（`Retry-After` ヘッダー付き）、下書きのリビジョン番号の食い違いは 409 です。

### 認証とセッション

| コード | 状態 | 意味 |
|---|---|---|
| `unauthenticated` | 401 | ログインしていません |
| `invalid_credentials` | 401 | メールアドレスかパスワードが違います（理由は区別しません） |
| `invalid_mfa_code` | 401 | 多要素認証のコードが違います |
| `invalid_passkey` | 422 | パスキーを確認できません |
| `no_passkeys` | 409 | パスキーが登録されていません |
| `passkey_already_registered` | 409 | 登録済みのパスキーです |
| `passkey_confirmation_required` | 403 | 登録済みのパスキーでの確認が必要です（パスキーの追加と削除） |
| `too_many_passkeys` | 409 | パスキーの数の上限です |
| `passkeys_unavailable` | 503 | このサーバーではパスキーを使えません |
| `mfa_required` | 403 | 管理の操作に必要な多要素認証を設定していません |
| `mfa_setup_required` | 403 | 全員に多要素認証が必須です。先に設定してください |
| `mfa_already_enabled` | 409 | 認証アプリは設定済みです |
| `mfa_not_enabled` | 409 | 多要素認証を設定していません |
| `reauth_required` | 403 | 再認証が必要です |
| `reauth_failed` | 403 | 再認証に失敗しました |
| `reauth_method_not_allowed` | 422 | この方法では再認証できません。パスキーかいつもの多要素認証を使います |
| `csrf_failed` | 403 | CSRFトークンがありません |
| `csrf_already_issued` | 409 | CSRFトークンは発行済みです。ログインし直します |
| `forbidden_origin` | 403 | 別のオリジンからのリクエストです |
| `session_required` | 403 | 管理画面のセッションでだけ使える操作です |
| `invalid_current_password` | 403 | 今のパスワードが違います |
| `weak_password` | 422 | パスワードの条件を満たしていません |
| `breached_password` | 422 | 漏えいしたパスワードの一覧に載っています |
| `invalid_token` | 400 | リセットや招待のリンクが正しくないか、期限切れです |
| `oidc_not_configured` | 404 | SSOを設定していません |
| `oidc_unavailable` | 503 | 外部への送信の設定に問題があり、SSOを使えません |
| `idp_unreachable` | 502 | IdPに届かないか、IdPの設定に問題があります |
| `organization_session_restricted` | 403 | 組織のシングルサインオンでログインしているため、できない操作です。ほかの方法でログインし直します |
| `organization_sso_required` | 403 | この組織はSSO必須です。組織のシングルサインオンでログインし直します。招待の承諾も、組織のシングルサインオンで行います |
| `organization_sign_in_needed` | 403 | SSO必須の設定か例外を変えるには、その組織の今のシングルサインオンでログインし直します |
| `too_many_connections` | 429 | 即時通信の接続が多すぎます |

### 権限と所属

| コード | 状態 | 意味 |
|---|---|---|
| `forbidden` | 403 | この操作の権限がありません |
| `not_found` | 404 | 見つかりません（権限のないワークスペースも同じ応答です） |
| `insufficient_scope` | 403 | キーやトークンの範囲が足りません |
| `server_admin_target` | 403 | サーバー管理者は、サーバーのCLIでだけ復旧できます |
| `deploy_scope_forbidden` | 403 | 選んだ組織へのデプロイの範囲のトークンを発行できません。発行できるのは、サーバー管理者と、その組織の管理者です |
| `deploy_scope_exclusive` | 422 | デプロイの範囲はほかの範囲と混ぜられません |
| `mcp_scope_exclusive` | 422 | MCP の範囲（`mcp`・`mcp-draft`）はほかの範囲と混ぜられません |
| `last_sign_in_method` | 409 | ログインの手段がなくなるので、ひも付けを解除できません |
| `deploy_forbidden` | 403 | デプロイには、多要素認証を設定したサーバー管理者か組織の管理者の、デプロイの範囲のトークンが要ります |
| `smtp_required` | 403 | SMTPを設定していないため、招待とリセットの発行ができるのはサーバー管理者だけです |
| `sso_only_user` | 403 | シングルサインオンだけでログインする人です。IdPで回復するか、サーバー管理者に依頼します |
| `account_mail_rate_limited` | 429 | このワークスペースか組織で送った招待とリセットが、1時間の上限に達しました。`Retry-After` の秒数の後にやり直すか、サーバー管理者に依頼します |
| `account_exists` | 409 | このメールアドレスのアカウントはすでにあります。ログインしてから承諾します |
| `already_member` | 409 | すでに所属しています |
| `last_admin` | 409 | ワークスペースには、少なくとも1人の管理者が要ります |
| `last_organization_admin` | 409 | 組織には、少なくとも1人の管理者が要ります |

### 組織

ほかの組織や、管理していない組織は、ない組織と同じ `not_found`（404）になります。

| コード | 状態 | 意味 |
|---|---|---|
| `slug_taken` | 409 | この短い名前は、ほかの組織が使っています |
| `default_organization` | 409 | 既定の組織は削除できません |
| `no_template` | 409 | 組織にデプロイ済みのテンプレートがないため、ワークスペースを作れません |
| `workspace_limit_reached` | 409 | 組織で作れるワークスペースの数の上限です |
| `client_secret_required` | 400 | 初めて設定するときと、発行者かクライアントIDを変えるときは、クライアントの秘密の値が要ります |
| `sso_required` | 409 | SSO必須の間は、接続先を変えたり消したりできません。変えられるのは、クライアントの秘密の値だけです |
| `self_exemption_not_allowed` | 403 | 自分自身をSSO必須の例外にはできません。ほかの管理者に頼みます |
| `domain_taken` | 409 | このドメインは、ほかの組織に割り当てられています |
| `domain_used_by_instance` | 409 | このドメインは、設定ファイルの `auth.oidc.jit_domains` にあるため、組織に割り当てられません |
| `too_many_domains` | 409 | 組織に割り当てられるドメインの数の上限（100個）です |

### 配信API

| コード | 状態 | 意味 |
|---|---|---|
| `invalid_api_key` | 401 | 有効なキーが `Authorization` ヘッダーにありません（別のワークスペースのキーなら 404 `not_found`） |
| `credential_in_url` | 401 | キーやトークンが URL に入っています。送ったものは失効させてください |
| `persisted_query_required` | 400 | 登録済みのクエリの ID を送ってください |
| `persisted_query_not_found` | 400 | その ID のクエリは登録されていません |
| `query_timeout` | 503 | クエリの実行時間が上限を超えました |
| `query_too_large` | 422 | クエリで解決する記事が多すぎます。一覧の件数や参照の深さを減らしてください |
| `delivery_busy` | 503 | 同時に実行するクエリが上限に達しています。少し待って送り直してください |
| `batch_not_supported` | 400 | 1回のリクエストで送れるクエリは1つです |
| `invalid_query` | 422 | クエリが正しくないか、深さや複雑さの上限を超えています |
| `query_limit_reached` | 409 | 登録クエリの数の上限です |
| `query_registration_rate_limited` | 429 | クエリの新規登録が多すぎます。少し待つと続きを登録できます |
| `response_too_large` | 422 | 応答が大きさの上限を超えました。記事や項目を減らすか、同じ項目を何度も選んでいる箇所（フラグメントの重なりなど）を減らしてください |
| `request_too_large` | 413 | MCP に送った本文が上限（64KB）を超えているか、途中で切れました |
| `invalid_preview_token` | 401 | プレビュー用トークンが無効か、期限切れです |
| `rate_limited` | 429 | 回数の制限です。`Retry-After` の秒数の後に送ります |

### 回答API（HTTP）

| コード | 状態 | 意味 |
|---|---|---|
| `answer_requires_post` | 405 | 回答は POST で送ります |
| `search_requires_post` | 405 | 検索は POST で送ります（検索語を URL に載せない） |
| `answer_rate_limited` | 429 | キーごとの回答の回数の制限です |
| `visitor_rate_limited` | 429 | 訪問者ごとの回答の回数の制限です |
| `visitor_id_invalid` | 400 | `visitorId` は128文字までの文字列です |
| `answer_test_rate_limited` | 429 | 「回答を試す」の回数の制限です（1分あたり10回） |

### デプロイとスキーマ

| コード | 状態 | 意味 |
|---|---|---|
| `invalid_manifest` | 422 | テンプレートに問題があります |
| `database_busy` | 503 | 長い問い合わせやバックアップなどがテーブルを使っていて、デプロイ・テンプレートの切り替え・ワークスペースの作成や削除が、10秒待っても進めませんでした。終わってからやり直してください。ワークスペースの作成では、作りかけのワークスペースが一覧に残っていることがあります。残っていれば、削除してから作り直してください |
| `deploy_busy` | 429 | 同じ組織への別のデプロイ（試行を含む）が進んでいるか、ほかの組織のデプロイの検査で混んでいます。`Retry-After` の秒数の後にやり直してください |
| `too_many_long_requests` | 429 | 同じ人のデプロイ、取り込み、テンプレートの切り替えが、合わせて4つ進んでいます。`Retry-After` の秒数の後にやり直してください（サーバーのプロセスごとに数えます） |
| `import_busy` | 429 | 同じ組織の別の取り込みが進んでいます。`Retry-After` の秒数の後にやり直してください（サーバーのプロセスごとに数えます） |
| `destructive_change` | 409 | 破壊的な変更があります。追加→データの移行→削除の順に分けるか、明示して強行します。テンプレートの切り替えでは、対応づけのないデータが消えることを明示していません |
| `breaks_registered_queries` | 409 | 登録済みのクエリが壊れます。デプロイでは、どのワークスペースにも適用していません。サイトのクエリを直して登録し直すか、明示して強行します（すべてのワークスペースに適用します） |
| `migration_failed` | 409 | デプロイで、あるワークスペースの移行に失敗しました。どのワークスペースにも適用していません |
| `template_not_deployed` | 422 | 切り替え先のテンプレートがまだデプロイされていません |
| `same_template` | 422 | ワークスペースはすでにそのテンプレートを使っています |
| `invalid_mapping` | 422 | テンプレートの切り替えの対応づけに誤りがあります（ない名前、型の違うフィールド、二重の対応づけ） |
| `switch_failed` | 409 | 既存のデータが切り替え先のテンプレートを満たしません（必須のフィールドが空の公開中の記事がある、など） |
| `confirm_name_mismatch` | 422 | ワークスペースか組織の削除で、入力した名前が一致しません |
| `server_admin_grant_only` | 403 | 権限「テンプレートの切り替え」を付与・取り消しできるのはサーバー管理者だけです |
| `schema_not_deployed` | 409 | このワークスペースにはスキーマが適用されていません |

### 記事と公開

| コード | 状態 | 意味 |
|---|---|---|
| `invalid_request` | 400 | リクエストが正しくありません |
| `invalid_entry` | 422 | 記事の内容に受け付けられない部分があります |
| `admin_rate_limited` | 429 | 管理 API へのリクエストが多すぎます。少し待ってやり直します |
| `too_many_versions` | 409 | 記事かワークスペースの版の数が上限に達しました。サーバー管理者が上限を上げます |
| `entry_limit_reached` | 409 | ワークスペースの記事の数の上限です |
| `revision_conflict` | 409 | 他の人が先に保存しました。読み直してからやり直します |
| `entry_locked` | 423 | 他の人が編集中です。引き継いでから保存します |
| `lock_lost` | 409 | 編集が引き継がれたか、期限が切れました |
| `slug_taken` | 409 | 同じロケールの別の記事が同じ値を使っています |
| `url_taken` | 409 | 公開中の別の記事が同じ URL を使っています |
| `alt_text_missing` | 422 | 代替テキストも装飾画像の印もない画像があります |
| `field_not_configured` | 409 | コンテンツタイプに要約やタイトルの項目（`summaryField`・`titleField`）がないため、AI の案を出せません |
| `alt_text_unavailable` | 409 | 画像を読むモデルがないか、画像が下書きの本文にないか、送れない画像（5MB 超など）のため、代替テキストの案を出せません |
| `url_function_failed` | 422 | URL生成関数に問題があります。開発者に直してもらいます |
| `hook_failed` | 422 | 公開前のフックに問題があります。開発者に直してもらいます |
| `publish_rejected_by_hook` | 422 | 公開前のフックが公開を止めました |
| `conversion_failed` | 422 | カスタムノードの変換関数に問題があります。開発者に直してもらいます |
| `reference_cycle` | 422 | 親をたどると、この記事に戻ります。別の親を選んでください |
| `reference_too_deep` | 422 | この記事か、その下の記事の親が10を超えます。もっと上の階層の親を選んでください |
| `nothing_to_correct` | 409 | 一度も公開していない記事は、訂正として公開できません |
| `not_published` | 409 | 確認済みを記録できるのは、公開した記事だけです |
| `cannot_schedule_correction` | 422 | 訂正は予約できません |
| `invalid_publish_at` | 422 | 予約の時刻が正しくありません |
| `no_schedule` | 409 | 予約がありません |
| `invalid_unpublish_at` | 422 | 公開を終える日時が正しくありません。これから5年以内で、公開の予約の時刻より後にします |
| `nothing_to_unpublish` | 409 | 公開中でも公開の予約の待ちでもない記事には、公開の終了を予約できません |
| `no_unpublish_schedule` | 409 | 公開の終了の予約がありません |
| `review_already_open` | 409 | 開いているレビューの依頼がすでにあります |
| `no_open_review` | 409 | 開いているレビューの依頼がありません |
| `invalid_reviewer` | 422 | 見てほしい人は、依頼した人以外の管理者か編集者です |
| `invalid_comment` | 422 | コメントの長さか文字が正しくありません |
| `version_is_published` | 409 | 公開中の版は抹消できません |
| `translation_exists` | 409 | そのロケールの翻訳はすでにあります |
| `no_source` | 409 | 元の記事がありません |
| `invalid_link_check_settings` | 422 | リンクの見張りの間隔が正しくありません。1〜30日にするか、止めます |
| `link_check_rate_limited` | 429 | 「今すぐ確かめる」の回数の上限です。時間をおいてやり直します |
| `link_check_outdated` | 409 | 「確認した」を押す前に、リンクの状態が変わりました。今の状態を見てからやり直します |
| `link_checks_unavailable` | 409 | 出口のプロキシの設定（`connect_by = "hostname"`）のため、リンクの見張りは動きません |

### メディア

| コード | 状態 | 意味 |
|---|---|---|
| `unsupported_media_type` | 415 | JPEG、PNG、GIF、WebP だけを受け付けます（ファイルの中身で判定します） |
| `invalid_image` | 422 | 画像として読めません |
| `image_too_large` | 422 | 画素数が上限を超えています |
| `image_processing_timeout` | 422 | 画像の処理に時間がかかりすぎました |
| `media_processing_busy` | 503 | 処理中の画像が多いため、受け付けられません。少し待ってやり直してください |
| `file_too_large` | 413 | ファイルが上限を超えています |
| `media_quota_exceeded` | 413 | ワークスペースか組織の、メディアの容量の上限を超えます |
| `media_in_use` | 409 | 記事で使われているメディアです |

### Webhookと監査ログの書き出し

| コード | 状態 | 意味 |
|---|---|---|
| `destination_not_allowed` | 422 | この送信先には送れません（https で、公開のアドレスに解決される URL だけです） |
| `too_many_webhooks` | 409 | Webhook の数の上限です |
| `invalid_hook_secret` | 422 | フックの秘密の名前か値が正しくありません |
| `too_many_hook_secrets` | 409 | フックの秘密の数の上限（50個）です |
| `webhook_test_rate_limited` | 429 | テスト送信が多すぎます。Webhook ごとに1分10回までです |
| `too_many_audit_sinks` | 409 | 書き出し先の数の上限です |

### LLMと予算

| コード | 状態 | 意味 |
|---|---|---|
| `budget_exceeds_ceiling` | 400 | 天井を超えています |
| `ceiling_exceeds_allocation` | 400 | 組織の管理者が上げられる範囲を超えています。組織の上限（なければ設定ファイルの既定値）まで上げられます。それより上げるには、サーバー管理者に頼みます |
| `llm_override_not_allowed` | 403 | このワークスペース（または組織）には、LLMの接続設定の上書きが許されていません。許すかどうかはサーバー管理者が決めます |
| `llm_override_forbidden_by_organization` | 403 | 組織の管理者が、組織のワークスペースの上書きを禁止しています |
| `invalid_llm_settings` | 422 | LLMの接続設定が正しくありません |
| `unknown_llm_endpoint` | 422 | サーバー管理者が許可した接続先から選びます |
| `unknown_embedding_model` | 422 | サーバー管理者が許可したモデルから選びます |
| `no_next_embedding` | 409 | 切り替え先のモデル（`[llm.next_embedding]`）が設定されていません |
| `no_embedding_switch` | 409 | 切り替え先のモデルがありません |
| `embedding_switch_server_admin` | 403 | サーバーの切り替え先への切り替えを始められるのはサーバー管理者だけです |
| `embedding_switch_organization_admin` | 403 | 組織が選んだ埋め込みのモデルへの切り替えは、組織の管理者がまとめて始めます |
| `invalid_answer_settings` | 422 | 回答の設定が正しくありません |
| `invalid_question_log_settings` | 422 | 質問ログの設定が正しくありません |
| `question_grouping_busy` | 503 | 似た質問をまとめる計算が混んでいて、10秒待っても始められませんでした（同時に動かすのは、ワークスペースごとに1つ、サーバーのプロセスごとに2つまで。ワークスペースのある組織が2つ以上あれば、組織ごとにも1つまで）。少し待ってやり直してください |
| `nothing_to_reembed` | 409 | 埋め込みを作り直す質問がありません。意味の似た質問をまとめない設定のときや、埋め込みのモデルを使えないときも、この応答です |

### そのほか

| コード | 状態 | 意味 |
|---|---|---|
| `internal_error` | 500 | サーバーで問題が起きました。詳細はサーバーのログにだけ残ります |

## GraphQL のエラー（回答API）

回答できなかった理由は、GraphQL のエラーの `extensions.code` で返します。

| コード | 意味 |
|---|---|
| `QUESTION_EMPTY` | 質問が空です |
| `QUESTION_TOO_LONG` | 質問が長すぎます（500文字まで） |
| `QUESTION_REFUSED` | ワークスペースが答えないと決めた質問です。LLM にも埋め込みにも送らず、質問ログにも残しません |
| `LOCALE_NOT_SUPPORTED` | テンプレートのロケールではありません |
| `ANSWER_UNAVAILABLE` | 回答の生成のモデルが設定されていません（`[llm] chat_model`） |
| `ANSWER_BUDGET_EXHAUSTED` | 訪問者向けの回答の予算が尽きています |
| `LLM_UNAVAILABLE` | LLM を呼べませんでした。時間をおいて送り直します |
| `ANSWER_BUSY` | 同時に進める回答か、同時に実行するクエリが上限に達しています。回答の生成の LLM は呼んでいません。少し待って送り直します |
| `INTERNAL_ERROR` | サーバーで問題が起きました |

回答の最終判定（`status`）はエラーではありません。`ANSWERED`（回答）、`NO_INFORMATION`（記事に答えがない）、`VIOLATION_DETECTED`（本文の途中で規則が破られたので、最終の本文に差し替えた）の3つです。

Nuxt モジュールの中継がブラウザに渡すコードは [回答API](../developer/answer-api.md) にあります。

## CLI の終了コード

`yomi` コマンドの終了コードは [テンプレートとCLI](../developer/templates-and-cli.md) にあります。
