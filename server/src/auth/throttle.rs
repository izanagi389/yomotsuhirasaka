//! ログインの回数制限（Q105）。
//!
//! - アカウント単位: 失敗が続くと、次に試せるまでの待ち時間を段階的に延ばす（上限15分。完全なロックにはしない）。
//!   状態はDB（`yomi.users`）に持つ。待ち時間中は、正しいパスワードでもログインできない。
//! - 知っている端末からのログインは、端末ごとに同じように数える（`yomi.known_devices`）。アカウントの待ち時間の対象にせず、
//!   アカウントの失敗にも数えない。パスワードを知らない人が失敗を送り続けても、本人を締め出せないようにするため。
//! - 本人確認の2段目（多要素認証のコードと再認証）の失敗は、パスワードの失敗とは別に数える。
//!   パスワードの成功で消えると、パスワードを知っている人がコードを総当たりできるため。
//!   また、パスワードを知らない人の失敗で、ログイン中の人の再認証が止まらないようにするため。
//! - 組織の入口のセッションでの2段目の失敗は、利用者と入口の組織の組ごとに数える（[`SecondFactorCounter`]）。
//! - IPアドレス単位: 1分あたりの試行の回数を制限する（`crate::rate_limit`。プロセスをまたいでDBで数える）。

use anyhow::Result;
use sqlx::PgPool;
use uuid::Uuid;

/// 待ち時間なしで許す、連続した失敗の回数。
pub const FREE_FAILURES: i32 = 5;
/// 最初の待ち時間（秒）。以後、失敗のたびに2倍にする。
pub const BASE_DELAY_SECONDS: f64 = 15.0;
/// 待ち時間の上限（秒）。
pub const MAX_DELAY_SECONDS: f64 = 15.0 * 60.0;

/// 失敗を記録し、必要なら待ち時間を設定する（1つの文で行い、同時の失敗を取りこぼさない）。
/// 待ち時間は、`FREE_FAILURES` 回目の失敗で `BASE_DELAY_SECONDS`、以後2倍ずつ、上限 `MAX_DELAY_SECONDS`。
pub async fn record_failure(pool: &PgPool, user_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.users SET
            failed_login_count = failed_login_count + 1,
            login_blocked_until = CASE
                WHEN failed_login_count + 1 >= $2
                THEN now() + make_interval(secs => LEAST($4, $3 * power(2::float8, LEAST(failed_login_count + 1 - $2, 30)::float8)))
                ELSE login_blocked_until
            END
         WHERE id = $1",
    )
    .bind(user_id)
    .bind(FREE_FAILURES)
    .bind(BASE_DELAY_SECONDS)
    .bind(MAX_DELAY_SECONDS)
    .execute(pool)
    .await?;
    Ok(())
}

/// 成功したら、失敗の記録を消す。
pub async fn record_success(pool: &PgPool, user_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.users SET failed_login_count = 0, login_blocked_until = NULL
         WHERE id = $1 AND (failed_login_count <> 0 OR login_blocked_until IS NOT NULL)",
    )
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// 知っている端末からの失敗を記録し、必要なら待ち時間を設定する（数え方はアカウントと同じ）。
pub async fn record_device_failure(pool: &PgPool, user_id: Uuid, device_hash: &[u8]) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.known_devices SET
            failed_login_count = failed_login_count + 1,
            login_blocked_until = CASE
                WHEN failed_login_count + 1 >= $3
                THEN now() + make_interval(secs => LEAST($5, $4 * power(2::float8, LEAST(failed_login_count + 1 - $3, 30)::float8)))
                ELSE login_blocked_until
            END
         WHERE user_id = $1 AND device_hash = $2",
    )
    .bind(user_id)
    .bind(device_hash)
    .bind(FREE_FAILURES)
    .bind(BASE_DELAY_SECONDS)
    .bind(MAX_DELAY_SECONDS)
    .execute(pool)
    .await?;
    Ok(())
}

/// 知っている端末からパスワードが通ったら、その端末の失敗の記録を消す（アカウントの記録は消さない）。
pub async fn record_device_success(pool: &PgPool, user_id: Uuid, device_hash: &[u8]) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.known_devices SET failed_login_count = 0, login_blocked_until = NULL
         WHERE user_id = $1 AND device_hash = $2
           AND (failed_login_count <> 0 OR login_blocked_until IS NOT NULL)",
    )
    .bind(user_id)
    .bind(device_hash)
    .execute(pool)
    .await?;
    Ok(())
}

