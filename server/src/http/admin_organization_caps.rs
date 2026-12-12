//! 管理API: 組織の上限と使用量（11-permissions-and-audit.md「組織の上限と予算」、10-llm-and-budget.md「組織の上限」）。
//!
//! | メソッド | パス | 内容 | 誰が |
//! |---|---|---|---|
//! | GET | /api/admin/organizations/{org}/usage | 今月の予算ごとの使用量、使っているメディアの容量、それぞれの上限 | サーバー管理者・その組織の管理者（多要素認証） |
//!
//! 上限の変更は、組織の作成（POST）と変更（PATCH）の `caps` で行う（サーバー管理者だけ）。
//! - 予算の上限は月ごとで、入力と出力を合わせて数える（2026-12-12 の持ち主の判断）。null は上限なし。
//! - 予算の上限を変えたら、今月の「断った」の印を消す（次に断ったら、また知らせる）。

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::AppState;
use super::admin_organizations::parse_id;
use super::error::ApiError;
use super::extract::AuthSession;
use crate::access;
use crate::budget::{Kind, organization};

/// 組織の上限（null は上限なし）。
#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Caps {
    /// ワークスペースの数の上限。
    pub workspaces: Option<i32>,
    /// 3つの予算の月ごとの上限（トークン数。入力と出力の合計）。
    pub answer_tokens_per_month: Option<i64>,
    pub assist_tokens_per_month: Option<i64>,
    pub embedding_tokens_per_month: Option<i64>,
    /// メディアの容量の合計の上限（バイト）。
    pub media_bytes: Option<i64>,
}

/// 組織の上限の列の値（ワークスペースの数、回答、支援、埋め込み、メディアの順）。
pub type CapsRow = (
    Option<i32>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
);

impl From<CapsRow> for Caps {
    fn from((workspaces, answer, assist, embedding, media_bytes): CapsRow) -> Self {
        Self {
            workspaces,
            answer_tokens_per_month: answer,
            assist_tokens_per_month: assist,
            embedding_tokens_per_month: embedding,
            media_bytes,
        }
    }
}

// 項目が「ない」（変えない）と「null」（上限なし）を区別するため、Option<Option<_>> を使う
#[allow(clippy::option_option)]
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapsChange {
    /// ワークスペースの数の上限。null で上限なし。項目がなければ変えない。
    #[serde(default, deserialize_with = "present")]
    workspaces: Option<Option<i32>>,
    /// 予算の月ごとの上限。null で上限なし。項目がなければ変えない。
    #[serde(default, deserialize_with = "present")]
    answer_tokens_per_month: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present")]
    assist_tokens_per_month: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present")]
    embedding_tokens_per_month: Option<Option<i64>>,
    /// メディアの容量の合計の上限（バイト）。使っている量より下げてもよい（今あるファイルは消さず、新しいアップロードだけを断る）。
    #[serde(default, deserialize_with = "present")]
    media_bytes: Option<Option<i64>>,
}

/// 項目が「ない」ことと「null」を区別する（ない: None、null: Some(None)）。
#[allow(clippy::option_option)] // CapsChange と同じ理由
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

impl CapsChange {
    /// 予算の上限の項目（決まった文で列を書く。SQL の識別子を組み立てない）。
    #[allow(clippy::option_option)] // CapsChange と同じ理由
    fn budgets(&self) -> [(&'static str, &'static str, Kind, Option<Option<i64>>); 3] {
        [
            (
                "caps.answerTokensPerMonth",
                "UPDATE yomi.organizations SET answer_tokens_per_month = $2
                 WHERE id = $1 AND answer_tokens_per_month IS DISTINCT FROM $2",
                Kind::VisitorAnswers,
                self.answer_tokens_per_month,
            ),
            (
                "caps.assistTokensPerMonth",
                "UPDATE yomi.organizations SET assist_tokens_per_month = $2
                 WHERE id = $1 AND assist_tokens_per_month IS DISTINCT FROM $2",
                Kind::EditorAssist,
                self.assist_tokens_per_month,
            ),
            (
                "caps.embeddingTokensPerMonth",
                "UPDATE yomi.organizations SET embedding_tokens_per_month = $2
                 WHERE id = $1 AND embedding_tokens_per_month IS DISTINCT FROM $2",
                Kind::Embedding,
                self.embedding_tokens_per_month,
            ),
        ]
    }

