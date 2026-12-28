//! メディアの同時配信の枠（13-security.md「メディア」「組織ごとの上限」）。
//!
//! 枠は送り終えるまで使うので、ゆっくり受け取る相手は長く持ち続けられる。全体の数のほかに、接続元ごとと、組織ごとの
//! 上限を付けて、1つの接続元や1つの組織に使い切らせない。

use std::net::IpAddr;

use crate::config::MediaConfig;
use crate::organization_slots::{OrganizationSlot, OrganizationSlots, Tenant};
use crate::rate_limit::limit_key;
use crate::slots::{KeyedSlot, KeyedSlots};

pub struct ServeSlots {
    /// `None` なら、接続元ごとには数えない。
    per_client: Option<KeyedSlots<IpAddr>>,
    shared: OrganizationSlots,
}

/// 取った枠。捨てれば返る。
pub struct ServeSlot {
    _client: Option<KeyedSlot<IpAddr>>,
    shared: OrganizationSlot,
}

/// 枠を取れなかった理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    /// この接続元が上限に達している。
    Client,
    /// 全体の枠が空いていない。
    Instance,
}

impl ServeSlots {
    pub fn new(config: &MediaConfig) -> Self {
        let per_client = config.max_concurrent_serves_per_ip as usize;
        Self {
            per_client: (per_client > 0).then(|| KeyedSlots::new(per_client)),
            shared: OrganizationSlots::new(config.max_concurrent_serves as usize),
        }
    }

    /// 接続元の枠と全体の枠を取る。組織は DB を見るまで分からないので、後で [`Self::charge`] で数える。
    pub fn try_acquire(&self, client: IpAddr) -> Result<ServeSlot, Full> {
        let client = match &self.per_client {
            Some(slots) => Some(slots.try_acquire(limit_key(client)).ok_or(Full::Client)?),
            None => None,
        };
        let shared = self.shared.try_acquire_unassigned().ok_or(Full::Instance)?;
        Ok(ServeSlot {
            _client: client,
            shared,
        })
    }

    /// 取ってある枠を、組織の分として数える。組織が上限に達していれば `None`。
    pub fn charge(&self, slot: ServeSlot, tenant: Option<Tenant>) -> Option<ServeSlot> {
        Some(ServeSlot {
            shared: self.shared.try_charge(slot.shared, tenant)?,
            ..slot
        })
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    fn slots(total: u32, per_ip: u32) -> ServeSlots {
        let mut config = MediaConfig::at("media".into());
        config.max_concurrent_serves = total;
        config.max_concurrent_serves_per_ip = per_ip;
        ServeSlots::new(&config)
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn one_client_cannot_take_every_slot() {
        let slots = slots(3, 2);
        let slow = ip("198.18.0.1");
        let first = slots.try_acquire(slow);
        let second = slots.try_acquire(slow);
        assert!(first.is_ok() && second.is_ok());
        assert_eq!(slots.try_acquire(slow).err(), Some(Full::Client));
        // ほかの接続元は使える。全体の上限も守る
        let other = slots.try_acquire(ip("198.18.0.2"));
        assert!(other.is_ok());
        assert_eq!(
            slots.try_acquire(ip("198.18.0.3")).err(),
            Some(Full::Instance)
        );
        drop(first);
        assert!(slots.try_acquire(slow).is_ok());
    }

    /// IPv6 は /64 ごとに数える（1人が多数のアドレスを使えるため）。
    #[test]
    fn ipv6_clients_are_grouped_by_64() {
        let slots = slots(4, 1);
        let first = slots.try_acquire(ip("2001:db8:1:1::1"));
        assert!(first.is_ok());
        assert_eq!(
            slots.try_acquire(ip("2001:db8:1:1::2")).err(),
            Some(Full::Client)
        );
        assert!(slots.try_acquire(ip("2001:db8:1:2::1")).is_ok());
    }

    #[test]
    fn zero_turns_the_client_limit_off() {
        let slots = slots(3, 0);
        let held: Vec<_> = (0..3)
            .map_while(|_| slots.try_acquire(ip("198.18.0.1")).ok())
            .collect();
        assert_eq!(held.len(), 3);
    }

    /// 組織の上限で断ったときは、接続元の枠も全体の枠も返る。
    #[test]
    fn one_organization_cannot_take_every_slot() {
        let slots = slots(4, 4);
        let tenant = || {
            Some(Tenant {
                organization_id: Uuid::new_v4(),
                shares_instance: true,
            })
        };
        let (busy, other) = (tenant(), tenant());
        let take = |tenant| slots.charge(slots.try_acquire(ip("198.18.0.1")).ok()?, tenant);
        let held: Vec<_> = (0..3).map_while(|_| take(busy)).collect();
        assert_eq!(held.len(), 3);
        assert!(take(busy).is_none());
        assert!(take(other).is_some());
    }

    /// 組織の分として数えた後も、送り終えるまで接続元の枠を持ち続ける。
    #[test]
    fn a_charged_slot_still_counts_for_the_client() {
        let slots = slots(4, 1);
        let slow = ip("198.18.0.1");
        let tenant = Some(Tenant {
            organization_id: Uuid::new_v4(),
            shares_instance: true,
        });
        let sending = slots.charge(slots.try_acquire(slow).ok().unwrap(), tenant);
        assert!(sending.is_some());
        assert_eq!(slots.try_acquire(slow).err(), Some(Full::Client));
        drop(sending);
        assert!(slots.try_acquire(slow).is_ok());
    }
}
