//! 組織の予算の上限（10-llm-and-budget.md「組織の上限」、INV-ORG-07）。
//!
//! - サーバー管理者が、組織ごとに3つの予算の月ごとの上限を決める。入力と出力は合わせて1つの数で数える
//!   （2026-12-12 の持ち主の判断）。NULL は上限なし。
//! - 訪問者の検索語と質問文の埋め込みは、埋め込みの上限を当てて、記事の分と別に数える（ワークスペースと同じ）。
//! - ワークスペースの確保と同じトランザクションで、ワークスペースの行のあとに組織の行を締める（締める順を決めて、
//!   行の締め合いで止まらないようにする）。上限を使う瞬間に読む（原則3）。
//! - 組織の上限で断ったら、月に1回、組織の監査ログに知らせる記録を残す（組織の管理者に届く）。

use anyhow::Result;
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use super::Kind;
use crate::audit;

/// ワークスペースの組織と、その組織の `kind` の月ごとの上限（None は上限なし）。
pub(super) async fn cap_of_workspace(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    kind: Kind,
) -> Result<(Uuid, Option<i64>)> {
    // 列は種類ごとに決まった文（SQL の識別子を組み立てない）
    let sql = match kind {
        Kind::VisitorAnswers => {
            "SELECT o.id, o.answer_tokens_per_month FROM yomi.workspaces w
             JOIN yomi.organizations o ON o.id = w.organization_id WHERE w.id = $1"
        }
        Kind::EditorAssist => {
            "SELECT o.id, o.assist_tokens_per_month FROM yomi.workspaces w
             JOIN yomi.organizations o ON o.id = w.organization_id WHERE w.id = $1"
        }
        Kind::Embedding | Kind::VisitorEmbedding => {
            "SELECT o.id, o.embedding_tokens_per_month FROM yomi.workspaces w
             JOIN yomi.organizations o ON o.id = w.organization_id WHERE w.id = $1"
        }
    };
    Ok(sqlx::query_as(sql)
        .bind(workspace_id)
        .fetch_one(conn)
        .await?)
}

/// 今月の組織の使用量の行を作って締め、使った数を返す。
pub(super) async fn lock_usage(
    conn: &mut PgConnection,
    organization_id: Uuid,
    kind: Kind,
    month_start: &str,
) -> Result<i64> {
    sqlx::query(
        "INSERT INTO yomi.organization_budget_usage (organization_id, kind, period_start)
         VALUES ($1, $2, $3::date) ON CONFLICT DO NOTHING",
    )
    .bind(organization_id)
    .bind(kind.as_str())
    .bind(month_start)
    .execute(&mut *conn)
    .await?;
    Ok(sqlx::query_scalar(
        "SELECT tokens FROM yomi.organization_budget_usage
         WHERE organization_id = $1 AND kind = $2 AND period_start = $3::date
         FOR UPDATE",
    )
    .bind(organization_id)
    .bind(kind.as_str())
    .bind(month_start)
    .fetch_one(&mut *conn)
    .await?)
}

/// 組織の今月の使用量に `delta` を足す（精算では負の数もある。0 より下げない）。行がなければ作る。
pub(super) async fn add(
    executor: impl PgExecutor<'_>,
    organization_id: Uuid,
    kind: Kind,
    month_start: &str,
    delta: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO yomi.organization_budget_usage (organization_id, kind, period_start, tokens)
         VALUES ($1, $2, $3::date, GREATEST($4, 0))
         ON CONFLICT (organization_id, kind, period_start)
         DO UPDATE SET tokens = GREATEST(yomi.organization_budget_usage.tokens + $4, 0)",
    )
    .bind(organization_id)
    .bind(kind.as_str())
    .bind(month_start)
    .bind(delta)
    .execute(executor)
    .await?;
    Ok(())
}

