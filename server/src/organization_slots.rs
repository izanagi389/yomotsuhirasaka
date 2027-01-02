//! 全体で共有する枠（公開など、接続を持ったままフックを動かす操作、配信のクエリ、組み込みJSの実行、メディアの同時配信、同時に進める回答、質問をまとめる計算、監査ログの書き出し）を、1つの組織に使い切らせない（13-security.md「組織ごとの上限」）。
//!
//! 1つの組織が使えるのは、全体の4分の3まで。ワークスペースのある組織が1つだけなら、守る相手がいないので、
//! 全体を使える（2026-12-27、持ち主の判断）。ジョブの取り出し手は、同じ規則を `jobs::claim` で守る。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use sqlx::PgPool;
use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

/// ワークスペースの属する組織と、枠を分け合う相手がいるか（`workspace_db::lookup` が引く）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tenant {
    pub organization_id: Uuid,
    /// ワークスペースのある組織が、ほかにもある。
    pub shares_instance: bool,
}

/// ワークスペースに結び付かない処理（デプロイの検査など）のための、組織の [`Tenant`]。
pub async fn tenant_of_organization(pool: &PgPool, organization_id: Uuid) -> sqlx::Result<Tenant> {
    let shares_instance = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.workspaces WHERE organization_id <> $1)",
    )
    .bind(organization_id)
    .fetch_one(pool)
    .await?;
    Ok(Tenant {
        organization_id,
        shares_instance,
    })
}

/// 1つの組織が使える枠の数。ほかの組織のために、少なくとも1つ残す（枠が1つだけのときを除く）。
fn share_of(total: usize) -> usize {
    (total * 3 / 4).max(1)
}

/// 全体の枠と、組織ごとの上限。
pub struct OrganizationSlots {
    total: Arc<Semaphore>,
    share: usize,
    /// 数は組織の数までしか増えない。
    per_organization: Mutex<HashMap<Uuid, Arc<Semaphore>>>,
}

/// 取った枠。捨てれば返る。
pub struct OrganizationSlot {
    _organization: Option<OwnedSemaphorePermit>,
    total: OwnedSemaphorePermit,
}

impl OrganizationSlots {
    pub fn new(total: usize) -> Self {
        Self {
            total: Arc::new(Semaphore::new(total)),
            share: share_of(total),
            per_organization: Mutex::default(),
        }
    }

    /// 空いている枠の数（全体）。
    pub fn available(&self) -> usize {
        self.total.available_permits()
    }

    /// 枠が空くまで待つ。組織の枠を先に取る（組織の上限を待つ間、全体の枠を持たない）。
    /// どの組織のためでもない処理（`None`）は、全体の枠だけを取る。
    pub async fn acquire(
        &self,
        tenant: impl Into<Option<Tenant>>,
    ) -> Result<OrganizationSlot, AcquireError> {
        let organization = match tenant.into() {
            Some(tenant) => self.organization_permit(tenant).await?,
            None => None,
        };
        Ok(OrganizationSlot {
            _organization: organization,
            total: self.total.clone().acquire_owned().await?,
        })
    }

    /// 待たずに全体の枠を1つ取る。空いていなければ `None`。どの組織のためかが分かったら [`Self::try_charge`] で数える。
    pub fn try_acquire_unassigned(&self) -> Option<OrganizationSlot> {
        Some(OrganizationSlot {
            _organization: None,
            total: self.total.clone().try_acquire_owned().ok()?,
        })
    }

    /// 取ってある枠を、組織の分として数える。組織が上限に達していれば `None` を返し、枠は手放す。
    /// どの組織のためでもない処理（`None`）は、全体の枠だけのままにする。
    pub fn try_charge(
        &self,
        slot: OrganizationSlot,
        tenant: Option<Tenant>,
    ) -> Option<OrganizationSlot> {
        let Some(tenant) = tenant else {
            return Some(slot);
        };
        let organization = self
            .of_organization(tenant.organization_id)
            .try_acquire_owned()
            .ok();
        if organization.is_none() && tenant.shares_instance {
            return None;
        }
        Some(OrganizationSlot {
            _organization: organization,
            total: slot.total,
        })
    }

