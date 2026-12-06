//! 削除したメディアのファイルを、保存先から消す（13-security.md「メディア」の「メディアを削除したら、ファイルも削除する」）。
//!
//! - 配信は、そのたびに DB で削除されていないかを照合する（原則3。`http::media_serve`）。そのため、ここで消せなくても
//!   削除したメディアは返らない。消すのは保存先の容量のためで、後からでよい（原則3「物理削除は後から非同期でよい」）。
//! - すぐに消せなければ（保存先に届かないなど）、ジョブに積んで、間隔を延ばしながらやり直す。最初のやり直しも、
//!   失敗した直後ではなく1回目の間隔を空けてから行う。同じファイルを消すジョブは1つにまとめる。
//! - ジョブはインスタンス全体のもの（ワークスペースなし）にする。ワークスペースを削除するとワークスペースのジョブは
//!   消えるが、そのワークスペースのファイルを消すジョブは残す必要があるため。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use super::storage::Storage;
use crate::jobs::{self, Outcome};
use crate::keys::KeyRing;

pub const JOB_KIND: &str = "media_removal";
/// やり直す回数の上限（30秒から2倍ずつ、上限1時間の間隔で、およそ1日）。
const MAX_ATTEMPTS: i32 = 30;

/// 消すもの。
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Removal {
    workspace_id: Uuid,
    /// 消すファイル（変換した画像も一緒に消す）。None ならワークスペースのファイルをすべて消す。
    file: Option<String>,
}

impl Removal {
    /// 同じものを消すジョブを1つにまとめるための鍵。
    fn dedupe_key(&self) -> String {
        format!(
            "{JOB_KIND}:{}:{}",
            self.workspace_id.simple(),
            self.file.as_deref().unwrap_or("*")
        )
    }

    async fn run(&self, storage: &Storage) -> Result<()> {
        match &self.file {
            Some(file) => storage.remove(self.workspace_id, file).await,
            None => storage.remove_workspace(self.workspace_id).await,
        }
    }
}

/// 削除したメディアのファイル（`file`。None ならワークスペースのすべて）を消す。消せなければ、ジョブに積んでやり直す。
/// 失敗は返さない（削除の操作そのものは、DB の確定で終わっている）。
pub async fn remove_or_retry(
    pool: &PgPool,
    keys: &KeyRing,
    storage: &Storage,
    workspace_id: Uuid,
    file: Option<&str>,
) {
    let removal = Removal {
        workspace_id,
        file: file.map(str::to_owned),
    };
    let Err(e) = removal.run(storage).await else {
        return;
    };
    tracing::error!(%workspace_id, "cannot remove media files now, will retry: {e:#}");
    let queued = match serde_json::to_vec(&removal) {
        Ok(payload) => {
            jobs::enqueue_debounced(
                pool,
                keys,
                None,
                JOB_KIND,
                &payload,
                MAX_ATTEMPTS,
                &removal.dedupe_key(),
                // いま1回試して失敗したので、次は1回目の失敗の後と同じだけ待つ
                jobs::backoff_seconds(1),
            )
            .await
        }
        Err(e) => Err(e.into()),
    };
    if let Err(e) = queued {
        tracing::error!(%workspace_id, "cannot queue the removal of media files: {e:#}");
    }
}

/// ファイルを消すジョブを1つ実行する。
pub async fn run(storage: &Storage, payload: &[u8]) -> Outcome {
    let Ok(removal) = serde_json::from_slice::<Removal>(payload) else {
        return Outcome::Fail("invalid_payload");
    };
    match removal.run(storage).await {
        Ok(()) => Outcome::Done,
        Err(e) => {
            tracing::error!(workspace_id = %removal.workspace_id, "cannot remove media files: {e:#}");
            Outcome::Retry("storage_unavailable")
        }
    }
}
