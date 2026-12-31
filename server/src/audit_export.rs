//! 監査ログの外部への書き出し（11-permissions-and-audit.md「外部への書き出し」、Q81、計画の14番）。
//!
//! - 書き出し先は3段。インスタンス全体（設定ファイル。標準出力・ファイル・Webhook）にはすべての記録を、
//!   ワークスペースの書き出し先（Webhook。そのワークスペースの管理者が作る）にはそのワークスペースの記録だけを、
//!   組織の書き出し先（Webhook。その組織の管理者が作る）には組織の操作とその組織のワークスペースの記録だけを出す
//!   （原則6、INV-AUD-03、Q10）。
//! - 記録した時点では送らない。常駐の処理が、書き出し先ごとに「どこまで送ったか」（記録の時刻とIDの組）を覚えて、
//!   記録の順に最大100件ずつ送る。失敗したらやり直す（原則5）。送信のたびにDBの接続を返し、送った後に、読んだときから
//!   変わっていなければ進める。サーバーが急に止まったときなどは、同じ記録が2回届くことがある（記録のIDで見分けられる）。
//! - インスタンス全体の書き出し先と、ワークスペース・組織の書き出し先は、別々に見回る。後者は、上限の数まで並べて送り、
//!   1つの組織に枠を使い切らせない（13-security.md「組織ごとの上限」）。
//! - 確定が前後しても取りこぼさないよう、確定していない一番古い記録より前（遅くとも5秒前まで）の記録だけを送る
//!   （`audit::exportable_until`、2026-12-31 持ち主の判断）。長く待っているときは、ログに警告を出す。
//! - 1行は `audit::line` の形（内容は入らない。INV-AUD-01）。Webhook は `application/x-ndjson` で、記事の Webhook と同じ
//!   形式の署名を付ける（署名のIDは、まとめて送る最初の記録のID。やり直しても変わらない）。
//! - 止まったら、ログと監査ログ（管理者への通知）に残す。設定ファイルの書き出し先は `yomi-server resume-audit-export` で再開する。
//! - 7日間続けて送れなければ「停止」にする。停止した書き出し先は飛ばし、管理者が再開するまで送らない。
//! - 設定ファイルから外した書き出し先は、起動のときに止める（保存期間を過ぎた記録の削除を待たせない）。進み具合は残すので、
//!   同じ書き出し先を戻すと、次の起動で続きから送る。複数のサーバーは同じ設定で動かす前提。
//! - Webhook の送信は、外部への送信の共通の仕組み（egress）だけを通す。

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, Result};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::task::{JoinError, JoinSet};
use tokio::time::Instant;
use uuid::Uuid;

use crate::audit::{self, Entry};
use crate::config::AuditExportConfig;
use crate::egress::{Egress, EgressRequest};
use crate::http::AppState;
use crate::keys::KeyRing;
use crate::organization_slots::{OrganizationSlot, OrganizationSlots, Tenant};
use crate::periodic::{self, Task};
use crate::webhooks;

/// 1回に送る件数の上限。
pub const BATCH: i64 = 100;
/// 書き出し先を見る間隔。
const TICK: Duration = Duration::from_secs(2);
/// 失敗した書き出し先を、次に試すまでの間隔（秒）。
const RETRY_SECONDS: f64 = 60.0;
/// 続けて失敗したら停止にするまでの時間（秒）。
const STOP_AFTER_SECONDS: f64 = 7.0 * 24.0 * 60.0 * 60.0;
/// 1回の見回りで、1つの書き出し先に送るまとまりの数の上限（ほかの書き出し先を待たせないため）。
const MAX_BATCHES_PER_TICK: usize = 10;
/// 1回の見回りで、1つの書き出し先に送り続ける時間の上限。過ぎたら次のまとまりを始めない。
const MAX_TIME_PER_SINK: Duration = Duration::from_secs(30);
/// 確定していない記録を待っている時間を見る間隔と、警告を出すまでの秒数。
const WAITING_CHECK: Duration = Duration::from_secs(60);
const WAITING_WARN_SECONDS: i64 = 60;
/// ワークスペースと組織の書き出し先に、同時に送る数。
const PARALLEL_SINKS: usize = 8;
/// ワークスペースと組織の1回の見回りで、新しい書き出し先に送り始める時間の上限。残りは次の見回りで先に送る。
const MAX_ROUND: Duration = Duration::from_secs(30);

