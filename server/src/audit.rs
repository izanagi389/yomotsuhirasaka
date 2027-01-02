//! 監査ログ（Q80, Q81, Q122）。追記だけを行う（普段用のロールには UPDATE と DELETE の権限がない）。
//!
//! 記録するのは、操作の種類・操作した人・対象のIDだけ。記事の本文や質問文などの内容は書かない（INV-AUD-01）。

use anyhow::Result;
use serde::Serialize;
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

/// 操作の種類。名前は外部への書き出し（M2）でもそのまま使うので、変えない。
pub mod action {
    pub const LOGIN: &str = "auth.login";
    /// 外部のIdP（OIDC）のアカウントをひも付けた（本人の操作か、招待の承諾）。
    pub const IDENTITY_LINKED: &str = "auth.identity_linked";
    /// 外部のIdPのアカウントのひも付けを、本人が解除した。
    pub const IDENTITY_UNLINKED: &str = "auth.identity_unlinked";
    /// フックが読む秘密を登録した、または置き換えた（名前と値は記録しない）。
    pub const HOOK_SECRET_SAVED: &str = "hook_secret.saved";
    /// フックが読む秘密を消した。
    pub const HOOK_SECRET_DELETED: &str = "hook_secret.deleted";
    /// 本人がパスワードを変えた。
    pub const PASSWORD_CHANGED: &str = "auth.password_changed";
    /// 本人がTOTPを設定した。
    pub const TOTP_ENABLED: &str = "auth.totp_enabled";
    /// 本人がTOTPを外した。
    pub const TOTP_REMOVED: &str = "auth.totp_removed";
    /// 本人がパスキーを登録した。
    pub const PASSKEY_ADDED: &str = "auth.passkey_added";
    /// 本人がパスキーを外した。
    pub const PASSKEY_REMOVED: &str = "auth.passkey_removed";
    /// 本人が復旧コードを作り直した。
    pub const RECOVERY_CODES_REGENERATED: &str = "auth.recovery_codes_regenerated";
    /// サーバー上のコマンドで利用者を止めた。
    pub const USER_DISABLED: &str = "auth.user_disabled";
    /// サーバー上のコマンドで利用者を再開した。
    pub const USER_ENABLED: &str = "auth.user_enabled";
    /// SSOのログインで、ドメインのルール（JIT）により利用者を作った。
    pub const USER_PROVISIONED: &str = "auth.user_provisioned";
    /// 本人が表示名を変えた（名前そのものは書かない）。
    pub const DISPLAY_NAME_CHANGED: &str = "user.display_name_changed";
    pub const WORKSPACE_CREATED: &str = "workspace.created";
    /// ワークスペースの削除（サーバー管理者か、その組織の管理者。インスタンス全体の記録で、対象は削除したワークスペースのID。管理者に知らせる）。
    pub const WORKSPACE_DELETED: &str = "workspace.deleted";
    pub const MEMBER_ROLE_CHANGED: &str = "member.role_changed";
    pub const MEMBER_REMOVED: &str = "member.removed";
    pub const MEMBER_PERMISSION_CHANGED: &str = "member.permission_changed";
    /// 組織の管理者が、自分にワークスペースのロールを付けた（INV-ORG-05、Q8）。
    pub const MEMBER_ROLE_SELF_ASSIGNED: &str = "member.role_self_assigned";
    pub const MEMBER_INVITED: &str = "member.invited";
    pub const INVITATION_REVOKED: &str = "invitation.revoked";
    pub const MEMBER_JOINED: &str = "member.joined";
    pub const PASSWORD_RESET_REQUESTED: &str = "password_reset.requested";
    /// 管理者のパスワードのリセットを受け付けた。範囲の外なので発行しなかったときも、ワークスペースと組織の記録では同じ
    /// （発行しなかったことは、インスタンスの記録の `RESET_DECLINED_OUTSIDE_SCOPE` で分かる）。
    pub const PASSWORD_RESET_ISSUED: &str = "password_reset.issued";
    /// ワークスペース・組織の管理者がリセットを求めたが、範囲の外なので発行しなかった（本人には知らせる）。
    /// インスタンスの記録にだけ残す。対象は、相手と、操作したワークスペースか組織。
    pub const RESET_DECLINED_OUTSIDE_SCOPE: &str = "reset.declined_outside_scope";
    pub const PASSWORD_RESET_COMPLETED: &str = "password_reset.completed";
    /// 管理者の多要素認証のリセットを受け付けた（扱いは `PASSWORD_RESET_ISSUED` と同じ）。
    pub const MFA_RESET_ISSUED: &str = "mfa_reset.issued";
    pub const MFA_RESET_COMPLETED: &str = "mfa_reset.completed";
    pub const PERSONAL_TOKEN_ISSUED: &str = "personal_token.issued";
    pub const PERSONAL_TOKEN_REVOKED: &str = "personal_token.revoked";
    pub const API_KEY_ISSUED: &str = "api_key.issued";
    pub const API_KEY_REVOKED: &str = "api_key.revoked";
    /// 緊急停止: すべてのセッションと個人トークンの一斉失効（サーバー上のCLI）。
    pub const EMERGENCY_SESSIONS_REVOKED: &str = "emergency.sessions_revoked";
    /// 緊急停止: 配信APIのキーの入れ替え（サーバー上のCLI）。
    pub const API_KEYS_ROTATED: &str = "api_key.rotated";
    /// 公開版の署名の鍵の入れ替え（サーバー上のCLI。06-corrections-and-freshness.md「改ざんの検知」）。
    pub const SIGNING_KEYS_ROTATED: &str = "signing_key.rotated";
    /// 暗号化の鍵の入れ替え（サーバー上のCLI。Q93）。
    pub const ENCRYPTION_KEY_ADDED: &str = "encryption_key.added";
    pub const SECRETS_REENCRYPTED: &str = "encryption_key.secrets_reencrypted";
    pub const ENCRYPTION_KEY_REMOVED: &str = "encryption_key.removed";
    /// テンプレートのデプロイ（インスタンス）と、ワークスペースごとの移行の結果。
    pub const TEMPLATE_DEPLOYED: &str = "template.deployed";
    pub const SCHEMA_MIGRATED: &str = "schema.migrated";
    pub const SCHEMA_MIGRATION_FAILED: &str = "schema.migration_failed";
    /// ワークスペースのテンプレートの切り替え（重い操作。誰が行っても管理者に知らせる。INV-SCH-09）。
    pub const TEMPLATE_SWITCHED: &str = "template.switched";
    /// 所属していないサーバー管理者による記事の作成と下書きの保存（Q122）。
    pub const ENTRY_CREATED: &str = "entry.created";
    pub const ENTRY_DRAFT_SAVED: &str = "entry.draft_saved";
    /// MCP の下書きの道具による記事の作成と下書きの保存（誰が行っても記録する。INV-MCP-04）。
    pub const ENTRY_MCP_CREATED: &str = "entry.mcp_created";
    pub const ENTRY_MCP_DRAFT_SAVED: &str = "entry.mcp_draft_saved";
    pub const ENTRY_PUBLISHED: &str = "entry.published";
    /// 訂正としての公開（重い操作として、誰が行っても記録する）。
    pub const ENTRY_PUBLISHED_AS_CORRECTION: &str = "entry.published_as_correction";
    pub const ENTRY_UNPUBLISHED: &str = "entry.unpublished";
    pub const ENTRY_DELETED: &str = "entry.deleted";
    /// 削除した記事を復元した（2026-12-11、03-content-and-editing.md「記事の削除と復元」）。
    pub const ENTRY_RESTORED: &str = "entry.restored";
    /// 復元できる期間を過ぎた記事の中身を消した（定期処理。操作した人はなし）。
    pub const ENTRY_PURGED: &str = "entry.purged";
    /// 削除した記事を復元できる日数を変えた。
    pub const RESTORE_SETTINGS_CHANGED: &str = "restore.settings_changed";
    /// リンクと引用元の見張り。対象から外す・戻す操作の対象は記事のID（URL は本文の一部なので書かない）。
    pub const LINK_CHECK_REQUESTED: &str = "link_check.requested";
    pub const LINK_CHECK_SETTINGS_CHANGED: &str = "link_check.settings_changed";
    pub const LINK_CHECK_EXCLUDED: &str = "link_check.excluded";
    pub const LINK_CHECK_INCLUDED: &str = "link_check.included";
    pub const ENTRY_SETTINGS_CHANGED: &str = "entry.settings_changed";
    /// 関連記事の固定・除外の変更（M3）。
    pub const ENTRY_RELATED_CHANGED: &str = "entry.related_changed";
    /// 「確認済み」の記録（Q46）。
    pub const ENTRY_VERIFIED: &str = "entry.verified";
    /// レビュー依頼（計画の8番）。対象は記事と依頼のID。差し戻しのコメントは書かない。
    pub const REVIEW_REQUESTED: &str = "review.requested";
    /// 予約公開（Q78）。対象は記事と予約のID。訂正による自動の取り消しは分けて記録する（Q133）。
    pub const ENTRY_SCHEDULED: &str = "entry.scheduled";
    /// 編集を引き継いだ（同時編集、Q73）。対象は記事と、引き継がれた人のID。
    pub const EDIT_TAKEN_OVER: &str = "entry.edit_taken_over";
    /// 原文の更新を反映済みにした（Q164）。
    pub const TRANSLATION_SOURCE_REFLECTED: &str = "translation.source_reflected";
    /// 翻訳の元の記事を設定し直した（Q156）。
    pub const TRANSLATION_SOURCE_CHANGED: &str = "translation.source_changed";
    /// ワークスペースの設定（編集の引き継ぎを誰ができるか）を変えた。
    pub const WORKSPACE_SETTINGS_CHANGED: &str = "workspace.settings_changed";
    /// 「MCPでの下書き」を ON・OFF にした（07-ai-delivery.md「MCP」。詳細は変えた後の値 `{"enabled": bool}`）。
    pub const WORKSPACE_MCP_DRAFTS_CHANGED: &str = "workspace.mcp_drafts_changed";
    pub const SCHEDULE_CANCELLED: &str = "entry.schedule_cancelled";
    pub const SCHEDULE_CANCELLED_BY_CORRECTION: &str = "entry.schedule_cancelled_by_correction";
    pub const SCHEDULE_FAILED: &str = "entry.schedule_failed";
    /// 公開の終了の予約と、その取り消し（03-content-and-editing.md）。対象は記事のID。
    pub const ENTRY_UNPUBLISH_SCHEDULED: &str = "entry.unpublish_scheduled";
    pub const UNPUBLISH_SCHEDULE_CANCELLED: &str = "entry.unpublish_schedule_cancelled";
    pub const REVIEW_REVIEWER_CHANGED: &str = "review.reviewer_changed";
    pub const REVIEW_REJECTED: &str = "review.rejected";
    pub const REVIEW_WITHDRAWN: &str = "review.withdrawn";
    /// 訂正の説明の記入・書き直し（Q63）。
    pub const CORRECTION_NOTE_EDITED: &str = "correction.note_edited";
    pub const CORRECTION_TEMPLATES_CHANGED: &str = "correction.templates_changed";
    /// 既存のブログからの取り込み（対象は取り込んだ記事）。
    pub const ENTRIES_IMPORTED: &str = "entry.imported";
    /// 版の本文の抹消（重い操作として、誰が行っても記録する。対象は記事・版・削除したメディア）。
    pub const VERSION_ERASED: &str = "version.erased";
    pub const MEDIA_UPLOADED: &str = "media.uploaded";
    pub const MEDIA_DELETED: &str = "media.deleted";
    pub const WORKSPACE_LIMITS_CHANGED: &str = "workspace.limits_changed";
    /// ワークスペースのLLMの予算の上限を変えた（重い権限 manageLlm）。
    pub const BUDGET_CHANGED: &str = "budget.changed";
    /// 予算が足りずにLLMの呼び出しを断った（期間ごとに1回。ワークスペースの管理者に知らせる）。
    pub const BUDGET_EXHAUSTED: &str = "budget.exhausted";
    /// 訪問者向けの回答の予算が足りずに回答を断った（M4。期間ごとに1回。ワークスペースの管理者に知らせる）。
    pub const ANSWER_BUDGET_EXHAUSTED: &str = "budget.answer_exhausted";
    /// 編集者向けの支援の予算が足りずに支援を断った（M4。期間ごとに1回。ワークスペースの管理者に知らせる）。
    pub const ASSIST_BUDGET_EXHAUSTED: &str = "budget.assist_exhausted";
    /// 組織の月の上限に達して、埋め込みの作成を断った（組織の記録。月に1回、組織の管理者に知らせる。INV-ORG-07）。
    pub const ORGANIZATION_BUDGET_EXHAUSTED: &str = "budget.organization_exhausted";
    /// 組織の月の上限に達して、訪問者向けの回答を断った（組織の記録。月に1回、組織の管理者に知らせる）。
    pub const ORGANIZATION_ANSWER_BUDGET_EXHAUSTED: &str = "budget.organization_answer_exhausted";
    /// 組織の月の上限に達して、編集者向けの支援を断った（組織の記録。月に1回、組織の管理者に知らせる）。
    pub const ORGANIZATION_ASSIST_BUDGET_EXHAUSTED: &str = "budget.organization_assist_exhausted";
    /// 編集者向けのAI支援の有効・無効を変えた（M4。重い権限 manageLlm。詳細は変えた後の値）。
    pub const ASSIST_SETTINGS_CHANGED: &str = "assist.settings_changed";
    /// 回答の語り口と定型文を変えた（M4。重い権限 manageLlm。詳細は変えた項目の名前だけ）。
    pub const ANSWER_SETTINGS_CHANGED: &str = "answer.settings_changed";
    /// 質問ログの有効・無効と保存期間を変えた（ワークスペースの管理者。詳細は変えた後の値）。
    /// ワークスペースの LLM の接続設定の上書きを保存した・やめた（M4。詳細は変えた項目の名前だけ。キーは残さない）。
    pub const LLM_OVERRIDE_CHANGED: &str = "llm.override_changed";
    pub const LLM_OVERRIDE_REMOVED: &str = "llm.override_removed";
    pub const QUESTION_LOG_SETTINGS_CHANGED: &str = "question_log.settings_changed";
    /// 質問ログを見た（重い権限 viewQuestionLog。見るたびに記録する）。
    pub const QUESTION_LOG_VIEWED: &str = "question_log.viewed";
    /// 質問ログの候補を消した。
    pub const QUESTION_LOG_CANDIDATE_DELETED: &str = "question_log.candidate_deleted";
    /// 質問の埋め込みの作り直しを始めた（詳細は、始めたときの件数とトークン数の見積もり）。
    pub const QUESTION_LOG_REEMBEDDING_STARTED: &str = "question_log.reembedding_started";
    /// 埋め込みモデルの切り替えを始めた・再開した（サーバー管理者。インスタンス全体の記録）。
    pub const EMBEDDING_SWITCH_STARTED: &str = "embedding_switch.started";
    /// 関連記事の一括再計算を今すぐ始めた（M3。公開の操作と同じく、サーバー管理者が操作したときだけ）。
    pub const RELATED_RECOMPUTE_STARTED: &str = "related.recompute_started";
    pub const WEBHOOK_CREATED: &str = "webhook.created";
    /// 監査ログの書き出し先（ワークスペース）の作成・削除・再開（計画の14番）。
    pub const AUDIT_SINK_CREATED: &str = "audit_sink.created";
    pub const AUDIT_SINK_DELETED: &str = "audit_sink.deleted";
    pub const AUDIT_SINK_RESUMED: &str = "audit_sink.resumed";
    /// 管理者への通知（計画の15番）: ログイン失敗の急増・回数制限への到達の急増（インスタンス単位）。
    pub const ALERT_LOGIN_FAILURES: &str = "alert.login_failures";
    pub const ALERT_RATE_LIMITED: &str = "alert.rate_limited";
    /// サーバー管理者の作成（サーバー上のCLI。Q100）。
    pub const SERVER_ADMIN_CREATED: &str = "server_admin.created";
    /// 監査ログの書き出し先が、続けて送れずに止まった（7日。インスタンスとワークスペースの両方）。
    pub const AUDIT_EXPORT_STOPPED: &str = "audit_export.stopped";
    /// 設定ファイルから外した書き出し先を、起動のときに止めた。
    pub const AUDIT_EXPORT_REMOVED: &str = "audit_export.removed";
    /// 設定ファイルの書き出し先を再開した（サーバー上のコマンド、または外した書き出し先を設定に戻した起動）。
    pub const AUDIT_EXPORT_RESUMED: &str = "audit_export.resumed";
    pub const WEBHOOK_DELETED: &str = "webhook.deleted";
    pub const WEBHOOK_SECRET_ROTATED: &str = "webhook.secret_rotated";
    /// 組織の操作（11-permissions-and-audit.md「組織」）。対象のIDの先頭は、必ず組織のID
    /// （組織の監査ログを分けるときに、この記録を組織に結び付けるため）。
    pub const ORGANIZATION_CREATED: &str = "organization.created";
    /// 名前・slug・上限の変更（詳細は変えた項目の名前だけ）。
    pub const ORGANIZATION_UPDATED: &str = "organization.updated";
    /// 組織の LLM の接続設定の上書きを保存した・やめた（詳細は変えた項目の名前だけ。キーは残さない。INV-ORG-11）。
    pub const ORGANIZATION_LLM_CHANGED: &str = "organization.llm_changed";
    pub const ORGANIZATION_LLM_REMOVED: &str = "organization.llm_removed";
    /// 組織のOIDCの接続先を保存した・消した（詳細は変えた項目の名前だけ。秘密の値は残さない。組織の管理者に知らせる）。
    pub const ORGANIZATION_OIDC_CHANGED: &str = "organization.oidc_changed";
    pub const ORGANIZATION_OIDC_REMOVED: &str = "organization.oidc_removed";
    /// 組織のSSO必須を有効・無効にした（組織の管理者に知らせる。INV-ORG-15）。
    pub const SSO_REQUIRED_ENABLED: &str = "organization.sso_required_enabled";
    pub const SSO_REQUIRED_DISABLED: &str = "organization.sso_required_disabled";
    /// 組織のSSO必須の例外を、指定・延長した（詳細は期限）、取り消した（組織の管理者に知らせる。INV-ORG-16）。
    pub const SSO_EXEMPTION_SET: &str = "organization.sso_exemption_set";
    pub const SSO_EXEMPTION_REMOVED: &str = "organization.sso_exemption_removed";
    /// サーバー管理者が、組織にJITのドメインを割り当てた・外した（詳細はドメイン。組織の管理者に知らせる）。
    pub const ORGANIZATION_JIT_DOMAIN_ASSIGNED: &str = "organization.jit_domain_assigned";
    pub const ORGANIZATION_JIT_DOMAIN_UNASSIGNED: &str = "organization.jit_domain_unassigned";
    /// 組織のワークスペースの埋め込みのモデルの切り替えを、まとめて始めた（詳細は始めた数）。
    pub const ORGANIZATION_EMBEDDING_SWITCH_STARTED: &str = "organization.embedding_switch_started";
    /// 組織のワークスペースの LLM の上書きを、禁止した・禁止をやめた（詳細は変えた後の値）。
    pub const ORGANIZATION_WORKSPACE_LLM_CHANGED: &str = "organization.workspace_llm_changed";
    pub const ORGANIZATION_DELETED: &str = "organization.deleted";
    pub const ORGANIZATION_MEMBER_INVITED: &str = "organization.member_invited";
    pub const ORGANIZATION_MEMBER_JOINED: &str = "organization.member_joined";
    pub const ORGANIZATION_INVITATION_REVOKED: &str = "organization.invitation_revoked";
    pub const ORGANIZATION_ADMIN_GRANTED: &str = "organization.admin_granted";
    pub const ORGANIZATION_ADMIN_REVOKED: &str = "organization.admin_revoked";
    /// 組織から外した（その組織のワークスペースの所属もすべて外す。Q16）。
    pub const ORGANIZATION_MEMBER_REMOVED: &str = "organization.member_removed";
}