    pub fn check(&self) -> Result<(), ApiError> {
        if matches!(self.workspaces, Some(Some(n)) if n < 0) {
            return Err(ApiError::bad_request(
                "`caps.workspaces` must be 0 or more, or null for no limit.",
            ));
        }
        if self.media_bytes.flatten().is_some_and(|b| b < 0) {
            return Err(ApiError::bad_request(
                "`caps.mediaBytes` must be 0 or more, or null for no limit.",
            ));
        }
        if self
            .budgets()
            .iter()
            .any(|(_, _, _, v)| v.flatten().is_some_and(|t| t < 0))
        {
            return Err(ApiError::bad_request(
                "The token caps must be 0 or more, or null for no limit.",
            ));
        }
        Ok(())
    }

    /// 書いた項目だけを変える。変えた項目の名前（監査ログの詳細）を返す。
    pub async fn apply(
        &self,
        conn: &mut sqlx::PgConnection,
        organization_id: Uuid,
    ) -> anyhow::Result<Vec<&'static str>> {
        let mut changed = Vec::new();
        if let Some(v) = self.workspaces {
            sqlx::query("UPDATE yomi.organizations SET max_workspaces = $2 WHERE id = $1")
                .bind(organization_id)
                .bind(v)
                .execute(&mut *conn)
                .await?;
            changed.push("caps.workspaces");
        }
        if let Some(v) = self.media_bytes {
            sqlx::query("UPDATE yomi.organizations SET media_bytes = $2 WHERE id = $1")
                .bind(organization_id)
                .bind(v)
                .execute(&mut *conn)
                .await?;
            changed.push("caps.mediaBytes");
        }
        for (field, sql, kind, value) in self.budgets() {
            // 同じ値を送り直しただけなら、印を消さない（知らせ直さない）
            if let Some(v) = value {
                let done = sqlx::query(sql)
                    .bind(organization_id)
                    .bind(v)
                    .execute(&mut *conn)
                    .await?;
                if done.rows_affected() == 1 {
                    organization::resumed(&mut *conn, organization_id, kind).await?;
                    changed.push(field);
                }
            }
        }
        Ok(changed)
    }
}

/// 1つの予算の、今月の使用量と上限。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetUsage {
    tokens: i64,
    /// 月ごとの上限（null は上限なし）。
    cap: Option<i64>,
    exhausted_at: Option<String>,
}

/// 使っているメディアの容量の合計と上限（バイト。月ごとではなく、今の量）。
#[derive(Serialize)]
pub struct MediaUsage {
    bytes: i64,
    /// null は上限なし。
    cap: Option<i64>,
}

/// 組織の今月の使用量（UTC の暦の月）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    /// 月の初日（`YYYY-MM-DD`）。
    month_start: String,
    answer: BudgetUsage,
    assist: BudgetUsage,
    embedding: BudgetUsage,
    /// 訪問者の検索語と質問文の埋め込み（上限は埋め込みと同じ値で、別に数える）。
    visitor_embedding: BudgetUsage,
    media: MediaUsage,
}

/// 月の初日と、回答・支援・埋め込み・メディアの上限。
type UsageRow = (String, Option<i64>, Option<i64>, Option<i64>, Option<i64>);

pub async fn get_usage(
    State(state): State<AppState>,
    AuthSession(current): AuthSession,
    Path(org): Path<String>,
) -> Result<Json<Usage>, ApiError> {
    let org = parse_id(&org)?;
    access::organization_admin(&state.pool, &current, org).await??;
    let row: Option<UsageRow> = sqlx::query_as(
        "SELECT date_trunc('month', now() AT TIME ZONE 'UTC')::date::text,
                answer_tokens_per_month, assist_tokens_per_month, embedding_tokens_per_month, media_bytes
         FROM yomi.organizations WHERE id = $1 AND deleting_at IS NULL",
    )
    .bind(org)
    .fetch_optional(&state.pool)
    .await
    .map_err(anyhow::Error::from)?;
    let (month_start, answer, assist, embedding, media_cap) =
        row.ok_or_else(ApiError::not_found)?;
    let budget = |kind: Kind, cap: Option<i64>| {
        let pool = &state.pool;
        let month_start = month_start.as_str();
        async move {
            let u = organization::usage(pool, org, kind, month_start).await?;
            anyhow::Ok(BudgetUsage {
                tokens: u.tokens,
                cap,
                exhausted_at: u.exhausted_at,
            })
        }
    };
    Ok(Json(Usage {
        month_start: month_start.clone(),
        answer: budget(Kind::VisitorAnswers, answer).await?,
        assist: budget(Kind::EditorAssist, assist).await?,
        embedding: budget(Kind::Embedding, embedding).await?,
        visitor_embedding: budget(Kind::VisitorEmbedding, embedding).await?,
        media: MediaUsage {
            bytes: crate::media::usage::of_organization(&state.pool, org).await?,
            cap: media_cap,
        },
    }))
}
