//! 常駐の定期処理を、同じDBを使うプロセスのうち1つだけで行う（13-security.md「複数のプロセス」、Q3）。
//!
//! 各回の処理の前に、処理ごとのDBの勧告的ロックを試す。取れたプロセスだけがその回を行い、取れなければその回は
//! 飛ばす（他のプロセスが行っている）。ロックはトランザクションに結び付けるので、処理が終わるか、失敗するか、
//! プロセスが止まって接続が切れれば外れる。

use std::future::Future;

use anyhow::{Context as _, Result};
use sqlx::PgPool;

/// 定期処理の種類（ロックの名前）。
#[derive(Debug, Clone, Copy)]
pub enum Task {
    /// 保存期間を過ぎた記録の削除（`worker::spawn_sweeper`）。
    Sweeper,
    /// 監査ログの外部への書き出しのうち、インスタンス全体の書き出し先（`audit_export`）。
    AuditExport,
    /// 監査ログの外部への書き出しのうち、ワークスペースと組織の書き出し先（`audit_export`）。
    TenantAuditExport,
    /// 管理者への通知の急増の検知（`alerts`）。
    Alerts,
    /// 関連記事の毎日の一括計算を積む（`search::batch`）。
    RelatedBatchScheduler,
    /// この機能より前に公開した版への署名（`signing_backfill`）。
    SigningBackfill,
    /// リンクと引用元の見張り（`link_check::runner`）。
    LinkCheck,
}

impl Task {
    fn lock_name(self) -> &'static str {
        match self {
            Self::Sweeper => "yomi:periodic:sweeper",
            Self::AuditExport => "yomi:periodic:audit_export",
            Self::TenantAuditExport => "yomi:periodic:tenant_audit_export",
            Self::Alerts => "yomi:periodic:alerts",
            Self::RelatedBatchScheduler => "yomi:periodic:related_batch_scheduler",
            Self::SigningBackfill => "yomi:periodic:signing_backfill",
            Self::LinkCheck => "yomi:periodic:link_check",
        }
    }
}

/// ロックを取れたら `work` を行い、その結果を返す。他のプロセスが行っていれば行わずに `None`。
/// 外側の `Err` は、ロックを試せなかったとき（DBに届かないなど）。
pub async fn exclusively<F: Future>(
    pool: &PgPool,
    task: Task,
    work: F,
) -> Result<Option<F::Output>> {
    let mut tx = pool
        .begin()
        .await
        .context("begin a transaction for a periodic task lock")?;
    let held: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(task.lock_name())
            .fetch_one(&mut *tx)
            .await
            .context("try a periodic task lock")?;
    if !held {
        return Ok(None);
    }
    let output = work.await;
    // ロックを外す（何も書いていないので、取り消しで終える）。外せなくても、接続が捨てられれば外れる
    if let Err(e) = tx.rollback().await {
        tracing::warn!("cannot release a periodic task lock: {e:#}");
    }
    Ok(Some(output))
}
