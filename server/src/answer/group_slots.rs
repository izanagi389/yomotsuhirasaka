//! 意味の似た質問をまとめる計算（[`groups`](super::groups)）の枠（09-qa-chatbot.md「似た質問のまとめ」）。
//!
//! 計算は1回に1〜2秒とメモリを使うので、同時に動かす数に、サーバー全体・組織ごと（13-security.md「組織ごとの
//! 上限」）・ワークスペースごとの上限を付ける。1つのワークスペースや組織が画面を何度も開いても、ほかの分は残る。待つ時間にも
//! 上限を付け、超えたら断る。

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::organization_slots::{OrganizationSlot, OrganizationSlots, Tenant};
use crate::workspace_db::WorkspaceDb;

/// 同時に動かす数。
const TOTAL: usize = 2;
/// 1つのワークスペースで同時に動かす数。
const PER_WORKSPACE: usize = 1;
/// 枠を待つ時間の上限。
const WAIT: Duration = Duration::from_secs(10);

/// プロセスの全体で使う枠。DBから読む前に取り、計算が終わるまで持つ。
pub static SLOTS: LazyLock<GroupSlots> = LazyLock::new(GroupSlots::default);

pub struct GroupSlots {
    shared: OrganizationSlots,
    /// 枠を使っているか待っているワークスペースの分だけを覚える。
    per_workspace: Mutex<HashMap<Uuid, Weak<Semaphore>>>,
}

/// 取った枠。捨てれば返る。
pub struct GroupSlot {
    _shared: OrganizationSlot,
    _workspace: OwnedSemaphorePermit,
}

/// 待つ時間の上限までに、枠が空かなかった。
#[derive(Debug, PartialEq, Eq)]
pub struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("too many questions are being grouped")
    }
}

impl std::error::Error for Busy {}

impl Default for GroupSlots {
    fn default() -> Self {
        Self {
            shared: OrganizationSlots::new(TOTAL),
            per_workspace: Mutex::default(),
        }
    }
}

impl GroupSlots {
    /// 枠を待って取る。
    pub async fn acquire(&self, db: &WorkspaceDb) -> Result<GroupSlot, Busy> {
        self.acquire_within(db.workspace_id, db.tenant, WAIT).await
    }

    async fn acquire_within(
        &self,
        workspace_id: Uuid,
        tenant: Option<Tenant>,
        wait: Duration,
    ) -> Result<GroupSlot, Busy> {
        let workspace = self.of_workspace(workspace_id);
        // ワークスペースの枠を先に取る。組織と全体の枠の順番待ちに並ぶのは、ワークスペースごとに1つだけになる
        let both = async {
            let workspace = workspace.acquire_owned().await?;
            let shared = self.shared.acquire(tenant).await?;
            Ok::<_, tokio::sync::AcquireError>(GroupSlot {
                _shared: shared,
                _workspace: workspace,
            })
        };
        // 枠は閉じないので、取るときの失敗は起きない（起きても、断るだけにする）
        match tokio::time::timeout(wait, both).await {
            Ok(Ok(slot)) => Ok(slot),
            Ok(Err(_)) | Err(_) => Err(Busy),
        }
    }

    fn of_workspace(&self, workspace_id: Uuid) -> Arc<Semaphore> {
        let mut known = self
            .per_workspace
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(slots) = known.get(&workspace_id).and_then(Weak::upgrade) {
            return slots;
        }
        known.retain(|_, slots| slots.strong_count() > 0);
        let slots = Arc::new(Semaphore::new(PER_WORKSPACE));
        known.insert(workspace_id, Arc::downgrade(&slots));
        slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_millis(30);

    /// 組織の番号（2つ以上の組織が枠を分け合っている）。
    fn organization(n: u128) -> Tenant {
        Tenant {
            organization_id: Uuid::from_u128(n),
            shares_instance: true,
        }
    }

    /// 枠を取る（短い時間だけ待つ）。取れなければ None。
    async fn take(
        slots: &GroupSlots,
        workspace: u128,
        tenant: Option<Tenant>,
    ) -> Option<GroupSlot> {
        slots
            .acquire_within(Uuid::from_u128(workspace), tenant, SHORT)
            .await
            .ok()
    }

    #[tokio::test]
    async fn one_workspace_cannot_take_every_slot() {
        let slots = GroupSlots::default();
        let first = take(&slots, 1, None).await;
        assert!(first.is_some());
        // 同じワークスペースの2つ目は、全体の枠が空いていても断る
        assert!(take(&slots, 1, None).await.is_none());
        let second = take(&slots, 2, None).await;
        assert!(second.is_some());
        // 全体の枠が空かないときも断る
        assert!(take(&slots, 3, None).await.is_none());
        drop(first);
        assert!(take(&slots, 3, None).await.is_some());
        assert!(take(&slots, 1, None).await.is_some());
        drop(second);
        // 使い終わったワークスペースは覚えておかない
        let _last = take(&slots, 4, None).await;
        assert_eq!(slots.per_workspace.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn one_organization_cannot_take_every_slot() {
        let slots = GroupSlots::default();
        let first = take(&slots, 1, Some(organization(1))).await;
        assert!(first.is_some());
        // 同じ組織のほかのワークスペースは断り、ほかの組織の分を残す
        assert!(take(&slots, 2, Some(organization(1))).await.is_none());
        assert!(take(&slots, 3, Some(organization(2))).await.is_some());
    }

    #[tokio::test]
    async fn a_waiting_request_gets_the_slot_when_it_is_returned() {
        let slots = GroupSlots::default();
        let first = take(&slots, 1, None).await;
        let wait = Duration::from_secs(5);
        let (second, ()) = tokio::join!(
            slots.acquire_within(Uuid::from_u128(1), None, wait),
            async {
                tokio::time::sleep(SHORT).await;
                drop(first);
            }
        );
        assert!(second.is_ok());
    }
}
