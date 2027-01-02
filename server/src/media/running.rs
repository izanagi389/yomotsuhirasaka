//! 続いている画像の変換の控え（13-security.md「画像の変換」）。
//!
//! 時間の上限を超えた変換は、応答を返した後も続く。その間に同じ画像をまた求められても、同じ変換を重ねて始めない
//! （1枚の重い画像が、求め直されるたびに変換の枠を使い切らないようにする）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Instant;

use uuid::Uuid;

use super::storage::Variant;

/// 変換の対象（ワークスペース、元のファイル、変換の種類）。
type Key = (Uuid, String, Variant);

/// 続いている変換。数は、同時に行う変換の枠の数を超えない。
#[derive(Default)]
pub struct RunningTransforms(Mutex<HashMap<Key, Running>>);

struct Running {
    /// 時間の上限を迎える時刻。
    deadline: Instant,
    /// 変換が終わると、参照できなくなる。
    alive: Weak<()>,
}

/// 変換が終わるまで持つ印。
pub struct RunningMark {
    _alive: Arc<()>,
}

impl RunningTransforms {
    /// 変換を始めたことを控える。同じ変換がもう続いていれば、先に始めたほうの控えを残す。
    pub fn start(&self, key: Key, deadline: Instant) -> RunningMark {
        let alive = Arc::new(());
        let mut running = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        running.retain(|_, r| r.alive.strong_count() > 0);
        running.entry(key).or_insert_with(|| Running {
            deadline,
            alive: Arc::downgrade(&alive),
        });
        RunningMark { _alive: alive }
    }

    /// 同じ変換が、時間の上限を超えて続いているか。
    pub fn is_overdue(&self, key: &Key) -> bool {
        let running = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        running
            .get(key)
            .is_some_and(|r| r.alive.strong_count() > 0 && r.deadline <= Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::media::process::Format;

    fn key(width: u32) -> Key {
        let format = Format::Webp;
        (Uuid::nil(), "a.png".into(), Variant { width, format })
    }

    #[test]
    fn only_a_transform_past_its_deadline_is_overdue_until_it_ends() {
        let running = RunningTransforms::default();
        let later = Instant::now() + Duration::from_mins(1);
        let in_time = running.start(key(320), later);
        let overdue = running.start(key(640), Instant::now());
        // 後から始めた同じ変換は、先の控えを消さない
        drop(running.start(key(640), later));
        assert!(!running.is_overdue(&key(320)));
        assert!(running.is_overdue(&key(640)));
        assert!(!running.is_overdue(&key(960)));
        drop(overdue);
        assert!(!running.is_overdue(&key(640)));
        // 終わった変換の控えは残らない
        drop(in_time);
        let _last = running.start(key(960), later);
        assert_eq!(running.0.lock().unwrap().len(), 1);
    }
}