/// 設定ファイルから外して止めた印（`last_error` に入れる）。送れずに止まったものと区別する。
const REMOVED_FROM_CONFIG: &str = "removed_from_config";

/// 秘密の暗号化のAAD（書き出し先ごと）。
pub fn secret_aad(sink_id: Uuid) -> Vec<u8> {
    format!("yomi:audit-sink-secret:{sink_id}").into_bytes()
}

/// 書き出し先。
enum Target {
    Stdout,
    File(PathBuf),
    /// URL と、署名の秘密（入れ替え中でも1つ）。
    Webhook {
        url: String,
        secret: Vec<u8>,
    },
    /// 送れない（理由のコード）。送信の失敗と同じように、間を空けてやり直し、続けば止める。
    Unusable(&'static str),
}

/// 進み具合の行（インスタンスのものは `sink_key`、ワークスペースと組織のものは書き出し先のID）。
enum Cursor {
    Instance(String),
    Sink(Uuid),
}

/// 書き出し先に送る記録の範囲。
#[derive(Debug, Clone, Copy)]
enum Range {
    /// すべての記録（インスタンス全体の書き出し先）。
    All,
    /// そのワークスペースの記録。
    Workspace(Uuid),
    /// 組織の操作と、その組織のワークスペースの記録（Q10）。
    Organization(Uuid),
}

impl Range {
    /// 管理者が決めた宛先か（インスタンス全体の書き出し先は設定ファイルで決める）。
    fn chosen_by_admin(self) -> bool {
        !matches!(self, Range::All)
    }
}

/// 進み具合（記録の時刻とID）。時刻は文字列のまま DB の比較に戻す（Rust 側では解釈しない）。
type CursorRow = (String, Uuid);

/// 送る記録（進み具合より後で、`audit::exportable_until` より前のもの）。
async fn next_batch(pool: &PgPool, range: Range, cursor: &CursorRow) -> Result<Vec<Entry>> {
    let (workspace, organization) = match range {
        Range::All => (None, None),
        Range::Workspace(id) => (Some(id), None),
        Range::Organization(id) => (None, Some(id)),
    };
    let until = audit::exportable_until(pool).await?;
    let rows: Vec<audit::Row> = sqlx::query_as(crate::sql!(
        r"SELECT {}
           FROM yomi.audit_log a
           WHERE ($1::uuid IS NULL OR a.workspace_id = $1)
             AND ($5::uuid IS NULL OR a.organization_id = $5)
             AND (a.created_at, a.id) > ($2::timestamptz, $3)
             AND a.created_at < $6::timestamptz
           ORDER BY a.created_at, a.id
           LIMIT $4",
        audit::COLUMNS
    ))
    .bind(workspace)
    .bind(&cursor.0)
    .bind(cursor.1)
    .bind(BATCH)
    .bind(organization)
    .bind(until.at)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(audit::entry).collect())
}

/// 1行1件の JSON。
fn ndjson(entries: &[Entry]) -> Result<String> {
    let mut out = String::new();
    for e in entries {
        out.push_str(&serde_json::to_string(&audit::line(e))?);
        out.push('\n');
    }
    Ok(out)
}

