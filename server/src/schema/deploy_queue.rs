//! デプロイの順番と、テンプレートの関数を組み込みJSで読み込めることの検査（13-security.md「デプロイ」、2026-12-27）。
//!
//! 読み込むだけでも関数のファイルは動くので、検査が組み込みJSの実行の枠を使い切って、ほかの組織の公開や配信を
//! 待たせないよう、次の上限を付ける（関数の数の上限は `manifest::validate`）。
//!
//! - 同じ組織のデプロイ（試行を含む）は、検査からDBの処理の終わりまで、同時に1件だけ。2件目は待たせずに断る
//!   （1つの組織が、下の順番待ちや、移行用の接続の順番待ちを埋めないように）
//! - 関数の検査は、このサーバーのプロセスで同時に1件だけ動かす。別の組織の分は、順番を待たせる
//! - 1件にかけてよい時間は、合計で [`TIME_LIMIT`] まで

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use uuid::Uuid;

use super::manifest::{self, Manifest};
use crate::script::{Engine, Script};

/// 1つのテンプレートのすべての関数を読み込むのに、かけてよい時間。
const TIME_LIMIT: Duration = Duration::from_secs(60);

/// 順番を待つ時間の上限。CLI の通信が応答を待つ時間（Node.js の既定で5分）より、検査の時間を足しても短くする。
const WAIT_LIMIT: Duration = Duration::from_secs(180);

/// ほかのデプロイを処理しているので、受け付けられない。
#[derive(Debug, PartialEq, Eq)]
pub struct Busy;

/// デプロイの順番。
pub struct DeployQueue {
    time_limit: Duration,
    checking: tokio::sync::Semaphore,
    /// デプロイを処理している組織。
    organizations: Arc<Mutex<HashSet<Uuid>>>,
}

impl Default for DeployQueue {
    fn default() -> Self {
        Self::new(TIME_LIMIT)
    }
}

impl DeployQueue {
    /// `time_limit` は、1つのテンプレートのすべての関数を読み込むのに、かけてよい時間。
    pub fn new(time_limit: Duration) -> Self {
        Self {
            time_limit,
            checking: tokio::sync::Semaphore::new(1),
            organizations: Arc::default(),
        }
    }

    /// 組織のデプロイの番を取る。デプロイの処理が終わるまで持つ。
    pub fn enter(&self, organization_id: Uuid) -> Result<Turn, Busy> {
        if !lock(&self.organizations).insert(organization_id) {
            return Err(Busy);
        }
        Ok(Turn {
            organizations: self.organizations.clone(),
            organization_id,
        })
    }

    /// すべての関数を読み込み、読み込めない関数の一覧を返す（空なら正しい）。
    pub async fn check_functions(
        &self,
        engine: &Engine,
        m: &Manifest,
    ) -> Result<Vec<String>, Busy> {
        let scripts = manifest::scripts(m);
        if scripts.is_empty() {
            return Ok(Vec::new());
        }
        let _permit = tokio::time::timeout(WAIT_LIMIT, self.checking.acquire())
            .await
            .map_err(|_| Busy)?
            // 枠は閉じないので、取れないことはない
            .map_err(|_| Busy)?;
        let mut problems = Vec::new();
        let loading = load_all(engine, &scripts, &mut problems);
        if tokio::time::timeout(self.time_limit, loading)
            .await
            .is_err()
        {
            problems.push(format!(
                "loading all functions took longer than {} seconds in total",
                self.time_limit.as_secs()
            ));
        }
        Ok(problems)
    }
}

fn lock(organizations: &Mutex<HashSet<Uuid>>) -> MutexGuard<'_, HashSet<Uuid>> {
    organizations.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 組織のデプロイの番。途中でやめたとき（接続を切られたなど）も、捨てれば返る。
pub struct Turn {
    organizations: Arc<Mutex<HashSet<Uuid>>>,
    organization_id: Uuid,
}

impl Drop for Turn {
    fn drop(&mut self) {
        lock(&self.organizations).remove(&self.organization_id);
    }
}

async fn load_all(engine: &Engine, scripts: &[(String, &Script)], problems: &mut Vec<String>) {
    for (path, script) in scripts {
        if let Err(f) = engine.check(script).await {
            problems.push(format!(
                "{path}.source: cannot be loaded ({}); it must be an ES module whose default export is a function",
                f.describe()
            ));
        }
    }
}
