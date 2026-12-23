//! 質問の埋め込みの作り直し（09-qa-chatbot.md「似た質問のまとめ」の「埋め込みの作り直し」、M5）。
//!
//! - 似た質問をまとめるときに、今のモデルの埋め込みがない質問（予算切れで作れなかった、モデルを変えたなど）の分を作る。
//!   自動では作らない。質問ログの閲覧の権限のある人が、件数とトークン数の見積もりを見て始めたときだけ、ジョブで作る。
//! - 対象は、まとめる対象と同じ範囲（件数の多い順に [`super::groups::MAX_QUESTIONS`] まで）。同じ質問は1回だけ作る。
//! - 「埋め込みの作成」の予算を使う。足りなくなったら止める（自動では再開しない。残りの件数を見て、人が始め直す）。
//! - 送るのは、マスクした質問文だけ（INV-QA-15）。質問を保存した後に、マスクの決まりや「拒否する語」が増えていることがあるので、
//!   送る直前にもう一度マスクし、拒否する語に当てはまる質問は送らない（INV-QA-16。見積もりの件数にも入れない）。
//! - 少しずつ送り、そのたびに質問・設定・接続先を読み直す。消した質問や、質問ログを無効にしたワークスペースの質問は送らない。
//!   途中で埋め込みのモデルが変わったら止める（見積もりと違うモデルでは作らない）。
//! - 1つのジョブが占有の時間（`jobs.lock_seconds`）を超えると、別の取り出し手が同じ質問を送ってしまう。半分の時間が過ぎたら、
//!   残りは次のジョブに回す。

use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::{log, settings};
use crate::budget::{self, Embedded};
use crate::config::LlmConfig;
use crate::http::AppState;
use crate::jobs::{self, Outcome};
use crate::keys::KeyRing;
use crate::llm::{Llm, estimate_tokens};
use crate::search::switch;
use crate::workspace_db::{self, WorkspaceDb};

pub const JOB_KIND: &str = "question_reembedding";
const MAX_ATTEMPTS: i32 = 3;
/// 1回の埋め込みの呼び出しに入れる質問の数。
const INPUTS_PER_CALL: usize = 32;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    workspace_id: Uuid,
}

fn dedupe_key(workspace_id: Uuid) -> String {
    format!("{JOB_KIND}:{workspace_id}")
}

/// 作り直しの状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Idle,
    Running,
    /// 予算が足りずに止まった。
    BudgetExhausted,
    /// 埋め込みの接続先の失敗などで止まった。
    Failed,
}

/// 作り直しの状態と、今の見積もり。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reembedding {
    pub state: State,
    /// 今のモデルの埋め込みがない質問の数。
    pub questions: usize,
    /// 1文字を1トークンとして多めに数える（予算の確保と同じ。Q138）。
    pub estimated_tokens: u64,
    /// 費用の見積もり（モデルの単価があるときだけ）。
    pub estimated_cost: Option<f64>,
}

/// 今使っている埋め込みのモデルと、そのモデルで読んだ質問ログ。
pub async fn load(
    state: &AppState,
    db: &WorkspaceDb,
    ws: Uuid,
) -> Result<(Option<LlmConfig>, log::Stored)> {
    let setup =
        crate::workspace_llm::embedding(&state.pool, &state.keys, &state.config, ws).await?;
    let mut tx = workspace_db::begin(&state.pool, db).await?;
    let model = switch::serving(setup.as_ref().map(|s| &s.llm), &mut tx).await?;
    let stored = log::read(&mut tx, model.as_ref()).await?;
    tx.commit().await?;
    Ok((model, stored))
}

