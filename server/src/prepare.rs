//! 起動時のDBの準備。共通のスキーマの移行、普段用のロールへの権限の付与、監査ログの保存期間、
//! ワークスペースの土台の更新、検索の索引をそろえる。
//!
//! 同じDBを使う複数のプロセスが同時に起動しても、準備は1つずつ行う（13-security.md「複数のプロセス」）。
//! 移行だけでなく権限の付与なども同じカタログの行を書き換えるので、同時に行うと
//! `tuple concurrently updated` で失敗する。そこで、準備の全体を1つの勧告的ロックの中で行う。

use anyhow::{Context as _, Result};
use sqlx::postgres::PgConnection;
use sqlx::{ConnectOptions as _, Connection as _, PgPool};

use crate::config::Config;
use crate::db::{self, Ident};
use crate::{migrate, search, workspace_db};

/// 準備の排他に使う、勧告的ロックのキー（任意の固定値）。
const PREPARE_LOCK_KEY: i64 = 0x796f_6d69_5f6d_6967; // "yomi_mig"

/// 起動時のDBの準備を行い、新しく適用した共通のスキーマの移行の番号を返す。
///
/// ロックは、準備の処理とは別の接続で持つ（移行用のプールは1本だけで、準備の処理がその接続を使うため）。
/// 終わったらその接続を閉じてロックを外す。プロセスが途中で止まっても、接続が切れればロックは外れる。
pub async fn database(migration: &PgPool, app_role: &Ident, config: &Config) -> Result<Vec<i32>> {
    let mut lock: PgConnection = db::connect_options(&config.migration_database)?
        .connect()
        .await
        .context("connect with migration_database to lock the preparation")?;
    db::wait_for_advisory_lock(&mut lock, PREPARE_LOCK_KEY)
        .await
        .context("lock the database preparation")?;
    let result = steps(migration, app_role, config).await;
    // 閉じればロックは外れる。閉じる途中の失敗は、準備の結果より優先しない
    if let Err(e) = lock.close().await {
        tracing::warn!("cannot close the preparation lock connection: {e:#}");
    }
    result.map_err(|e| {
        if db::is_lock_timeout(&e) {
            e.context(
                "gave up waiting for a database lock: a long query, a backup or another process is using \
                 the tables. Start again after it ends",
            )
        } else {
            e
        }
    })
}

async fn steps(migration: &PgPool, app_role: &Ident, config: &Config) -> Result<Vec<i32>> {
    let applied = migrate::run(migration).await?;
    migrate::apply_grants(migration, app_role).await?;
    migrate::set_audit_retention(migration, config.audit.retention_days).await?;
    workspace_db::upgrade_all(migration).await?;
    search::ensure_keyword_indexes(migration).await?;
    search::ensure_vector_indexes(migration, config).await?;
    Ok(applied)
}
