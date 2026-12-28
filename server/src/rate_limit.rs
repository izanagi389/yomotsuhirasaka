//! 回数の制限（13-security.md「GraphQL」「チャットボットへの悪用」「ワークスペースごとの上限」「複数のプロセス」、
//! Q94, Q100, Q105, Q116, Q120, Q153）。
//!
//! 数えた回数の正本はDBの `yomi.rate_limits` に置き、プロセスをまたいで合計で数える（INV-HA-01）。1回のリクエストで
//! 1回、DBの数えを1つ進める。区切り（1分・1時間・1日）は、最初に数えたときから始まる。
//!
//! - ワークスペースの操作を数えるキーには必ずワークスペースIDを含めるので、あるワークスペースが上限に達しても、他のワークスペースは
//!   制限されない（INV-TEN-03）。DBには、数えるものを並べた値のハッシュだけを書く（訪問者の識別子やIPアドレスは書かない）。
//!   例外は、招待とリセットのメール（[`Subject::AccountMail`]）。ワークスペースを増やして上限を増やせないよう、組織でも数え、
//!   1つのワークスペースの分はその一部に抑える（`http::account_mail`）。
//! - プロセスのメモリには「区切りの終わりまで上限に達している」ことだけを写しとして持ち、その間はDBに問い合わせずに断る。
//!   写しは断る方向にしか働かないので、古くても上限より多くは通さない。
//! - DBに届かず数えられないときは、数えずに通すのではなく断る（呼ぶ側が 503 にする）。

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::AnswerConfig;

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_hours(1);
const DAY: Duration = Duration::from_hours(24);
/// メモリの写しの数がこれを超えたら、期限の切れたものを捨てる（捨てた後に残った数の2倍になるまでは、次の掃除をしない）。
const PRUNE_THRESHOLD: usize = 50_000;

/// 何を数えるか。
#[derive(Debug, Clone, Copy)]
pub enum Subject {
    /// 配信APIのキーごとの回数（1分あたり）。
    Key { workspace: Uuid, key: Uuid },
    /// 配信APIのワークスペースごとの回数（1分あたり）。
    Workspace(Uuid),
    /// APIキーごとの回答の回数（1分あたり）。
    AnswerKey { workspace: Uuid, key: Uuid },
    /// 管理画面の回答のテストの、人ごとの回数（1分あたり）。
    AnswerTest { workspace: Uuid, user: Uuid },
    /// 管理APIの利用者ごとの回数（1分あたり）。
    AdminUser(Uuid),
    /// 組織の入口のセッションと、そこで発行したトークンの、管理APIの利用者ごとの回数（1分あたり）。
    /// 組織の管理者は所属者のログインを偽れるので、本人のほかのセッションの枠（[`Self::AdminUser`]）を使わせない。
    AdminEntranceUser { organization: Uuid, user: Uuid },
    /// 管理APIのワークスペースごとの回数（1分あたり）。
    AdminWorkspace(Uuid),
    /// クエリの新規登録の回数（1分あたり）。
    QueryRegistration(Uuid),
    /// Webhookのテスト送信の回数（1分あたり）。
    WebhookTest { workspace: Uuid, webhook: Uuid },
    /// 訪問者ごとの回答の回数（`day` なら1日あたり、でなければ1分あたり）。`visitor` は識別子のハッシュ。
    Visitor {
        workspace: Uuid,
        visitor: [u8; 32],
        day: bool,
    },
    /// 接続元ごとの、ログインなど本人確認の試行の回数（1分あたり）。
    LoginIp(IpAddr),
    /// 接続元ごとの、無効な配信APIのキーの回数（1分あたり）。
    InvalidKeyIp(IpAddr),
    /// 接続元ごとの、メディアの配信の回数（1分あたり）。
    MediaIp(IpAddr),
    /// ワークスペースごとの、リンクの見張りを今すぐ始める操作の回数（1時間あたり）。
    LinkCheckNow(Uuid),
    /// 組織ごとの、管理者が送る招待とリセットのメールの数（1時間あたり）。
    AccountMail(Uuid),
    /// そのうち、1つのワークスペースの管理者が送る数（1時間あたり）。
    AccountMailWorkspace(Uuid),
}

impl Subject {
    fn window(&self) -> Duration {
        match self {
            Self::Visitor { day: true, .. } => DAY,
            Self::LinkCheckNow(_) | Self::AccountMail(_) | Self::AccountMailWorkspace(_) => HOUR,
            _ => MINUTE,
        }
    }

