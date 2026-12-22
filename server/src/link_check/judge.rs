//! 1回の確かめの結果から、リンクの状態を決める（06-corrections-and-freshness.md「リンクと引用元の見張り」の「判定」）。

use crate::egress::EgressError;

/// 名前解決・接続・TLS の失敗が、これだけ続いたらリンク切れとする。
const BROKEN_AFTER: i32 = 2;

/// リンクの状態（DB の値は [`Status::as_str`]）。引用元が変わったかは、「確認した」が記事ごとなので `results` が求める。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Broken,
    /// リダイレクトした（たどらない。参考の知らせ）。
    Redirected,
    TemporaryFailure,
    /// 送信の仕組みが宛先を断った（内部向けのアドレスなど）。
    Blocked,
    /// `robots.txt` により確かめていない（禁じられている、または読めない）。
    DisallowedByRobots,
    /// 401・403 などで相手に断られ、確かめられなかった（知らせない。2026-12-22 の持ち主の判断）。
    Refused,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Broken => "broken",
            Self::Redirected => "redirected",
            Self::TemporaryFailure => "temporaryFailure",
            Self::Blocked => "blocked",
            Self::DisallowedByRobots => "disallowedByRobots",
            Self::Refused => "refused",
        }
    }
}

/// 失敗の種類。種類が変わったら、続いた回数を数え直す。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// 名前解決・接続・TLS の失敗。
    Unreachable,
    /// 429・5xx・タイムアウトなど。
    Temporary,
}

impl Failure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Temporary => "temporary",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Unreachable, Self::Temporary]
            .into_iter()
            .find(|f| f.as_str() == s)
    }
}

/// 1回の確かめで見たもの。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// 2xx。HTML ならテキストのハッシュ。
    Page(Option<[u8; 32]>),
    /// 404・410。
    Gone,
    Redirected,
    Refused,
    Failed(Failure),
    Blocked,
    DisallowedByRobots,
}

impl Seen {
    /// 応答の状態コードから（2xx は本文も読むので None）。
    pub fn of_status(status: u16) -> Option<Self> {
        match status {
            200..=299 => None,
            300..=399 => Some(Self::Redirected),
            404 | 410 => Some(Self::Gone),
            429 => Some(Self::Failed(Failure::Temporary)),
            400..=499 => Some(Self::Refused),
            _ => Some(Self::Failed(Failure::Temporary)),
        }
    }

    pub fn of_error(error: EgressError) -> Self {
        match error {
            EgressError::InvalidUrl
            | EgressError::SchemeNotAllowed
            | EgressError::InternalDestination => Self::Blocked,
            EgressError::DnsFailed | EgressError::ConnectFailed | EgressError::TlsFailed => {
                Self::Failed(Failure::Unreachable)
            }
            // プロキシの失敗は、相手のサイトのせいではないのでリンク切れとは数えない
            EgressError::ProxyFailed
            | EgressError::Timeout
            | EgressError::HttpFailed
            | EgressError::ResponseTooLarge => Self::Failed(Failure::Temporary),
        }
    }
}

/// 次の回まで覚えておくもの。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Memory {
    /// 続けて失敗した種類と回数。
    pub failing: Option<(Failure, i32)>,
    /// 引用元のテキストのハッシュ（比べる基準）。
    pub content_hash: Option<[u8; 32]>,
    /// 今回の確かめで、引用元のテキストが変わっていた。
    pub content_changed: bool,
}

