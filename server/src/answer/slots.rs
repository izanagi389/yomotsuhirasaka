//! 同時に進める回答の数の上限（13-security.md「ワークスペースごとの上限」「組織ごとの上限」）。サーバーのプロセスごと。
//!
//! LLMの応答は長く待つことがあるので、待っている回答がメモリと外部への接続を使い切らないようにする。待たせずに断る。
//! DBの接続は、配信のクエリの枠（`http::QuerySlots`）で別に抑える。

use uuid::Uuid;

use crate::config::AnswerConfig;
use crate::organization_slots::{OrganizationSlot, OrganizationSlots};
use crate::slots::{KeyedSlot, KeyedSlots};
use crate::workspace_db::WorkspaceDb;

pub struct AnswerSlots {
    shared: OrganizationSlots,
    per_workspace: KeyedSlots<Uuid>,
}

/// 取った枠。捨てれば返る。
pub struct AnswerSlot {
    _shared: OrganizationSlot,
    _workspace: KeyedSlot<Uuid>,
}

impl AnswerSlots {
    pub fn new(config: &AnswerConfig) -> Self {
        Self {
            shared: OrganizationSlots::new(config.max_concurrent_answers as usize),
            per_workspace: KeyedSlots::new(config.max_concurrent_answers_per_workspace as usize),
        }
    }

    /// 枠を1つ取る。ワークスペース・組織・全体のどれかが上限に達していれば `None`。
    pub fn try_acquire(&self, db: &WorkspaceDb) -> Option<AnswerSlot> {
        let workspace = self.per_workspace.try_acquire(db.workspace_id)?;
        let shared = self
            .shared
            .try_charge(self.shared.try_acquire_unassigned()?, db.tenant)?;
        Some(AnswerSlot {
            _shared: shared,
            _workspace: workspace,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::organization_slots::Tenant;

    fn workspace(organization_id: Uuid) -> WorkspaceDb {
        WorkspaceDb {
            tenant: Some(Tenant {
                organization_id,
                shares_instance: true,
            }),
            ..WorkspaceDb::names_for(Uuid::new_v4())
        }
    }

    /// ワークスペース・組織・全体の上限を、どれも超えない。断った分は枠を持たない。
    #[test]
    fn answers_are_limited_per_workspace_organization_and_instance() {
        let slots = AnswerSlots::new(&AnswerConfig {
            max_concurrent_answers: 4,
            max_concurrent_answers_per_workspace: 2,
            ..AnswerConfig::default()
        });
        let organization = Uuid::new_v4();
        let (a, b, other) = (
            workspace(organization),
            workspace(organization),
            workspace(Uuid::new_v4()),
        );
        let first = slots.try_acquire(&a).expect("within the limits");
        let _second = slots.try_acquire(&a).expect("within the limits");
        assert!(slots.try_acquire(&a).is_none(), "workspace limit");
        let _third = slots.try_acquire(&b).expect("within the limits");
        assert!(slots.try_acquire(&b).is_none(), "organization limit");
        let _others = slots.try_acquire(&other).expect("kept for others");
        assert!(slots.try_acquire(&other).is_none(), "instance limit");
        drop(first);
        assert!(slots.try_acquire(&a).is_some());
    }
}
