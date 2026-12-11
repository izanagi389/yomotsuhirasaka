//! 管理者への通知のうち、急増の検知（13-security.md「管理者への通知」、Q174、計画の15番）。
//!
//! - 数えるもの: ログインの失敗（パスワードと2段目）と、回数制限への到達（429）。
//! - 攻撃のたびに DB へ書かないよう、プロセスのメモリでまとめて数え、10秒ごとに1分単位の件数として DB（`yomi.alert_events`）に足す。
//!   サーバーが複数でも、件数は DB で合わせて数える。
//! - 直近 `window_seconds` の件数がしきい値以上なら、インスタンス単位の通知（`alert.*`）を監査ログに残す。同じ種類は
//!   `cooldown_seconds` に1回まで（複数のサーバーで二重に残さないよう、アドバイザリーロックの中で判断する）。
//! - 通知の詳細には、件数・期間と、件数の多い順に最大10件ずつのIPアドレス・利用者のID・メールアドレスを入れる。
//!   メールアドレスは存在するアカウントのものだけ（入力された任意の文字列は流さない）。インスタンス単位なので、
//!   サーバー管理者とインスタンス全体の書き出し先にだけ出る（ワークスペースをまたぐ情報のため。Q101）。
//! - 組織ごとにも、その組織の所属者（存在するアカウント）に関する件数だけで同じ判断をし、組織の単位の通知を残す。
//!   詳細は件数・期間と、所属者の利用者のID・メールアドレス・件数だけ（IPアドレスと、所属者でない宛先は入れない）。
//!   複数の組織に属する人の件数は、それぞれの組織で数える（Q11、INV-ORG-09）。
//!   しきい値・期間・間隔は、インスタンス単位と同じ設定を使う。
//! - 1日より古い件数は消す。

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit::{self, action};
use crate::config::AlertsConfig;
use crate::periodic::{self, Task};

/// 数える種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    LoginFailure,
    RateLimited,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::LoginFailure => "login_failure",
            Kind::RateLimited => "rate_limited",
        }
    }
    fn action(self) -> &'static str {
        match self {
            Kind::LoginFailure => action::ALERT_LOGIN_FAILURES,
            Kind::RateLimited => action::ALERT_RATE_LIMITED,
        }
    }
    fn threshold(self, c: &AlertsConfig) -> i64 {
        match self {
            Kind::LoginFailure => c.login_failures,
            Kind::RateLimited => c.rate_limited,
        }
    }
}

const KINDS: [Kind; 2] = [Kind::LoginFailure, Kind::RateLimited];
/// メモリにためる組の数の上限（超えたら、IPアドレスと利用者を分けずに数える）。
const MAX_KEYS: usize = 10_000;
/// DB に書いて判断する間隔。
const FLUSH: Duration = Duration::from_secs(10);
/// 詳細に入れる件数。
const TOP: i64 = 10;

type Key = (Kind, Option<IpAddr>, Option<Uuid>);

static PENDING: LazyLock<Mutex<HashMap<Key, i64>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// 1件数える（すぐに戻る。DB には書かない）。
pub fn note(kind: Kind, ip: Option<IpAddr>, user: Option<Uuid>) {
    let Ok(mut pending) = PENDING.lock() else {
        return;
    };
    let key = if pending.len() >= MAX_KEYS && !pending.contains_key(&(kind, ip, user)) {
        (kind, None, None)
    } else {
        (kind, ip, user)
    };
    *pending.entry(key).or_insert(0) += 1;
}