    /// DBの行のキー。種類ごとの番号の後に、固定の長さの値を並べてハッシュする（種類をまたいで同じ値にならない）。
    fn digest(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update([self.tag()]);
        match self {
            Self::Key {
                workspace: a,
                key: b,
            }
            | Self::AnswerKey {
                workspace: a,
                key: b,
            }
            | Self::AnswerTest {
                workspace: a,
                user: b,
            }
            | Self::WebhookTest {
                workspace: a,
                webhook: b,
            }
            | Self::AdminEntranceUser {
                organization: a,
                user: b,
            } => {
                h.update(a.as_bytes());
                h.update(b.as_bytes());
            }
            Self::Workspace(a)
            | Self::AdminUser(a)
            | Self::AdminWorkspace(a)
            | Self::QueryRegistration(a)
            | Self::LinkCheckNow(a)
            | Self::AccountMail(a)
            | Self::AccountMailWorkspace(a) => h.update(a.as_bytes()),
            Self::Visitor {
                workspace,
                visitor,
                day,
            } => {
                h.update([u8::from(*day)]);
                h.update(workspace.as_bytes());
                h.update(visitor);
            }
            Self::LoginIp(ip) | Self::InvalidKeyIp(ip) | Self::MediaIp(ip) => {
                update_ip(&mut h, *ip);
            }
        }
        h.finalize().into()
    }

    /// 何を数えるかの種類の番号。
    fn tag(&self) -> u8 {
        match self {
            Self::Key { .. } => 1,
            Self::Workspace(_) => 2,
            Self::AnswerKey { .. } => 3,
            Self::AnswerTest { .. } => 4,
            Self::AdminUser(_) => 5,
            Self::AdminWorkspace(_) => 6,
            Self::QueryRegistration(_) => 7,
            Self::WebhookTest { .. } => 8,
            Self::Visitor { .. } => 9,
            Self::LoginIp(_) => 10,
            Self::InvalidKeyIp(_) => 11,
            Self::MediaIp(_) => 12,
            Self::AdminEntranceUser { .. } => 13,
            Self::LinkCheckNow(_) => 14,
            Self::AccountMail(_) => 15,
            Self::AccountMailWorkspace(_) => 16,
        }
    }
}

/// 接続元の単位で、アドレスをハッシュに加える（アドレスの種類の番号の後に、そのアドレスの長さのバイト列）。
fn update_ip(h: &mut Sha256, ip: IpAddr) {
    match limit_key(ip) {
        IpAddr::V4(v4) => {
            h.update([4]);
            h.update(v4.octets());
        }
        IpAddr::V6(v6) => {
            h.update([6]);
            h.update(v6.octets());
        }
    }
}

/// 制限の単位。IPv6は /64 ごとにまとめる（1人が多数のアドレスを使えるため）。
pub fn limit_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                IpAddr::V4(v4)
            } else {
                let s = v6.segments();
                IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
        }
    }
}

/// 回答で、どの上限に達したか（次に試せるまでの秒数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerLimited {
    Key(u64),
    Visitor(u64),
}

/// 1回を数える（1つの文で行い、同時のリクエストを取りこぼさない）。区切りが終わっていれば、数え直す。
/// 上限を超えた後は、上限＋1で止める（数えが際限なく増えないように）。返すのは、数えた後の回数と、区切りの残りの秒数。
const COUNT: &str = "INSERT INTO yomi.rate_limits AS r (key, expires_at, count)
     VALUES ($1, now() + make_interval(secs => $2), 1)
     ON CONFLICT (key) DO UPDATE SET
         count = CASE WHEN r.expires_at <= now() THEN 1 ELSE LEAST(r.count + 1, $3 + 1) END,
         expires_at = CASE WHEN r.expires_at <= now() THEN EXCLUDED.expires_at ELSE r.expires_at END
     RETURNING count, GREATEST(extract(epoch FROM r.expires_at - now())::float8, 0)";

/// 全体の行を、進めずに用意してロックする（区切りが終わっていれば0から）。返すのは、数えた回数と区切りの残りの秒数。
const OPEN_WHOLE: &str = "INSERT INTO yomi.rate_limits AS r (key, expires_at, count)
     VALUES ($1, now() + make_interval(secs => $2), 0)
     ON CONFLICT (key) DO UPDATE SET
         count = CASE WHEN r.expires_at <= now() THEN 0 ELSE r.count END,
         expires_at = CASE WHEN r.expires_at <= now() THEN EXCLUDED.expires_at ELSE r.expires_at END
     RETURNING count, GREATEST(extract(epoch FROM r.expires_at - now())::float8, 0)";

/// 取り分の行を、進めずに用意する。区切りの終わりは全体と同じにし、違っていれば（全体が次の区切りに移った）0から数える。
const OPEN_PART: &str = "INSERT INTO yomi.rate_limits AS r (key, expires_at, count)
     SELECT $1, w.expires_at, 0 FROM yomi.rate_limits w WHERE w.key = $2
     ON CONFLICT (key) DO UPDATE SET
         count = CASE WHEN r.expires_at = EXCLUDED.expires_at THEN r.count ELSE 0 END,
         expires_at = EXCLUDED.expires_at
     RETURNING count";

