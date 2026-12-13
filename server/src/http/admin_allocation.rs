//! 組織の管理者による、ワークスペースの天井の割り振りの範囲（11-permissions-and-audit.md「組織の上限と予算」、
//! 2026-12-12 の持ち主の判断）。天井の変更そのものは `admin_media::set_limits`。
//!
//! - 上げられるのは、組織の上限がある項目ではその値まで、ない項目では設定ファイルの既定値まで。それより上げられるのは
//!   サーバー管理者だけ（LLM の料金はインスタンスのキーにかかるため）。
//! - 下げることは、いつでもできる（サーバー管理者が範囲より高く決めた天井を、途中まで下げるときも含む）。
//! - 割り振りの合計は確かめない。組織の上限を超えて割り振ってもよく、止めるのは実際の使用量（INV-ORG-07）。
//! - 組織の上限は入力と出力を合わせた月ごとの数なので、入力・出力、月・日のそれぞれの天井を、その値までにする。

use axum::http::StatusCode;
use sqlx::PgConnection;
use uuid::Uuid;

use super::admin_media;
use super::error::ApiError;
use crate::budget::{self, Direction, Kind, organization};
use crate::config::Config;
use crate::media::usage;

/// 変える天井の値。項目がない（変えない）は None、既定値に戻すは Some(None)。
#[allow(clippy::option_option)] // `SetLimits` と同じ理由（「ない」と「null」を区別する）
pub type Change = Option<Option<i64>>;

/// 1つの予算（種類と向き）の天井の変更。
pub struct BudgetChange {
    pub kind: Kind,
    pub direction: Direction,
    pub per_month: Change,
    pub per_day: Change,
}

/// 組織の管理者が `requested` に変えてよいかを確かめる。だめなら、上げられる最大の値を返す。
fn check_range(
    requested: Change,
    current: i64,
    default: i64,
    organization_cap: Option<i64>,
) -> Result<(), i64> {
    let Some(value) = requested else {
        return Ok(());
    };
    let value = value.unwrap_or(default);
    let max = organization_cap.unwrap_or(default);
    if value <= max || value <= current {
        Ok(())
    } else {
        Err(max)
    }
}

fn exceeded(what: &str, max: i64) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "ceiling_exceeds_allocation",
        format!(
            "{what} can be raised to {max} at most. Ask a server administrator to raise it further."
        ),
    )
}

fn name(kind: Kind, direction: Direction) -> &'static str {
    match (kind, direction) {
        (Kind::Embedding | Kind::VisitorEmbedding, _) => "The embedding token limit",
        (Kind::VisitorAnswers, Direction::Input) => "The answer input token limit",
        (Kind::VisitorAnswers, Direction::Output) => "The answer output token limit",
        (Kind::EditorAssist, Direction::Input) => "The assist input token limit",
        (Kind::EditorAssist, Direction::Output) => "The assist output token limit",
    }
}

/// 組織の管理者が変えてよい範囲かを確かめる。呼ぶ側が、天井の行（`workspace_limits`）を締めたトランザクションの中で、
/// 変える前に呼ぶ（今の天井と比べるため）。
pub async fn check(
    conn: &mut PgConnection,
    config: &Config,
    workspace_id: Uuid,
    media_bytes: Change,
    budgets: &[BudgetChange],
) -> Result<(), ApiError> {
    if media_bytes.is_some() {
        let current = admin_media::quota(&mut *conn, config, workspace_id).await?;
        let cap = usage::cap_of_workspace(&mut *conn, workspace_id).await?;
        check_range(
            media_bytes,
            current,
            admin_media::default_quota(config),
            cap,
        )
        .map_err(|max| exceeded("The media limit in bytes", max))?;
    }
    for change in budgets {
        if change.per_month.is_none() && change.per_day.is_none() {
            continue;
        }
        let (kind, direction) = (change.kind, change.direction);
        let current = budget::ceiling(&mut *conn, config, workspace_id, kind, direction).await?;
        let default = budget::default_ceiling(config, kind, direction);
        let (_, cap) = organization::cap_of_workspace(&mut *conn, workspace_id, kind).await?;
        check_range(change.per_month, current.per_month, default.per_month, cap)
            .and_then(|()| check_range(change.per_day, current.per_day, default.per_day, cap))
            .map_err(|max| exceeded(name(kind, direction), max))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raising_stops_at_the_organization_cap_or_the_default() {
        // 組織の上限があれば、その値まで（既定値より高くても低くても）
        assert_eq!(check_range(Some(Some(500)), 100, 100, Some(500)), Ok(()));
        assert_eq!(check_range(Some(Some(501)), 100, 100, Some(500)), Err(500));
        assert_eq!(check_range(Some(Some(60)), 10, 100, Some(50)), Err(50));
        // なければ、設定ファイルの既定値まで
        assert_eq!(check_range(Some(Some(100)), 0, 100, None), Ok(()));
        assert_eq!(check_range(Some(Some(101)), 0, 100, None), Err(100));
    }

    #[test]
    fn lowering_is_always_allowed() {
        // サーバー管理者が範囲より高く決めた天井も、途中まで下げられる。同じ値の送り直しも通る
        assert_eq!(check_range(Some(Some(900)), 1000, 100, None), Ok(()));
        assert_eq!(check_range(Some(Some(1000)), 1000, 100, None), Ok(()));
        assert_eq!(check_range(Some(Some(1001)), 1000, 100, None), Err(100));
    }

    #[test]
    fn going_back_to_the_default_counts_as_the_default_value() {
        assert_eq!(check_range(Some(None), 10, 100, None), Ok(()));
        assert_eq!(check_range(Some(None), 10, 100, Some(50)), Err(50));
        assert_eq!(check_range(None, 10, 100, Some(50)), Ok(()));
    }
}