/// 1件を記録する。`workspace_id` が None ならインスタンス全体の記録。
/// サーバー管理者がワークスペースのデータを操作したときは、そのワークスペースのIDを渡す（Q122）。
pub async fn record<'e>(
    executor: impl PgExecutor<'e>,
    workspace_id: Option<Uuid>,
    actor_user_id: Option<Uuid>,
    action: &str,
    target_ids: &[Uuid],
) -> Result<()> {
    record_full(
        executor,
        workspace_id,
        actor_user_id,
        action,
        target_ids,
        NOTIFY.contains(&action),
        None,
    )
    .await
}

/// 管理者に知らせる操作（13-security.md「管理者への通知」、Q174、計画の15番）。どの記録でも知らせるもの。
/// 管理者のロールへの変更・重い権限の付与・管理者のパスワードのリセットは、場合によるので記録する側が決める（`record_notify`）。
pub const NOTIFY: &[&str] = &[
    action::ALERT_LOGIN_FAILURES,
    action::ALERT_RATE_LIMITED,
    action::SERVER_ADMIN_CREATED,
    action::EMERGENCY_SESSIONS_REVOKED,
    action::API_KEYS_ROTATED,
    action::SIGNING_KEYS_ROTATED,
    action::ENCRYPTION_KEY_ADDED,
    action::ENCRYPTION_KEY_REMOVED,
    action::MFA_RESET_ISSUED,
    action::MFA_RESET_COMPLETED,
    action::AUDIT_SINK_DELETED,
    action::AUDIT_EXPORT_STOPPED,
    action::USER_DISABLED,
    action::AUDIT_EXPORT_REMOVED,
    action::BUDGET_EXHAUSTED,
    action::ANSWER_BUDGET_EXHAUSTED,
    action::ASSIST_BUDGET_EXHAUSTED,
    action::ORGANIZATION_BUDGET_EXHAUSTED,
    action::ORGANIZATION_ANSWER_BUDGET_EXHAUSTED,
    action::ORGANIZATION_ASSIST_BUDGET_EXHAUSTED,
    action::TEMPLATE_SWITCHED,
    action::WORKSPACE_DELETED,
];

