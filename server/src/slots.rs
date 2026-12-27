//! 相手（利用者、組織など）ごとの、同時に行える処理の数の上限。超えたら待たせずに断る。

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type Counts<K> = Arc<Mutex<HashMap<K, usize>>>;

/// 相手ごとの枠。使っている相手の分だけを覚える。
pub struct KeyedSlots<K> {
    limit: usize,
    used: Counts<K>,
}

impl<K: Eq + Hash + Clone> KeyedSlots<K> {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            used: Counts::default(),
        }
    }

    /// 枠を1つ取る。空いていなければ `None`。
    pub fn try_acquire(&self, key: K) -> Option<KeyedSlot<K>> {
        let mut used = lock(&self.used);
        let count = used.entry(key.clone()).or_insert(0);
        if *count >= self.limit {
            return None;
        }
        *count += 1;
        Some(KeyedSlot {
            used: self.used.clone(),
            key,
        })
    }
}

/// 取った枠。途中でやめたとき（接続を切られたなど）も、捨てれば返る。
pub struct KeyedSlot<K: Eq + Hash> {
    used: Counts<K>,
    key: K,
}

impl<K: Eq + Hash> Drop for KeyedSlot<K> {
    fn drop(&mut self) {
        let mut used = lock(&self.used);
        if let Some(count) = used.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                used.remove(&self.key);
            }
        }
    }
}

fn lock<K>(used: &Mutex<HashMap<K, usize>>) -> MutexGuard<'_, HashMap<K, usize>> {
    used.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_counted_per_key_and_returned() {
        let slots = KeyedSlots::new(2);
        let (a, b) = ("a", "b");
        let first = slots.try_acquire(a);
        let second = slots.try_acquire(a);
        assert!(first.is_some() && second.is_some());
        assert!(slots.try_acquire(a).is_none());
        assert!(slots.try_acquire(b).is_some());
        drop(first);
        assert!(slots.try_acquire(a).is_some());
        drop(second);
        assert!(lock(&slots.used).is_empty());
    }
}