/// 作り直しの状態と見積もり。意味でまとめないとき（埋め込みのモデルがない・設定が「まとめない」）は None。
pub async fn status(
    pool: &PgPool,
    workspace_id: Uuid,
    model: Option<&LlmConfig>,
    stored: &log::Stored,
) -> Result<Option<Reembedding>> {
    let (Some(model), Some(questions)) = (model, stored.without_embedding()) else {
        return Ok(None);
    };
    let running: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.jobs WHERE dedupe_key = $1 AND failed_at IS NULL)",
    )
    .bind(dedupe_key(workspace_id))
    .fetch_one(pool)
    .await?;
    let texts: Vec<String> = questions.iter().map(|q| q.question.clone()).collect();
    let estimated_tokens = estimate_tokens(&texts);
    Ok(Some(Reembedding {
        state: if running {
            State::Running
        } else {
            match stored.reembedding_stopped.as_deref() {
                // 残りがなければ、止まった理由はもう関係ない
                _ if questions.is_empty() => State::Idle,
                None => State::Idle,
                Some("budgetExhausted") => State::BudgetExhausted,
                Some(_) => State::Failed,
            }
        },
        questions: questions.len(),
        estimated_tokens,
        // 費用は目安なので、トークン数を f64 にしたときの丸めは問題にならない
        #[allow(clippy::cast_precision_loss)]
        estimated_cost: model
            .embedding_price_per_million_tokens
            .map(|price| price * estimated_tokens as f64 / 1_000_000.0),
    }))
}

/// 作り直しのジョブを積む。同じワークスペースのジョブが待っている・実行中なら積まずに false。
pub async fn enqueue<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    keys: &KeyRing,
    workspace_id: Uuid,
) -> Result<bool> {
    jobs::enqueue_unless_queued(
        executor,
        keys,
        Some(workspace_id),
        JOB_KIND,
        &serde_json::to_vec(&Job { workspace_id })?,
        MAX_ATTEMPTS,
        &dedupe_key(workspace_id),
    )
    .await
}

