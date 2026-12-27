//! 管理者が送る招待とリセットのメールの上限（13-security.md「組織ごとの上限」、2026-12-27・28、持ち主の判断）。
//!
//! - 組織ごとに数える。1つの組織の管理者が大量に送って、ほかの組織のメールを遅らせたり、送信元の評判を落としたりしないようにする。
//!   ワークスペースを増やしても、上限は増えない。
//! - 1つのワークスペースが使えるのは、組織の上限の4分の3まで（同じ組織に、ほかのワークスペースがあるとき）。
//!   ほかのワークスペースが送る分を残す（INV-TEN-03）。
//! - サーバー管理者の操作は数えない。

use uuid::Uuid;

use super::AppState;
use super::error::ApiError;
use crate::access;
use crate::auth::session::Current;
use crate::rate_limit::Subject;

/// どこの管理者として送るか。
#[derive(Debug, Clone, Copy)]
pub enum Sender {
    Workspace(Uuid),
    Organization(Uuid),
}

/// 1通を数える。上限を超えていれば 429。
pub async fn count(state: &AppState, current: &Current, sender: Sender) -> Result<(), ApiError> {
    if access::acts_as_server_admin(current) {
        return Ok(());
    }
    let limit = state.config.limits.account_mails_per_organization_per_hour;
    let limiter = &state.rate_limiter;
    let counted = match sender {
        Sender::Organization(organization) => {
            limiter
                .check(Subject::AccountMail(organization), limit)
                .await
        }
        Sender::Workspace(workspace) => {
            let (organization, has_others) = organization_of(state, workspace).await?;
            let share = if has_others { share_of(limit) } else { limit };
            limiter
                .check_within(
                    (Subject::AccountMail(organization), limit),
                    (Subject::AccountMailWorkspace(workspace), share),
                )
                .await
        }
    };
    counted
        .map_err(|e| ApiError::rate_limit_unavailable(&e))?
        .map_err(|retry| {
            ApiError::too_many(
                "account_mail_rate_limited",
                "Too many invitations and resets were sent in the last hour. Try again later.",
                retry,
            )
        })
}

/// 1つのワークスペースが使える数（上限が1のときは、分けられないので1）。
fn share_of(limit: u32) -> u32 {
    // 掛けてから割ると、大きな設定の値であふれる
    (limit - limit.div_ceil(4)).max(1)
}

/// ワークスペースの組織と、その組織にほかのワークスペースがあるか。
async fn organization_of(state: &AppState, workspace: Uuid) -> Result<(Uuid, bool), ApiError> {
    sqlx::query_as(
        "SELECT w.organization_id,
                EXISTS (SELECT 1 FROM yomi.workspaces o WHERE o.organization_id = w.organization_id AND o.id <> w.id)
         FROM yomi.workspaces w WHERE w.id = $1",
    )
    .bind(workspace)
    .fetch_optional(&state.pool)
    .await
    .map_err(anyhow::Error::from)?
    .ok_or_else(ApiError::not_found)
}

#[cfg(test)]
mod tests {
    use super::share_of;

    #[test]
    fn a_workspace_leaves_a_quarter_to_the_others() {
        assert_eq!(share_of(100), 75);
        assert_eq!(share_of(3), 2);
        assert_eq!(share_of(1), 1);
        assert_eq!(share_of(u32::MAX), u32::MAX / 4 * 3 + 2);
    }
}