/// たまった件数を DB に足す。
async fn flush(pool: &PgPool) -> Result<()> {
    let drained: Vec<(Key, i64)> = match PENDING.lock() {
        Ok(mut p) => p.drain().collect(),
        Err(_) => return Ok(()),
    };
    for ((kind, ip, user), count) in drained {
        sqlx::query(
            "INSERT INTO yomi.alert_events (kind, bucket_at, ip, user_id, count)
             VALUES ($1, date_trunc('minute', now()), $2, $3, $4)
             ON CONFLICT (kind, bucket_at, coalesce(ip, ''), coalesce(user_id, '00000000-0000-0000-0000-000000000000'))
             DO UPDATE SET count = yomi.alert_events.count + EXCLUDED.count",
        )
        .bind(kind.name())
        .bind(ip.map(|i| i.to_string()))
        .bind(user)
        .bind(count)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// 期間と、同じ種類の通知の間隔（秒）。
fn seconds(config: &AlertsConfig) -> (f64, f64) {
    // 秒数は設定の小さな値（2^53 よりずっと小さい）なので、f64 にしても値は変わらない
    #[allow(clippy::cast_precision_loss)]
    (config.window_seconds as f64, config.cooldown_seconds as f64)
}

/// しきい値を超えていれば、インスタンス単位と組織の単位の通知を残す。
async fn check(pool: &PgPool, config: &AlertsConfig, kind: Kind) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('yomi:alerts:' || $1, 0))")
        .bind(kind.name())
        .execute(&mut *tx)
        .await?;
    check_instance(&mut tx, config, kind).await?;
    check_organizations(&mut tx, config, kind).await?;
    tx.commit().await?;
    Ok(())
}

/// インスタンス全体の件数で判断する。
async fn check_instance(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    config: &AlertsConfig,
    kind: Kind,
) -> Result<()> {
    let (window, cooldown) = seconds(config);
    let total: i64 = sqlx::query_scalar(
        "SELECT coalesce(sum(count), 0)::bigint FROM yomi.alert_events
         WHERE kind = $1 AND bucket_at > now() - make_interval(secs => $2)",
    )
    .bind(kind.name())
    .bind(window)
    .fetch_one(&mut **tx)
    .await?;
    if total < kind.threshold(config) {
        return Ok(());
    }
    let recent: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.audit_log
                        WHERE workspace_id IS NULL AND organization_id IS NULL AND action = $1
                          AND created_at > now() - make_interval(secs => $2))",
    )
    .bind(kind.action())
    .bind(cooldown)
    .fetch_one(&mut **tx)
    .await?;
    if recent {
        return Ok(());
    }
    let ips: Vec<(String, i64)> = sqlx::query_as(
        "SELECT ip, sum(count)::bigint AS n FROM yomi.alert_events
         WHERE kind = $1 AND bucket_at > now() - make_interval(secs => $2) AND ip IS NOT NULL
         GROUP BY ip ORDER BY n DESC, ip LIMIT $3",
    )
    .bind(kind.name())
    .bind(window)
    .bind(TOP)
    .fetch_all(&mut **tx)
    .await?;
    let users: Vec<(Uuid, Option<String>, i64)> = sqlx::query_as(
        "SELECT e.user_id, u.email, sum(e.count)::bigint AS n FROM yomi.alert_events e
         LEFT JOIN yomi.users u ON u.id = e.user_id
         WHERE e.kind = $1 AND e.bucket_at > now() - make_interval(secs => $2) AND e.user_id IS NOT NULL
         GROUP BY e.user_id, u.email ORDER BY n DESC, e.user_id LIMIT $3",
    )
    .bind(kind.name())
    .bind(window)
    .bind(TOP)
    .fetch_all(&mut **tx)
    .await?;
    let details = json!({
        "count": total,
        "windowSeconds": config.window_seconds,
        "topIps": ips.iter().map(|(ip, n)| json!({ "ip": ip, "count": n })).collect::<Vec<_>>(),
        "topUsers": users.iter().map(|(id, email, n)| json!({ "userId": id, "email": email, "count": n })).collect::<Vec<_>>(),
    });
    let targets: Vec<Uuid> = users.iter().map(|(id, _, _)| *id).collect();
    audit::record_full(
        &mut **tx,
        None,
        None,
        kind.action(),
        &targets,
        true,
        Some(&details),
    )
    .await?;
    tracing::warn!(
        kind = kind.name(),
        count = total,
        "admin alert: spike detected"
    );
    Ok(())
}