/// メモリの写し（上限に達している数えと、その区切りの終わり）。
struct Blocked {
    until: HashMap<[u8; 32], Instant>,
    /// 写しの数がこれに達したら掃除する。
    prune_at: usize,
}

pub struct RateLimiter {
    pool: PgPool,
    blocked: Mutex<Blocked>,
}

impl RateLimiter {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            blocked: Mutex::new(Blocked {
                until: HashMap::new(),
                prune_at: PRUNE_THRESHOLD,
            }),
        }
    }

    /// 1回を数える。上限を超えていれば、次に試せるまでの秒数を返す（外側の `Err` は、DBに届かず数えられなかったとき）。
    pub async fn check(&self, subject: Subject, limit: u32) -> Result<Result<(), u64>> {
        let digest = subject.digest();
        if let Some(wait) = self.blocked_for(&digest, Instant::now()) {
            return Ok(Err(wait));
        }
        let limit = i64::from(limit);
        let (count, remaining): (i64, f64) = sqlx::query_as(COUNT)
            .bind(&digest[..])
            .bind(subject.window().as_secs_f64())
            .bind(limit)
            .fetch_one(&self.pool)
            .await
            .context("count a request toward a rate limit")?;
        let remaining = Duration::try_from_secs_f64(remaining).unwrap_or_default();
        // 上限ちょうどに達したら、次からはDBに問い合わせずに断る
        if count >= limit {
            self.block(digest, Instant::now() + remaining);
        }
        Ok(if count > limit {
            Err(retry_after(remaining))
        } else {
            Ok(())
        })
    }

    /// 全体（`whole`）と、その中の1つの取り分（`part`）の両方に収まるときだけ、両方を1つ進める。
    ///
    /// - 取り分は、全体と同じ区切りで数える。別々に区切ると、取り分だけが先に数え直しになり、1つで全体を使い切れる。
    /// - 断ったときは、どちらも進めない（断られた試行で、ほかの分や、次の試行の分を減らさない）。
    pub async fn check_within(
        &self,
        (whole, whole_limit): (Subject, u32),
        (part, part_limit): (Subject, u32),
    ) -> Result<Result<(), u64>> {
        let (whole_key, part_key) = (whole.digest(), part.digest());
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin counting toward a shared rate limit")?;
        // 全体の行のロックで、同じ全体を数える処理を1つずつにする
        let (used, remaining): (i64, f64) = sqlx::query_as(OPEN_WHOLE)
            .bind(&whole_key[..])
            .bind(whole.window().as_secs_f64())
            .fetch_one(&mut *tx)
            .await
            .context("read a shared rate limit")?;
        let part_used: i64 = sqlx::query_scalar(OPEN_PART)
            .bind(&part_key[..])
            .bind(&whole_key[..])
            .fetch_one(&mut *tx)
            .await
            .context("read the share of a rate limit")?;
        if used >= i64::from(whole_limit) || part_used >= i64::from(part_limit) {
            let remaining = Duration::try_from_secs_f64(remaining).unwrap_or_default();
            return Ok(Err(retry_after(remaining)));
        }
        sqlx::query("UPDATE yomi.rate_limits SET count = count + 1 WHERE key IN ($1, $2)")
            .bind(&whole_key[..])
            .bind(&part_key[..])
            .execute(&mut *tx)
            .await
            .context("count toward a shared rate limit")?;
        tx.commit()
            .await
            .context("commit a shared rate limit count")?;
        Ok(Ok(()))
    }

    /// このプロセスが上限に達していると知っていれば、次に試せるまでの秒数（数えない。DBにも問い合わせない）。
    pub fn exceeded(&self, subject: Subject) -> Option<u64> {
        self.blocked_for(&subject.digest(), Instant::now())
    }

    /// キーとワークスペースの両方を数える。キーで止まったときは、ワークスペースの分を数えない。
    pub async fn check_request(
        &self,
        workspace: Uuid,
        key: Uuid,
        key_limit: u32,
        workspace_limit: u32,
    ) -> Result<Result<(), u64>> {
        if let Err(wait) = self
            .check(Subject::Key { workspace, key }, key_limit)
            .await?
        {
            return Ok(Err(wait));
        }
        self.check(Subject::Workspace(workspace), workspace_limit)
            .await
    }

    /// 回答の回数を数える（キー → 訪問者の1分 → 訪問者の1日の順。止まったところから先は数えない）。
    /// `visitor` は中継サーバーが渡した訪問者の識別子（なければ、キーの分だけを数える）。
    pub async fn check_answer(
        &self,
        workspace: Uuid,
        key: Uuid,
        visitor: Option<&str>,
        limits: &AnswerConfig,
    ) -> Result<Result<(), AnswerLimited>> {
        let by_key = self
            .check(
                Subject::AnswerKey { workspace, key },
                limits.key_requests_per_minute,
            )
            .await?;
        if let Err(wait) = by_key {
            return Ok(Err(AnswerLimited::Key(wait)));
        }
        let Some(visitor) = visitor else {
            return Ok(Ok(()));
        };
        // 識別子そのものは持たず、ハッシュだけを使う（ワークスペースIDは `digest` で合わせる）
        let visitor: [u8; 32] = Sha256::digest(visitor.as_bytes()).into();
        for (day, limit) in [
            (false, limits.visitor_requests_per_minute),
            (true, limits.visitor_requests_per_day),
        ] {
            let subject = Subject::Visitor {
                workspace,
                visitor,
                day,
            };
            if let Err(wait) = self.check(subject, limit).await? {
                return Ok(Err(AnswerLimited::Visitor(wait)));
            }
        }
        Ok(Ok(()))
    }

    fn blocked_for(&self, digest: &[u8; 32], now: Instant) -> Option<u64> {
        let blocked = self
            .blocked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let until = *blocked.until.get(digest)?;
        (until > now).then(|| retry_after(until - now))
    }

    fn block(&self, digest: [u8; 32], until: Instant) {
        let now = Instant::now();
        let mut blocked = self
            .blocked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if blocked.until.len() >= blocked.prune_at {
            blocked.until.retain(|_, t| *t > now);
            blocked.prune_at = (blocked.until.len() * 2).max(PRUNE_THRESHOLD);
        }
        blocked.until.insert(digest, until);
    }
}