/// 止まった理由を記録する（None は、止まっていない）。
async fn set_stopped(pool: &PgPool, db: &WorkspaceDb, reason: Option<&str>) -> Result<()> {
    let mut tx = workspace_db::begin(pool, db).await?;
    sqlx::query("UPDATE question_log_settings SET reembedding_stopped = $1")
        .bind(reason)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// 作り直しを進めた結果。
enum Step {
    Done,
    /// 時間の区切りが来た（残りは次のジョブで）。
    TimeUp,
    OverBudget,
    Failed(&'static str),
}

/// ジョブの本体。
pub async fn run(state: &AppState, payload: &[u8]) -> Result<Outcome> {
    let Ok(job) = serde_json::from_slice::<Job>(payload) else {
        return Ok(Outcome::Fail("invalid_payload"));
    };
    let ws = job.workspace_id;
    let Some(db) = workspace_db::lookup(&state.pool, ws).await? else {
        return Ok(Outcome::Done);
    };
    // 前の結果を消す。ジョブがある間は「実行中」と見せるので、途中で書いた結果が見えるのは、ジョブが終わってから
    set_stopped(&state.pool, &db, None).await?;
    match reembed(state, &db, ws).await {
        Ok(Step::Done) => Ok(Outcome::Done),
        Ok(Step::TimeUp) => {
            continue_later(state, ws).await?;
            Ok(Outcome::Done)
        }
        Ok(Step::OverBudget) => {
            set_stopped(&state.pool, &db, Some("budgetExhausted")).await?;
            Ok(Outcome::Done)
        }
        Ok(Step::Failed(code)) => {
            set_stopped(&state.pool, &db, Some("failed")).await?;
            Ok(Outcome::Retry(code))
        }
        Err(e) => {
            set_stopped(&state.pool, &db, Some("failed")).await?;
            Err(e)
        }
    }
}

/// 残りを次のジョブに回す（今のジョブは取り出し済みなので、同じ `dedupe_key` でも別に積まれる）。
async fn continue_later(state: &AppState, ws: Uuid) -> Result<()> {
    jobs::enqueue_debounced(
        &state.pool,
        &state.keys,
        Some(ws),
        JOB_KIND,
        &serde_json::to_vec(&Job { workspace_id: ws })?,
        MAX_ATTEMPTS,
        &dedupe_key(ws),
        0.0,
    )
    .await
}

async fn reembed(state: &AppState, db: &WorkspaceDb, ws: Uuid) -> Result<Step> {
    let Some(egress) = state.egress.as_ref() else {
        return Ok(Step::Failed("egress_not_available"));
    };
    let time_up = Instant::now() + Duration::from_secs(state.config.jobs.lock_seconds.into()) / 2;
    let (first, stored) = load(state, db, ws).await?;
    let ids: Vec<String> = stored
        .without_embedding()
        .unwrap_or_default()
        .into_iter()
        .map(|q| q.id.clone())
        .collect();
    for (n, batch) in ids.chunks(INPUTS_PER_CALL).enumerate() {
        // 必ず1回分は進める
        if n > 0 && Instant::now() >= time_up {
            return Ok(Step::TimeUp);
        }
        let setup =
            crate::workspace_llm::embedding(&state.pool, &state.keys, &state.config, ws).await?;
        let mut tx = workspace_db::begin(&state.pool, db).await?;
        let model = switch::serving(setup.as_ref().map(|s| &s.llm), &mut tx).await?;
        let Some(model) = model.filter(|m| first.as_ref().is_some_and(|f| same_model(f, m))) else {
            return Ok(Step::Failed("embedding_model_changed"));
        };
        let (keys, texts) = sendable(&mut tx, batch, &model).await?;
        tx.commit().await?;
        if texts.is_empty() {
            continue;
        }
        let llm = Llm::new(egress.clone(), model);
        let vectors = match budget::embed(&state.pool, &state.config, &llm, ws, &texts).await? {
            Embedded::Done(e) => e.vectors,
            Embedded::OverBudget => return Ok(Step::OverBudget),
            Embedded::Failed(e) => return Ok(Step::Failed(e.code())),
        };
        for (key, vector) in keys.iter().zip(&vectors) {
            save(&state.pool, db, key, vector, llm.config()).await?;
        }
    }
    Ok(Step::Done)
}

fn same_model(a: &LlmConfig, b: &LlmConfig) -> bool {
    a.embedding_model == b.embedding_model && a.embedding_dimensions == b.embedding_dimensions
}

/// 質問のうち、今も残っていて、埋め込みがまだなく、送ってよいものの（キー、いちばん新しい文をマスクし直したもの）。
async fn sendable(
    conn: &mut PgConnection,
    ids: &[String],
    model: &LlmConfig,
) -> Result<(Vec<String>, Vec<String>)> {
    let refusal = settings::refusal(conn).await?;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (q.key) q.key, q.question FROM question_log q, question_log_settings s
         WHERE q.key = ANY($1) AND s.enabled AND s.group_similarity IS NOT NULL
           AND q.asked_at > now() - make_interval(days => s.retention_days)
           AND NOT EXISTS (
             SELECT 1 FROM question_log x
             WHERE x.key = q.key AND x.embedding_model = $2 AND x.embedding_dimensions = $3
               AND x.asked_at > now() - make_interval(days => s.retention_days))
         ORDER BY q.key, q.asked_at DESC",
    )
    .bind(ids)
    .bind(&model.embedding_model)
    .bind(i32::try_from(model.embedding_dimensions)?)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|(_, question)| !refusal.refuses(question))
        .map(|(key, question)| (key, crate::mask::mask(&question)))
        .unzip())
}

/// 質問のいちばん新しい行に埋め込みを持たせ、前の行の埋め込みは外す（`log` の `insert` と同じ持ち方）。
/// 待っている間に消えた質問には、何もしない。質問ごとに確定する（多くの質問の行を締めたままにすると、質問の削除や
/// 質問ログを無効にする操作と、互いに待ち合うことがある）。
async fn save(
    pool: &PgPool,
    db: &WorkspaceDb,
    key: &str,
    vector: &[f32],
    model: &LlmConfig,
) -> Result<()> {
    let mut tx = workspace_db::begin(pool, db).await?;
    sqlx::query(
        "WITH latest AS (SELECT id FROM question_log WHERE key = $1 ORDER BY asked_at DESC LIMIT 1)
         UPDATE question_log q
         SET embedding = CASE WHEN q.id = l.id THEN $2 END,
             embedding_model = CASE WHEN q.id = l.id THEN $3 END,
             embedding_dimensions = CASE WHEN q.id = l.id THEN $4 END
         FROM latest l
         WHERE q.key = $1 AND (q.id = l.id OR q.embedding IS NOT NULL)",
    )
    .bind(key)
    .bind(vector)
    .bind(&model.embedding_model)
    .bind(i32::try_from(model.embedding_dimensions)?)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}