/// 送る。失敗の理由のコードを返す（内容や相手の応答の本文は含めない）。
async fn send(
    target: &Target,
    egress: Option<&Egress>,
    pool: &PgPool,
    entries: &[Entry],
) -> Result<(), String> {
    let body = ndjson(entries).map_err(|_| "encode".to_owned())?;
    match target {
        Target::Unusable(code) => Err((*code).to_owned()),
        Target::Stdout => {
            use std::io::Write as _;
            let mut out = std::io::stdout().lock();
            out.write_all(body.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|_| "stdout".to_owned())
        }
        Target::File(path) => {
            use tokio::io::AsyncWriteExt as _;
            let mut f = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .await
                .map_err(|_| "file_open".to_owned())?;
            f.write_all(body.as_bytes())
                .await
                .map_err(|_| "file_write".to_owned())?;
            f.flush().await.map_err(|_| "file_write".to_owned())
        }
        Target::Webhook { url, secret } => {
            let egress = egress.ok_or_else(|| "egress_unavailable".to_owned())?;
            let timestamp: i64 = sqlx::query_scalar("SELECT extract(epoch FROM now())::bigint")
                .fetch_one(pool)
                .await
                .map_err(|_| "internal_error".to_owned())?;
            let first = entries.first().map_or(Uuid::nil(), |e| e.id);
            let signature =
                webhooks::signature_header(&[secret.as_slice()], timestamp, first, &body);
            let request = EgressRequest {
                method: hyper::Method::POST,
                url: url.clone(),
                headers: vec![
                    (
                        hyper::header::CONTENT_TYPE,
                        hyper::header::HeaderValue::from_static("application/x-ndjson"),
                    ),
                    (
                        hyper::header::USER_AGENT,
                        hyper::header::HeaderValue::from_static("yomi-audit/1"),
                    ),
                    (
                        hyper::header::HeaderName::from_static(webhooks::SIGNATURE_HEADER),
                        hyper::header::HeaderValue::from_str(&signature)
                            .map_err(|_| "signature".to_owned())?,
                    ),
                ],
                body: body.into_bytes(),
                read_body_limit: None,
            };
            match egress.send(request).await {
                Ok(res) if (200..300).contains(&res.status) => Ok(()),
                Ok(_) => Err("http_status".to_owned()),
                Err(e) => Err(e.code().to_owned()),
            }
        }
    }
}

/// 進み具合を読む（停止・やり直しを待つ間・消えた書き出し先は None）。
async fn read_cursor(pool: &PgPool, cursor: &Cursor) -> Result<Option<CursorRow>> {
    let row = match cursor {
        Cursor::Instance(key) => {
            sqlx::query_as(
                r#"SELECT to_char(cursor_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), cursor_id
                   FROM yomi.audit_export_cursors
                   WHERE sink_key = $1 AND stopped_at IS NULL
                     AND (failing_since IS NULL OR last_attempt_at < now() - make_interval(secs => $2))"#,
            )
            .bind(key)
            .bind(RETRY_SECONDS)
            .fetch_optional(pool)
            .await?
        }
        Cursor::Sink(id) => {
            sqlx::query_as(
                r#"SELECT to_char(cursor_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), cursor_id
                   FROM yomi.audit_sinks
                   WHERE id = $1 AND stopped_at IS NULL
                     AND (failing_since IS NULL OR last_attempt_at < now() - make_interval(secs => $2))"#,
            )
            .bind(*id)
            .bind(RETRY_SECONDS)
            .fetch_optional(pool)
            .await?
        }
    };
    Ok(row)
}

/// 成功: 進み具合を進め、失敗の記録を消す。どちらの文も、読んだときの進み具合（$2, $3）から変わっていないときだけ書く。
/// 送っている間に止められていたら、止めた理由（設定から外した印など）は残す。
const ADVANCE_INSTANCE: &str = "UPDATE yomi.audit_export_cursors
     SET cursor_at = $4::timestamptz, cursor_id = $5, failing_since = NULL, last_attempt_at = now(),
         last_error = CASE WHEN stopped_at IS NULL THEN NULL ELSE last_error END
     WHERE sink_key = $1 AND cursor_at = $2::timestamptz AND cursor_id = $3";
const ADVANCE_SINK: &str = "UPDATE yomi.audit_sinks
     SET cursor_at = $4::timestamptz, cursor_id = $5, failing_since = NULL, last_attempt_at = now(),
         last_error = CASE WHEN stopped_at IS NULL THEN NULL ELSE last_error END
     WHERE id = $1::uuid AND cursor_at = $2::timestamptz AND cursor_id = $3";