/// 知らせるかを記録する側が決める記録。
pub async fn record_notify<'e>(
    executor: impl PgExecutor<'e>,
    workspace_id: Option<Uuid>,
    actor_user_id: Option<Uuid>,
    action: &str,
    target_ids: &[Uuid],
    notify: bool,
) -> Result<()> {
    record_full(
        executor,
        workspace_id,
        actor_user_id,
        action,
        target_ids,
        notify || NOTIFY.contains(&action),
        None,
    )
    .await
}

/// 記録する。`details` は急増の通知（alert.*。インスタンス単位）と、組織の変更（変えた項目の名前）が使う
/// （13-security.md、計画の15番）。ワークスペースの記録は、そのワークスペースの組織の監査ログにも入る（Q10）。
pub async fn record_full<'e>(
    executor: impl PgExecutor<'e>,
    workspace_id: Option<Uuid>,
    actor_user_id: Option<Uuid>,
    action: &str,
    target_ids: &[Uuid],
    notify: bool,
    details: Option<&serde_json::Value>,
) -> Result<()> {
    insert(
        executor,
        Place::from(workspace_id),
        actor_user_id,
        action,
        target_ids,
        notify,
        details,
    )
    .await
}

/// 組織の操作を記録する（ワークスペースに属さない、組織の監査ログの記録。Q10）。
/// サーバー管理者が行った組織の操作も、ここに記録する。
pub async fn record_in_organization<'e>(
    executor: impl PgExecutor<'e>,
    organization_id: Uuid,
    actor_user_id: Option<Uuid>,
    action: &str,
    target_ids: &[Uuid],
    notify: bool,
    details: Option<&serde_json::Value>,
) -> Result<()> {
    insert(
        executor,
        Place::Organization(organization_id),
        actor_user_id,
        action,
        target_ids,
        notify || NOTIFY.contains(&action),
        details,
    )
    .await
}