fn exhausted_action(kind: Kind) -> &'static str {
    match kind {
        Kind::Embedding | Kind::VisitorEmbedding => audit::action::ORGANIZATION_BUDGET_EXHAUSTED,
        Kind::VisitorAnswers => audit::action::ORGANIZATION_ANSWER_BUDGET_EXHAUSTED,
        Kind::EditorAssist => audit::action::ORGANIZATION_ASSIST_BUDGET_EXHAUSTED,
    }
}

/// 組織の上限で断った。今月で初めてなら、組織の監査ログに知らせる記録を残す（月に1回）。
pub(super) async fn refused(
    conn: &mut PgConnection,
    organization_id: Uuid,
    kind: Kind,
    month_start: &str,
) -> Result<()> {
    let first: Option<Uuid> = sqlx::query_scalar(
        "UPDATE yomi.organization_budget_usage SET exhausted_at = now()
         WHERE organization_id = $1 AND kind = $2 AND period_start = $3::date AND exhausted_at IS NULL
         RETURNING organization_id",
    )
    .bind(organization_id)
    .bind(kind.as_str())
    .bind(month_start)
    .fetch_optional(&mut *conn)
    .await?;
    if first.is_some() {
        audit::record_in_organization(
            &mut *conn,
            organization_id,
            None,
            exhausted_action(kind),
            &[organization_id],
            false,
            None,
        )
        .await?;
    }
    Ok(())
}

/// 組織の上限が変わった。今月の「断った」の印を、組織と、その組織のワークスペースの月の行から消す
/// （次に断ったら、また知らせる。ワークスペースの `resumed` と同じ考え方）。
/// ワークスペースが自分の予算で断った印も消える（上限を変えたら知らせ直す、という扱いに合わせて受け入れる）。
pub async fn resumed(conn: &mut PgConnection, organization_id: Uuid, kind: Kind) -> Result<()> {
    // 確保と同じ順（ワークスペースの行 → 組織の行）で締める
    sqlx::query(
        "UPDATE yomi.budget_usage u SET exhausted_at = NULL
         FROM yomi.workspaces w
         WHERE w.id = u.workspace_id AND w.organization_id = $1 AND u.exhausted_at IS NOT NULL
           AND (u.kind = $2 OR ($2 = 'embedding' AND u.kind = 'visitor_embedding'))
           AND u.period = 'month' AND u.period_start = date_trunc('month', now() AT TIME ZONE 'UTC')::date",
    )
    .bind(organization_id)
    .bind(kind.as_str())
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE yomi.organization_budget_usage SET exhausted_at = NULL
         WHERE organization_id = $1 AND exhausted_at IS NOT NULL
           AND (kind = $2 OR ($2 = 'embedding' AND kind = 'visitor_embedding'))
           AND period_start = date_trunc('month', now() AT TIME ZONE 'UTC')::date",
    )
    .bind(organization_id)
    .bind(kind.as_str())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// 組織の今月の使用量（入力と出力の合計）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Usage {
    pub tokens: i64,
    /// 今月、組織の上限で初めて断った時刻（RFC 3339、UTC。上限を変えるまで）。
    pub exhausted_at: Option<String>,
}

/// `month_start`（`YYYY-MM-DD`）の月の組織の使用量。
pub async fn usage(
    executor: impl PgExecutor<'_>,
    organization_id: Uuid,
    kind: Kind,
    month_start: &str,
) -> Result<Usage> {
    let row: Option<(i64, Option<String>)> = sqlx::query_as(
        r#"SELECT tokens, to_char(exhausted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
         FROM yomi.organization_budget_usage
         WHERE organization_id = $1 AND kind = $2 AND period_start = $3::date"#,
    )
    .bind(organization_id)
    .bind(kind.as_str())
    .bind(month_start)
    .fetch_optional(executor)
    .await?;
    Ok(
        row.map_or_else(Usage::default, |(tokens, exhausted_at)| Usage {
            tokens,
            exhausted_at,
        }),
    )
}