/// 失敗: 理由を記録し、続いて7日を過ぎたら停止にする。
const FAIL_INSTANCE: &str = "UPDATE yomi.audit_export_cursors
     SET failing_since = COALESCE(failing_since, now()), last_error = $4, last_attempt_at = now(),
         stopped_at = CASE WHEN COALESCE(failing_since, now()) < now() - make_interval(secs => $5) THEN now() END
     WHERE sink_key = $1 AND cursor_at = $2::timestamptz AND cursor_id = $3 AND stopped_at IS NULL
     RETURNING stopped_at IS NOT NULL";
const FAIL_SINK: &str = "UPDATE yomi.audit_sinks
     SET failing_since = COALESCE(failing_since, now()), last_error = $4, last_attempt_at = now(),
         stopped_at = CASE WHEN COALESCE(failing_since, now()) < now() - make_interval(secs => $5) THEN now() END
     WHERE id = $1::uuid AND cursor_at = $2::timestamptz AND cursor_id = $3 AND stopped_at IS NULL
     RETURNING stopped_at IS NOT NULL";

/// 送った結果を記録する。送っている間に、ほかの処理が進めていたか、書き出し先が消えていたら、何も書かずに false を返す。
async fn record(
    pool: &PgPool,
    cursor: &Cursor,
    range: Range,
    from: &CursorRow,
    last: &Entry,
    error: Option<&str>,
) -> Result<bool> {
    let (key, advance, fail) = match cursor {
        Cursor::Instance(k) => (k.clone(), ADVANCE_INSTANCE, FAIL_INSTANCE),
        Cursor::Sink(id) => (id.to_string(), ADVANCE_SINK, FAIL_SINK),
    };
    let Some(code) = error else {
        let advanced = sqlx::query(advance)
            .bind(&key)
            .bind(&from.0)
            .bind(from.1)
            .bind(&last.created_at)
            .bind(last.id)
            .execute(pool)
            .await?;
        return Ok(advanced.rows_affected() > 0);
    };
    let mut tx = pool.begin().await?;
    let stopped: Option<bool> = sqlx::query_scalar(fail)
        .bind(&key)
        .bind(&from.0)
        .bind(from.1)
        .bind(code)
        .bind(STOP_AFTER_SECONDS)
        .fetch_optional(&mut *tx)
        .await?;
    // 停止した行には書かないので、止まったときに1回だけここに来る
    if stopped == Some(true) {
        record_stopped(&mut tx, cursor, range, code).await?;
    }
    tx.commit().await?;
    Ok(stopped.is_some())
}

/// 書き出し先が止まったことを、ログと監査ログ（管理者への通知）に残す。
/// 設定ファイルの書き出し先の名前は URL を含むので、ログには種類だけを出す。
async fn record_stopped(
    tx: &mut Transaction<'_, Postgres>,
    cursor: &Cursor,
    range: Range,
    code: &str,
) -> Result<()> {
    let (sink, targets) = match cursor {
        Cursor::Instance(key) => (
            key.split(':').next().unwrap_or("instance").to_owned(),
            Vec::new(),
        ),
        Cursor::Sink(id) => (id.to_string(), vec![*id]),
    };
    tracing::error!(sink = %sink, error = %code, "audit export: a destination failed for 7 days and was stopped");
    let action = audit::action::AUDIT_EXPORT_STOPPED;
    match range {
        Range::All => audit::record(&mut **tx, None, None, action, &targets).await,
        Range::Workspace(ws) => audit::record(&mut **tx, Some(ws), None, action, &targets).await,
        Range::Organization(org) => {
            let targets: Vec<Uuid> = std::iter::once(org).chain(targets).collect();
            audit::record_in_organization(&mut **tx, org, None, action, &targets, true, None).await
        }
    }
}