/// 記録の置き場所。
#[derive(Debug, Clone, Copy)]
enum Place {
    Instance,
    /// ワークスペースの記録。組織は、記録したときのワークスペースの組織。
    Workspace(Uuid),
    /// 組織の操作。
    Organization(Uuid),
}

impl From<Option<Uuid>> for Place {
    fn from(workspace_id: Option<Uuid>) -> Self {
        workspace_id.map_or(Self::Instance, Self::Workspace)
    }
}

/// 確定していない記録の印（勧告的ロックの1つ目の鍵。"yomi" の4文字）。2つ目の鍵は、記録の時刻（秒）。
const UNCOMMITTED_MARK: i32 = 0x796f_6d69;

/// 1件を記録する。時刻は、トランザクションの始まりではなく、記録した時。
///
/// 確定するまで、時刻を書いた共有のロックを持つ。記録の時刻は、ロックを持った後に決める（ロックの時刻より前にならない）。
/// 記録したら、時間のかかる処理をせずに確定する。確定するまで、すべての書き出しが待つ。
///
/// 外部への書き出しは [`exportable_until`] でこれを見て、まだ確定していない
/// 記録を追い越さない（追い越すと、確定した後も送られない）。
async fn insert<'e>(
    executor: impl PgExecutor<'e>,
    place: Place,
    actor_user_id: Option<Uuid>,
    action: &str,
    target_ids: &[Uuid],
    notify: bool,
    details: Option<&serde_json::Value>,
) -> Result<()> {
    let (workspace_id, organization_id) = match place {
        Place::Instance => (None, None),
        Place::Workspace(ws) => (Some(ws), None),
        Place::Organization(org) => (None, Some(org)),
    };
    let targets: Vec<String> = target_ids.iter().map(Uuid::to_string).collect();
    sqlx::query(
        "INSERT INTO yomi.audit_log
             (id, workspace_id, organization_id, actor_user_id, action, target_ids, notify, details, created_at)
         SELECT $1, $2,
                COALESCE($3, (SELECT w.organization_id FROM yomi.workspaces w WHERE w.id = $2)),
                $4, $5, $6, $7, $8::jsonb, clock_timestamp()
         FROM (SELECT clock_timestamp() AS at OFFSET 0) mark
         CROSS JOIN LATERAL pg_advisory_xact_lock_shared(
             $9, floor(extract(epoch FROM mark.at))::bigint::bit(32)::int)",
    )
    .bind(Uuid::new_v4())
    .bind(workspace_id)
    .bind(organization_id)
    .bind(actor_user_id)
    .bind(action)
    .bind(targets)
    .bind(notify)
    .bind(details.map(serde_json::Value::to_string))
    .bind(UNCOMMITTED_MARK)
    .execute(executor)
    .await?;
    Ok(())
}