/// 組織ごとに、その組織の所属者に関する件数で判断する（Q11）。
async fn check_organizations(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    config: &AlertsConfig,
    kind: Kind,
) -> Result<()> {
    let (window, cooldown) = seconds(config);
    // しきい値に届き、間隔の中でまだ知らせていない組織だけ
    let organizations: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT m.organization_id, sum(e.count)::bigint AS n
         FROM yomi.alert_events e
         JOIN yomi.organization_members m ON m.user_id = e.user_id
         WHERE e.kind = $1 AND e.bucket_at > now() - make_interval(secs => $2)
         GROUP BY m.organization_id
         HAVING sum(e.count) >= $3
            AND NOT EXISTS (SELECT 1 FROM yomi.audit_log a
                            WHERE a.organization_id = m.organization_id AND a.workspace_id IS NULL
                              AND a.action = $4 AND a.created_at > now() - make_interval(secs => $5))
         ORDER BY m.organization_id",
    )
    .bind(kind.name())
    .bind(window)
    .bind(kind.threshold(config))
    .bind(kind.action())
    .bind(cooldown)
    .fetch_all(&mut **tx)
    .await?;
    for (organization, total) in organizations {
        let users: Vec<(Uuid, String, i64)> = sqlx::query_as(
            "SELECT e.user_id, u.email, sum(e.count)::bigint AS n
             FROM yomi.alert_events e
             JOIN yomi.organization_members m ON m.user_id = e.user_id AND m.organization_id = $3
             JOIN yomi.users u ON u.id = e.user_id
             WHERE e.kind = $1 AND e.bucket_at > now() - make_interval(secs => $2)
             GROUP BY e.user_id, u.email ORDER BY n DESC, e.user_id LIMIT $4",
        )
        .bind(kind.name())
        .bind(window)
        .bind(organization)
        .bind(TOP)
        .fetch_all(&mut **tx)
        .await?;
        let details = json!({
            "count": total,
            "windowSeconds": config.window_seconds,
            "topUsers": users.iter().map(|(id, email, n)| json!({ "userId": id, "email": email, "count": n })).collect::<Vec<_>>(),
        });
        let targets: Vec<Uuid> = std::iter::once(organization)
            .chain(users.iter().map(|(id, _, _)| *id))
            .collect();
        audit::record_in_organization(
            &mut **tx,
            organization,
            None,
            kind.action(),
            &targets,
            true,
            Some(&details),
        )
        .await?;
        tracing::warn!(
            kind = kind.name(),
            count = total,
            organization = %organization,
            "admin alert: spike detected in an organization"
        );
    }
    Ok(())
}

/// すべての種類の急増を調べ、古い件数を消す。
async fn check_all(pool: &PgPool, config: &AlertsConfig) {
    for kind in KINDS {
        if let Err(e) = check(pool, config, kind).await {
            tracing::error!("admin alerts: {e:#}");
        }
    }
    if let Err(e) =
        sqlx::query("DELETE FROM yomi.alert_events WHERE bucket_at < now() - interval '1 day'")
            .execute(pool)
            .await
    {
        tracing::error!("admin alerts: cannot remove old counts: {e:#}");
    }
}

/// 急増の検知の常駐の処理を始める。
pub fn spawn(pool: PgPool, config: AlertsConfig) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(FLUSH);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            // 数えた件数は、どのプロセスも自分の分をDBに書く
            if let Err(e) = flush(&pool).await {
                tracing::error!("admin alerts: cannot record counts: {e:#}");
                continue;
            }
            // 合計での検知と古い件数の削除は、1つのプロセスだけが行う（同じ急増を二重に知らせない。Q3）
            if let Err(e) =
                periodic::exclusively(&pool, Task::Alerts, check_all(&pool, &config)).await
            {
                tracing::error!("admin alerts: {e:#}");
            }
        }
    })
}