/// 止まっている設定ファイルの書き出し先を再開する（サーバー上のコマンドだけが呼ぶ）。今の設定にあるものだけを対象にする。
/// 続きの記録から送る。止まっている間に保存期間を過ぎて消えた記録は送れない。再開した書き出し先の名前を返す。
pub async fn resume_instance_sinks(
    pool: &PgPool,
    config: &AuditExportConfig,
) -> Result<Vec<String>> {
    let mut tx = pool.begin().await?;
    let mut resumed: Vec<String> = sqlx::query_scalar(
        "UPDATE yomi.audit_export_cursors
         SET stopped_at = NULL, failing_since = NULL, last_error = NULL
         WHERE sink_key = ANY($1) AND stopped_at IS NOT NULL
         RETURNING sink_key",
    )
    .bind(instance_sinks(config))
    .fetch_all(&mut *tx)
    .await?;
    resumed.sort();
    if !resumed.is_empty() {
        audit::record(
            &mut *tx,
            None,
            None,
            audit::action::AUDIT_EXPORT_RESUMED,
            &[],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(resumed)
}

/// 1つの書き出し先に、たまっている記録を送る。
async fn drain(state: &AppState, cursor: &Cursor, range: Range, target: &Target) -> Result<()> {
    // ワークスペースと組織の書き出し先は、その管理者が決めた宛先（どちらもワークスペースの宛先と同じ検査）
    let egress = state.egress.as_ref().map(|e| {
        if range.chosen_by_admin() {
            e.for_workspace_destinations()
        } else {
            e.clone()
        }
    });
    let started = Instant::now();
    for _ in 0..MAX_BATCHES_PER_TICK {
        if started.elapsed() >= MAX_TIME_PER_SINK {
            return Ok(());
        }
        let Some(from) = read_cursor(&state.pool, cursor).await? else {
            return Ok(());
        };
        let entries = next_batch(&state.pool, range, &from).await?;
        let Some(last) = entries.last() else {
            return Ok(());
        };
        let failed = send(target, egress.as_ref(), &state.pool, &entries)
            .await
            .err();
        let recorded = record(&state.pool, cursor, range, &from, last, failed.as_deref()).await?;
        if let Some(code) = failed {
            tracing::warn!(error = %code, "audit export: a destination did not accept records");
            return Ok(());
        }
        if !recorded || i64::try_from(entries.len()).is_ok_and(|count| count < BATCH) {
            return Ok(());
        }
    }
    Ok(())
}

/// インスタンス全体の書き出し先の名前（進み具合の行のキー）。
fn instance_sinks(config: &AuditExportConfig) -> Vec<String> {
    let mut out = Vec::new();
    if config.stdout {
        out.push("stdout".to_owned());
    }
    if let Some(path) = &config.file {
        out.push(format!("file:{}", path.display()));
    }
    for hook in &config.webhooks {
        out.push(format!("webhook:{}", hook.url));
    }
    out
}

/// インスタンス全体の書き出し先の進み具合の行を、今の設定に合わせる（サーバーの起動のときに呼ぶ）。
/// - 初めて設定したものは、その時点から送る
/// - 設定から外したものは止める（`purge_audit_log` は止まった書き出し先を待たない）
/// - 外して止めたものが設定に戻ったら、続きから送る。送れずに止まったものは、戻しても止まったまま（コマンドで再開する）
pub async fn register_instance_sinks(pool: &PgPool, config: &AuditExportConfig) -> Result<()> {
    let keys = instance_sinks(config);
    let mut tx = pool.begin().await?;
    let removed = sqlx::query(
        "UPDATE yomi.audit_export_cursors
         SET stopped_at = now(), failing_since = NULL, last_error = $2
         WHERE sink_key <> ALL($1) AND stopped_at IS NULL",
    )
    .bind(&keys)
    .bind(REMOVED_FROM_CONFIG)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let restored = sqlx::query(
        "UPDATE yomi.audit_export_cursors
         SET stopped_at = NULL, last_error = NULL
         WHERE sink_key = ANY($1) AND last_error = $2",
    )
    .bind(&keys)
    .bind(REMOVED_FROM_CONFIG)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    for key in &keys {
        sqlx::query(
            "INSERT INTO yomi.audit_export_cursors (sink_key) VALUES ($1) ON CONFLICT DO NOTHING",
        )
        .bind(key)
        .execute(&mut *tx)
        .await?;
    }
    // 書き出し先の名前は URL を含むので、ログと監査ログには出さない
    if removed > 0 {
        tracing::warn!(
            count = removed,
            "audit export: destinations removed from the config were stopped"
        );
        audit::record(
            &mut *tx,
            None,
            None,
            audit::action::AUDIT_EXPORT_REMOVED,
            &[],
        )
        .await?;
    }
    if restored > 0 {
        audit::record(
            &mut *tx,
            None,
            None,
            audit::action::AUDIT_EXPORT_RESUMED,
            &[],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// インスタンス全体の書き出し先（進み具合の行と、送る先）。
async fn instance_targets(config: &AuditExportConfig) -> Vec<(Cursor, Target)> {
    let mut out = Vec::new();
    if config.stdout {
        out.push((Cursor::Instance("stdout".to_owned()), Target::Stdout));
    }
    if let Some(path) = &config.file {
        let key = format!("file:{}", path.display());
        out.push((Cursor::Instance(key), Target::File(path.clone())));
    }
    for (at, hook) in config.webhooks.iter().enumerate() {
        // 同じ URL は進み具合も同じ。2つ書かれていても、1回だけ送る
        if config.webhooks[..at].iter().any(|h| h.url == hook.url) {
            continue;
        }
        // 秘密のファイルは送るたびに読む（入れ替えたら、再起動しなくても新しい秘密で署名する）
        let target = match tokio::fs::read_to_string(&hook.secret_file).await {
            Ok(secret) => Target::Webhook {
                url: hook.url.clone(),
                secret: secret.trim().as_bytes().to_vec(),
            },
            Err(_) => Target::Unusable("secret_unreadable"),
        };
        out.push((Cursor::Instance(format!("webhook:{}", hook.url)), target));
    }
    out
}

/// インスタンス全体の書き出し先の、1回の見回り。数は設定ファイルで決まるので、すべて並べて送る。
async fn export_instance(state: &AppState) -> Result<()> {
    let mut running = JoinSet::new();
    for (cursor, target) in instance_targets(&state.config.audit_export).await {
        let state = state.clone();
        running.spawn(async move {
            drain(&state, &cursor, Range::All, &target)
                .await
                .context("export to a destination in the config")
        });
    }
    finish(running).await;
    Ok(())
}

/// ワークスペースと組織の書き出し先の行（ID、ワークスペース、組織、URL、暗号化した秘密、
/// 枠を数える組織（ワークスペースのものは、その属する組織）、枠を分け合う組織がほかにあるか）。
type SinkRow = (
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    String,
    Vec<u8>,
    Uuid,
    bool,
);

/// 送る順（しばらく送っていないものが先）に並べた、ワークスペースと組織の書き出し先。
async fn due_sinks(pool: &PgPool) -> Result<Vec<SinkRow>> {
    Ok(sqlx::query_as(
        "SELECT s.id, s.workspace_id, s.organization_id, s.url, s.secret_enc, o.id,
                EXISTS (SELECT 1 FROM yomi.workspaces other WHERE other.organization_id <> o.id)
         FROM yomi.audit_sinks s
         LEFT JOIN yomi.workspaces w ON w.id = s.workspace_id
         JOIN yomi.organizations o ON o.id = COALESCE(s.organization_id, w.organization_id)
         WHERE s.stopped_at IS NULL
           AND (s.failing_since IS NULL OR s.last_attempt_at < now() - make_interval(secs => $1))
         ORDER BY s.last_attempt_at NULLS FIRST, s.created_at",
    )
    .bind(RETRY_SECONDS)
    .fetch_all(pool)
    .await?)
}

/// 待たずに枠を取る。全体か、その組織の枠が空いていなければ `None`。
fn slot_for(slots: &OrganizationSlots, sink: &SinkRow) -> Option<OrganizationSlot> {
    let (.., organization_id, shares_instance) = sink;
    let tenant = Tenant {
        organization_id: *organization_id,
        shares_instance: *shares_instance,
    };
    slots.try_charge(slots.try_acquire_unassigned()?, Some(tenant))
}

/// ワークスペースと組織の書き出し先の、1回の見回り。枠が空くたびに、順に見て始められるものを始める。
async fn export_tenants(state: &AppState) -> Result<()> {
    let slots = OrganizationSlots::new(PARALLEL_SINKS);
    let started = Instant::now();
    let mut waiting = due_sinks(&state.pool).await?;
    let mut running = JoinSet::new();
    while !waiting.is_empty() && started.elapsed() < MAX_ROUND {
        let mut later = Vec::new();
        for sink in waiting {
            let Some(slot) = slot_for(&slots, &sink) else {
                later.push(sink);
                continue;
            };
            let state = state.clone();
            running.spawn(async move {
                let _slot = slot;
                let id = sink.0;
                export_sink(&state, sink)
                    .await
                    .with_context(|| format!("export to the destination {id}"))
            });
        }
        waiting = later;
        if let Some(done) = running.join_next().await {
            report(done);
        }
    }
    finish(running).await;
    Ok(())
}

/// ワークスペースか組織の、1つの書き出し先に送る。
async fn export_sink(state: &AppState, sink: SinkRow) -> Result<()> {
    let (id, workspace_id, organization_id, url, secret_enc, ..) = sink;
    // 表の制約で、どちらか一方だけが入っている
    let range = match (workspace_id, organization_id) {
        (Some(ws), _) => Range::Workspace(ws),
        (None, Some(org)) => Range::Organization(org),
        (None, None) => return Ok(()),
    };
    let target = match state.keys.decrypt(&secret_enc, &secret_aad(id)) {
        Ok(secret) => Target::Webhook { url, secret },
        Err(_) => Target::Unusable("secret_unreadable"),
    };
    drain(state, &Cursor::Sink(id), range, &target).await
}

/// 並べて始めた送信が終わるのを待つ。1つの失敗で、ほかを止めない。
async fn finish(mut running: JoinSet<Result<()>>) {
    while let Some(done) = running.join_next().await {
        report(done);
    }
}

/// 送信の処理そのものの失敗（DBに届かないなど）を、ログに出す。
fn report(done: Result<Result<()>, JoinError>) {
    match done {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::error!("audit export: {e:#}"),
        Err(e) => tracing::error!("audit export: a destination task ended early: {e}"),
    }
}

/// すべての書き出し先の、1回の見回り。
pub async fn tick(state: &AppState) -> Result<()> {
    let (instance, tenants) = tokio::join!(export_instance(state), export_tenants(state));
    instance.and(tenants)
}

/// 書き出しの常駐の処理を始める。インスタンス全体の書き出し先が、ワークスペースと組織の遅い書き出し先を待たないよう、
/// 見回りを分ける。
pub fn spawn(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(e) = register_instance_sinks(&state.pool, &state.config.audit_export).await {
            tracing::error!("audit export: cannot register the destinations: {e:#}");
        }
        tokio::join!(
            patrol(&state, Task::AuditExport, || export_instance(&state)),
            patrol(&state, Task::TenantAuditExport, || export_tenants(&state)),
            warn_when_waiting(&state.pool),
        );
    })
}

/// 確定していない記録を長く待っていて、書き出しが止まっているときに、ログで知らせる。
async fn warn_when_waiting(pool: &PgPool) {
    let mut ticker = tokio::time::interval(WAITING_CHECK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        match audit::exportable_until(pool).await {
            Ok(until) if until.waiting_seconds >= WAITING_WARN_SECONDS => tracing::warn!(
                seconds = until.waiting_seconds,
                "audit export: waiting for a transaction that recorded an audit log entry and has not been committed"
            ),
            Ok(_) => {}
            Err(e) => tracing::error!("audit export: {e:#}"),
        }
    }
}

/// 見回りを繰り返す。複数のプロセスで動かしても、1つのプロセスだけが書き出す（同じ記録を二重に送らない。Q3）。
async fn patrol<F>(state: &AppState, task: Task, round: impl Fn() -> F)
where
    F: Future<Output = Result<()>>,
{
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        match periodic::exclusively(&state.pool, task, round()).await {
            Ok(Some(Ok(())) | None) => {}
            Ok(Some(Err(e))) | Err(e) => tracing::error!("audit export: {e:#}"),
        }
    }
}

/// ワークスペースの書き出し先の秘密を作り、暗号化したものと一緒に返す。
pub fn new_secret(keys: &KeyRing, sink_id: Uuid) -> Result<(String, Vec<u8>)> {
    let secret = webhooks::generate_secret();
    let sealed = keys.encrypt(secret.as_bytes(), &secret_aad(sink_id))?;
    Ok((secret, sealed))
}