/// 外部への書き出しが送ってよい記録の、時刻の終わり。
#[derive(Debug, Clone)]
pub struct ExportableUntil {
    /// DB の比較にそのまま戻す文字列（Rust 側では解釈しない）。
    pub at: String,
    /// 確定していない記録を待っている秒数。待っていなければ 0。
    pub waiting_seconds: i64,
}

/// これより前の記録は、すべて確定している。5秒より前で、確定していない一番古い記録より前。
///
/// 記録を読む文より前に、別の文で呼ぶ（同じ文では、記録を読んだ時点の後に確定したものを見落とす）。
/// 5秒は、サーバーの時計が少し戻ったときと、古い版のサーバーが一緒に動いている間のための余裕。
pub async fn exportable_until(pool: &PgPool) -> Result<ExportableUntil> {
    let (at, waiting_seconds) = sqlx::query_as(
        r#"SELECT to_char(LEAST(now() - interval '5 seconds', oldest.at) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
                  COALESCE(GREATEST(extract(epoch FROM now() - oldest.at), 0), 0)::bigint
           FROM (SELECT to_timestamp(min(l.objid::bigint)) AS at
                 FROM pg_locks l
                 WHERE l.locktype = 'advisory' AND l.objsubid = 2 AND l.classid::bigint = $1
                   AND l.database = (SELECT d.oid FROM pg_database d WHERE d.datname = current_database())) oldest"#,
    )
    .bind(i64::from(UNCOMMITTED_MARK))
    .fetch_one(pool)
    .await?;
    Ok(ExportableUntil {
        at,
        waiting_seconds,
    })
}