/// 2段目の失敗をどこに数えるか。
#[derive(Debug, Clone, Copy)]
pub enum SecondFactorCounter {
    /// アカウント全体（ログインの2段目と、組織の入口でないセッション）。待ち時間中は、ログインもできない。
    Account,
    /// この組織の入口のセッションだけ。組織の管理者は所属者のログインを偽れるので、その失敗で、本人のほかの手段での
    /// ログインを止めさせない。
    Entrance(Uuid),
}

impl SecondFactorCounter {
    pub fn of(current: &super::session::Current) -> Self {
        current
            .entrance_organization_id
            .map_or(Self::Account, Self::Entrance)
    }
}

/// 組織の入口での2段目の失敗による、待ち時間中か。
pub async fn entrance_second_factor_blocked(
    pool: &PgPool,
    user_id: Uuid,
    organization_id: Uuid,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.entrance_second_factor_failures
                        WHERE user_id = $1 AND organization_id = $2 AND blocked_until > now())",
    )
    .bind(user_id)
    .bind(organization_id)
    .fetch_one(pool)
    .await?)
}

/// 組織の入口での2段目の失敗を記録し、必要なら待ち時間を設定する（数え方はアカウントと同じ）。
pub async fn record_entrance_second_factor_failure(
    pool: &PgPool,
    user_id: Uuid,
    organization_id: Uuid,
) -> Result<()> {
    // 1回目（行を作るとき）は、`FREE_FAILURES` に届かないので待ち時間はない
    sqlx::query(
        "INSERT INTO yomi.entrance_second_factor_failures AS f (user_id, organization_id, failed_count)
         VALUES ($1, $2, 1)
         ON CONFLICT (user_id, organization_id) DO UPDATE SET
            failed_count = f.failed_count + 1,
            blocked_until = CASE
                WHEN f.failed_count + 1 >= $3
                THEN now() + make_interval(secs => LEAST($5, $4 * power(2::float8, LEAST(f.failed_count + 1 - $3, 30)::float8)))
                ELSE f.blocked_until
            END",
    )
    .bind(user_id)
    .bind(organization_id)
    .bind(FREE_FAILURES)
    .bind(BASE_DELAY_SECONDS)
    .bind(MAX_DELAY_SECONDS)
    .execute(pool)
    .await?;
    Ok(())
}

/// 組織の入口で2段目に成功したら、その入口での失敗の記録を消す（アカウントの記録は消さない）。
pub async fn record_entrance_second_factor_success(
    pool: &PgPool,
    user_id: Uuid,
    organization_id: Uuid,
) -> Result<()> {
    sqlx::query(
        "DELETE FROM yomi.entrance_second_factor_failures WHERE user_id = $1 AND organization_id = $2",
    )
    .bind(user_id)
    .bind(organization_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// 2段目の失敗を記録し、必要なら待ち時間を設定する（数え方はパスワードと同じ）。
pub async fn record_second_factor_failure(pool: &PgPool, user_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.users SET
            second_factor_failed_count = second_factor_failed_count + 1,
            second_factor_blocked_until = CASE
                WHEN second_factor_failed_count + 1 >= $2
                THEN now() + make_interval(secs => LEAST($4, $3 * power(2::float8, LEAST(second_factor_failed_count + 1 - $2, 30)::float8)))
                ELSE second_factor_blocked_until
            END
         WHERE id = $1",
    )
    .bind(user_id)
    .bind(FREE_FAILURES)
    .bind(BASE_DELAY_SECONDS)
    .bind(MAX_DELAY_SECONDS)
    .execute(pool)
    .await?;
    Ok(())
}

/// 2段目に成功したら、2段目の失敗の記録を消す。
pub async fn record_second_factor_success(pool: &PgPool, user_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE yomi.users SET second_factor_failed_count = 0, second_factor_blocked_until = NULL
         WHERE id = $1 AND (second_factor_failed_count <> 0 OR second_factor_blocked_until IS NOT NULL)",
    )
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}