/// 次に試せるまでの秒数（切り上げ。少なくとも1秒）。
fn retry_after(remaining: Duration) -> u64 {
    (remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)).max(1)
}

/// 期限の切れた数えを消す（常駐の片付けの処理から呼ぶ）。
/// 数えている途中の行は飛ばす（2行をロックする [`RateLimiter::check_within`] と待ち合わない）。
pub async fn sweep(pool: &PgPool) -> Result<u64> {
    let done = sqlx::query(
        "DELETE FROM yomi.rate_limits WHERE key IN (
             SELECT key FROM yomi.rate_limits WHERE expires_at <= now() FOR UPDATE SKIP LOCKED)",
    )
    .execute(pool)
    .await
    .context("remove expired rate limit counters")?;
    Ok(done.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digests_differ_by_kind_and_workspace() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let k = Uuid::new_v4();
        let all = [
            Subject::Key {
                workspace: a,
                key: k,
            },
            Subject::Key {
                workspace: b,
                key: k,
            },
            Subject::AnswerKey {
                workspace: a,
                key: k,
            },
            Subject::Workspace(a),
            Subject::AdminWorkspace(a),
            Subject::QueryRegistration(a),
            Subject::LinkCheckNow(a),
            Subject::AccountMail(a),
            Subject::AccountMailWorkspace(a),
            Subject::AdminUser(k),
            Subject::AdminEntranceUser {
                organization: a,
                user: k,
            },
            Subject::AdminEntranceUser {
                organization: b,
                user: k,
            },
            Subject::Visitor {
                workspace: a,
                visitor: [0; 32],
                day: false,
            },
            Subject::Visitor {
                workspace: a,
                visitor: [0; 32],
                day: true,
            },
        ];
        let digests: std::collections::HashSet<_> = all.iter().map(Subject::digest).collect();
        assert_eq!(digests.len(), all.len());
    }

    #[test]
    fn ipv6_is_grouped_by_64() {
        let d = |s: &str| Subject::LoginIp(s.parse().unwrap()).digest();
        assert_eq!(d("2001:db8:1:2::1"), d("2001:db8:1:2:ffff::9"));
        assert_ne!(d("2001:db8:1:2::1"), d("2001:db8:1:3::1"));
        // IPv4射影アドレスはIPv4として数える
        assert_eq!(d("198.18.0.9"), d("::ffff:198.18.0.9"));
        // 同じアドレスでも、何を数えるかが違えば別に数える
        assert_ne!(
            d("198.18.0.9"),
            Subject::MediaIp("198.18.0.9".parse().unwrap()).digest()
        );
    }

    #[test]
    fn retry_after_rounds_up_to_at_least_one_second() {
        assert_eq!(retry_after(Duration::ZERO), 1);
        assert_eq!(retry_after(Duration::from_millis(1500)), 2);
        assert_eq!(retry_after(Duration::from_secs(60)), 60);
    }
}