/// 読む範囲（11-permissions-and-audit.md「閲覧の範囲」）。
#[derive(Debug, Clone, Copy)]
pub enum Scope {
    /// 1つのワークスペースの記録（そのワークスペースの管理者とサーバー管理者が読む）。
    Workspace(Uuid),
    /// インスタンス全体の記録（サーバー管理者だけが読む）。
    Instance,
    /// 1つの組織の記録: 組織の操作と、その組織のワークスペースの記録（組織の管理者とサーバー管理者が読む。Q10）。
    Organization(Uuid),
}

/// 読み出した1件。記録した値だけを返す（内容は記録していない。INV-AUD-01）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: Uuid,
    pub workspace_id: Option<Uuid>,
    /// 記録の組織（組織の操作と、組織のワークスペースの記録。Q10）。インスタンスの記録は null。
    pub organization_id: Option<Uuid>,
    pub actor_user_id: Option<Uuid>,
    pub action: String,
    pub target_ids: Vec<String>,
    pub created_at: String,
    /// 管理者に知らせる記録か（計画の15番）。
    pub notify: bool,
    /// 急増の通知の詳細（件数・期間・件数の多いIPアドレスや利用者）。それ以外の記録は null。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// 外部への書き出しとダウンロードの1行（内容は入らない。INV-AUD-01）。名前は受け手が使うので変えない。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Line<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub id: Uuid,
    pub at: &'a str,
    pub workspace_id: Option<Uuid>,
    pub organization_id: Option<Uuid>,
    pub actor_user_id: Option<Uuid>,
    pub action: &'a str,
    pub target_ids: &'a [String],
    /// 管理者に知らせる記録か。
    pub notify: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<&'a serde_json::Value>,
}