impl Memory {
    /// 見たものから状態を決め、覚えを進める。
    pub fn next(mut self, seen: &Seen) -> (Status, Self) {
        self.content_changed = false;
        let Seen::Failed(failure) = *seen else {
            self.failing = None;
            let status = match seen {
                Seen::Page(hash) => {
                    // 初回の値を基準にし、変わったら知らせて、新しい値を基準にする
                    self.content_changed =
                        matches!((&self.content_hash, hash), (Some(old), Some(new)) if old != new);
                    self.content_hash = hash.or(self.content_hash);
                    Status::Ok
                }
                Seen::Gone => Status::Broken,
                Seen::Redirected => Status::Redirected,
                Seen::Refused => Status::Refused,
                Seen::Blocked => Status::Blocked,
                Seen::DisallowedByRobots => Status::DisallowedByRobots,
                Seen::Failed(_) => Status::TemporaryFailure,
            };
            return (status, self);
        };
        let count = match self.failing {
            Some((kind, n)) if kind == failure => n.saturating_add(1),
            _ => 1,
        };
        self.failing = Some((failure, count));
        let broken = failure == Failure::Unreachable && count >= BROKEN_AFTER;
        let status = if broken {
            Status::Broken
        } else {
            Status::TemporaryFailure
        };
        (status, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 続けて見たものの、それぞれの状態。
    fn run(seen: &[Seen]) -> Vec<Status> {
        let mut memory = Memory::default();
        seen.iter()
            .map(|s| {
                let (status, next) = std::mem::take(&mut memory).next(s);
                memory = next;
                status
            })
            .collect()
    }

    const UNREACHABLE: Seen = Seen::Failed(Failure::Unreachable);
    const TEMPORARY: Seen = Seen::Failed(Failure::Temporary);

    #[test]
    fn gone_is_broken_at_once_and_unreachable_after_two() {
        assert_eq!(run(&[Seen::Gone]), [Status::Broken]);
        assert_eq!(
            run(&[UNREACHABLE, UNREACHABLE, UNREACHABLE]),
            [Status::TemporaryFailure, Status::Broken, Status::Broken]
        );
        // 間に別の結果があれば、数え直す
        assert_eq!(
            run(&[UNREACHABLE, TEMPORARY, UNREACHABLE]),
            [Status::TemporaryFailure; 3]
        );
        assert_eq!(
            run(&[UNREACHABLE, Seen::Page(None), UNREACHABLE])[2],
            Status::TemporaryFailure
        );
        // 一時的な失敗は、続いてもリンク切れとは数えない（知らせるだけ）
        assert_eq!(
            run(&[TEMPORARY, TEMPORARY, TEMPORARY, TEMPORARY]).last(),
            Some(&Status::TemporaryFailure)
        );
    }

    #[test]
    fn a_change_is_found_once() {
        let page = |b: u8| Seen::Page(Some([b; 32]));
        let changes = |seen: &[Seen]| -> Vec<bool> {
            let mut memory = Memory::default();
            seen.iter()
                .map(|s| {
                    memory = std::mem::take(&mut memory).next(s).1;
                    memory.content_changed
                })
                .collect()
        };
        // 新しい値を次の基準にする。失敗を挟んでも、基準は変えない
        assert_eq!(
            changes(&[
                page(1),
                page(1),
                page(2),
                page(2),
                TEMPORARY,
                page(2),
                page(1)
            ]),
            [false, false, true, false, false, false, true]
        );
        // HTML でない応答では比べず、基準も変えない
        assert_eq!(changes(&[page(1), Seen::Page(None), page(1)]), [false; 3]);
    }

    #[test]
    fn statuses_and_errors() {
        assert_eq!(Seen::of_status(200), None);
        assert_eq!(Seen::of_status(302), Some(Seen::Redirected));
        assert_eq!(Seen::of_status(410), Some(Seen::Gone));
        for s in [400, 401, 403, 451] {
            assert_eq!(Seen::of_status(s), Some(Seen::Refused), "{s}");
        }
        for s in [429, 500, 503] {
            assert_eq!(Seen::of_status(s), Some(TEMPORARY), "{s}");
        }
        assert_eq!(
            Seen::of_error(EgressError::InternalDestination),
            Seen::Blocked
        );
        assert_eq!(Seen::of_error(EgressError::DnsFailed), UNREACHABLE);
        assert_eq!(Seen::of_error(EgressError::Timeout), TEMPORARY);
    }
}