    async fn organization_permit(
        &self,
        tenant: Tenant,
    ) -> Result<Option<OwnedSemaphorePermit>, AcquireError> {
        let slots = self.of_organization(tenant.organization_id);
        if tenant.shares_instance {
            slots.acquire_owned().await.map(Some)
        } else {
            // 上限はかけないが、使っている分は数えておく（使っている間に2つ目の組織ができたとき、さらに上限まで取らせない）
            Ok(slots.try_acquire_owned().ok())
        }
    }

    fn of_organization(&self, organization_id: Uuid) -> Arc<Semaphore> {
        self.per_organization
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(organization_id)
            .or_insert_with(|| Arc::new(Semaphore::new(self.share)))
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    async fn try_take(slots: &OrganizationSlots, tenant: Tenant) -> Option<OrganizationSlot> {
        let waited = tokio::time::timeout(Duration::from_millis(20), slots.acquire(tenant)).await;
        waited.ok().map(Result::unwrap)
    }

    fn tenant(shares_instance: bool) -> Tenant {
        Tenant {
            organization_id: Uuid::new_v4(),
            shares_instance,
        }
    }

    #[test]
    fn a_share_leaves_room_for_others() {
        let shares = [1, 2, 3, 4, 12].map(share_of);
        assert_eq!(shares, [1, 1, 2, 3, 9]);
    }

    /// 1つの組織が上限まで使っても、ほかの組織の枠が残る。
    #[tokio::test]
    async fn one_organization_cannot_take_every_slot() {
        let slots = OrganizationSlots::new(4);
        let (busy, other) = (tenant(true), tenant(true));
        let mut held = Vec::new();
        for _ in 0..3 {
            held.push(try_take(&slots, busy).await.expect("within the share"));
        }
        assert!(try_take(&slots, busy).await.is_none());
        // 上限を待っていた分は、全体の枠を持っていない
        let others = try_take(&slots, other).await;
        assert!(others.is_some());
        // 全体の上限も守る
        assert!(try_take(&slots, other).await.is_none());
        held.pop();
        assert!(try_take(&slots, busy).await.is_some());
    }

    /// 待たずに取るときも、同じ上限を守る。断った枠は返る。
    #[tokio::test]
    async fn slots_taken_without_waiting_follow_the_same_share() {
        let slots = OrganizationSlots::new(4);
        let take = |tenant| slots.try_charge(slots.try_acquire_unassigned()?, Some(tenant));
        let (busy, other) = (tenant(true), tenant(true));
        let held: Vec<_> = (0..3).map_while(|_| take(busy)).collect();
        assert_eq!(held.len(), 3);
        assert!(take(busy).is_none());
        assert_eq!(slots.available(), 1);
        let others = take(other);
        assert!(others.is_some());
        assert!(slots.try_acquire_unassigned().is_none());
        drop((held, others));

        let lone = tenant(false);
        let held: Vec<_> = (0..4).map_while(|_| take(lone)).collect();
        assert_eq!(held.len(), 4);
    }

    /// 組織が1つだけなら、すべての枠を使える。
    #[tokio::test]
    async fn a_lone_organization_uses_every_slot() {
        let slots = OrganizationSlots::new(4);
        let lone = tenant(false);
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(try_take(&slots, lone).await.expect("a free slot"));
        }
        assert!(try_take(&slots, lone).await.is_none());
        // 使っている間にほかの組織ができたら、使っている分も上限に数える
        held.pop();
        let joined = Tenant {
            shares_instance: true,
            ..lone
        };
        assert!(try_take(&slots, joined).await.is_none());
        assert!(try_take(&slots, tenant(true)).await.is_some());
    }
}