/// 記録を1行の形にする。
pub fn line(e: &Entry) -> Line<'_> {
    Line {
        kind: "audit",
        id: e.id,
        at: &e.created_at,
        workspace_id: e.workspace_id,
        organization_id: e.organization_id,
        actor_user_id: e.actor_user_id,
        action: &e.action,
        target_ids: &e.target_ids,
        notify: e.notify,
        details: e.details.as_ref(),
    }
}

/// 読み出す列（`Row` の順）。表の別名は `a`。
pub const COLUMNS: &str = r#"a.id, a.workspace_id, a.organization_id, a.actor_user_id, a.action, a.target_ids,
       to_char(a.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), a.notify, a.details::text"#;

/// 読み出した行（ID, ワークスペース, 組織, 操作した人, 操作の種類, 対象, 時刻, 通知か, 詳細）。
pub type Row = (
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    String,
    Vec<String>,
    String,
    bool,
    Option<String>,
);

/// 行を記録にする。
pub fn entry(row: Row) -> Entry {
    let (
        id,
        workspace_id,
        organization_id,
        actor_user_id,
        action,
        target_ids,
        created_at,
        notify,
        details,
    ) = row;
    Entry {
        id,
        workspace_id,
        organization_id,
        actor_user_id,
        action,
        target_ids,
        created_at,
        notify,
        details: details.and_then(|d| serde_json::from_str(&d).ok()),
    }
}

/// 絞り込み（どれも省略できる）。時刻は確かめ済みの RFC 3339。
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub action: Option<String>,
    pub actor_user_id: Option<Uuid>,
    /// この時刻から（含む）。
    pub from: Option<String>,
    /// この時刻まで（含まない）。
    pub to: Option<String>,
}

/// 新しい順に読む。`before` を渡すと、その記録より古いものから読む（同じ範囲の記録のIDに限る）。
/// 範囲の外の `before` は、範囲の中に無いのと同じに扱う（何も返さない）。
pub async fn list(
    pool: &PgPool,
    scope: Scope,
    filter: &Filter,
    before: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Entry>> {
    // 範囲ごとに条件を固定の SQL にする（汎用のプランでも、範囲の索引を使えるように）
    let (id, of_a, of_b) = match scope {
        Scope::Workspace(ws) => (Some(ws), "a.workspace_id = $1", "b.workspace_id = $1"),
        Scope::Instance => (
            None,
            "a.workspace_id IS NULL AND $1::uuid IS NULL",
            "b.workspace_id IS NULL",
        ),
        Scope::Organization(org) => (
            Some(org),
            "a.organization_id = $1",
            "b.organization_id = $1",
        ),
    };
    let rows: Vec<Row> = sqlx::query_as(crate::sql!(
        r"SELECT {COLUMNS}
           FROM yomi.audit_log a
           WHERE {of_a}
             AND ($2::uuid IS NULL OR (a.created_at, a.id) < (
                   SELECT b.created_at, b.id FROM yomi.audit_log b
                   WHERE b.id = $2 AND {of_b}))
             AND ($4::text IS NULL OR a.action = $4)
             AND ($5::uuid IS NULL OR a.actor_user_id = $5)
             AND ($6::timestamptz IS NULL OR a.created_at >= $6::timestamptz)
             AND ($7::timestamptz IS NULL OR a.created_at < $7::timestamptz)
           ORDER BY a.created_at DESC, a.id DESC
           LIMIT $3"
    ))
    .bind(id)
    .bind(before)
    .bind(limit)
    .bind(&filter.action)
    .bind(filter.actor_user_id)
    .bind(&filter.from)
    .bind(&filter.to)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(entry).collect())
}
