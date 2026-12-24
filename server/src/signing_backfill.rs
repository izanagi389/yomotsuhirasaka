//! この機能より前に公開した版への署名（06-corrections-and-freshness.md「改ざんの検知」の「この機能より前に公開した版」）。
//!
//! - 移行の後で、裏の処理が、公開中の版のうちまだ署名のないものに順に署名する。古い版（公開中でないもの）には署名しない。
//! - テンプレートの切り替えで値が変わり、署名を消した公開中の版にも、同じように署名し直す（`schema::switch`）。
//! - 署名した日時（`signedAt`）は今の日時なので、公開の後に署名したことがわかる。公開日時と公開URLは、版に記録した値を使う
//!   （公開のときの署名と同じ）。
//! - 公開と同じく、使っている鍵に共有のロックを掛けて署名する（鍵の入れ替えと重ならない）。
//! - 複数のプロセスで動かしても、1つのプロセスだけが行う（`periodic`）。新しく公開する版は公開のときに署名するので、
//!   署名のない版がなくなったら、そのプロセスでは止める。

use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::http::AppState;
use crate::keys::KeyRing;
use crate::periodic::{self, Task};
use crate::signing::{self, Version};
use crate::workspace_db;

/// 署名のない版が残っている（または失敗した）ときの、確かめる間隔。
const BUSY_INTERVAL: Duration = Duration::from_secs(60);
/// すべて署名し終えた後の、確かめる間隔。古いバイナリのプロセスが残っている間（順に入れ替えるとき）は、
/// 署名のない版が公開されうるので、止めずに間隔を空けて確かめ続ける。
const IDLE_INTERVAL: Duration = Duration::from_hours(1);
/// 1つのトランザクションで署名する版の数。
const BATCH: i64 = 100;

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;

/// 1回の結果。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Outcome {
    /// 署名した版の数。
    pub signed: usize,
    /// 失敗したワークスペースの数（次の回でやり直す）。
    pub failed: usize,
}

/// 署名のない公開版に署名する常駐の処理。
pub fn spawn(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let done = periodic::exclusively(
                &state.pool,
                Task::SigningBackfill,
                run_once(&state.pool, &state.keys),
            )
            .await;
            let next = match done {
                Ok(Some(Ok(Outcome {
                    signed: 0,
                    failed: 0,
                }))) => IDLE_INTERVAL,
                Ok(Some(Ok(outcome))) => {
                    if outcome.signed > 0 {
                        tracing::info!("signed {} published versions", outcome.signed);
                    }
                    BUSY_INTERVAL
                }
                // ほかのプロセスが行っている
                Ok(None) => BUSY_INTERVAL,
                Ok(Some(Err(e))) | Err(e) => {
                    tracing::error!("signing published versions: {e:#}");
                    BUSY_INTERVAL
                }
            };
            tokio::time::sleep(next).await;
        }
    })
}

/// すべてのワークスペースで、署名のない公開版に署名する。1つのワークスペースの失敗で、ほかのワークスペースを止めない。
pub async fn run_once(pool: &PgPool, keys: &KeyRing) -> Result<Outcome> {
    let workspaces: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM yomi.workspaces ORDER BY created_at")
            .fetch_all(pool)
            .await?;
    let mut outcome = Outcome::default();
    for ws in workspaces {
        match run_workspace(pool, keys, ws).await {
            Ok(n) => outcome.signed += n,
            Err(e) => {
                tracing::error!(workspace = %ws, "signing published versions: {e:#}");
                outcome.failed += 1;
            }
        }
    }
    Ok(outcome)
}

/// 1つのワークスペースの署名のない公開版に、[`BATCH`] 件ずつトランザクションを分けて署名する。
async fn run_workspace(pool: &PgPool, keys: &KeyRing, ws: Uuid) -> Result<usize> {
    let Some(db) = workspace_db::lookup(pool, ws).await? else {
        return Ok(0);
    };
    let mut signed = 0;
    loop {
        let n = sign_batch(pool, keys, ws, &db).await?;
        signed += n;
        if n < usize::try_from(BATCH)? {
            return Ok(signed);
        }
    }
}

/// 署名する版（ID、記事、ロケール、番号、公開URL、公開日時、フィールド）。
type Unsigned = (Uuid, Uuid, String, i32, String, String, String);

async fn sign_batch(
    pool: &PgPool,
    keys: &KeyRing,
    ws: Uuid,
    db: &workspace_db::WorkspaceDb,
) -> Result<usize> {
    // 署名のない公開版がなければ、鍵を作らずに終える
    let mut tx = workspace_db::begin(pool, db).await?;
    let any: bool = sqlx::query_scalar(unsigned_query("SELECT EXISTS (SELECT 1", ")"))
        .fetch_one(&mut *tx)
        .await?;
    tx.rollback().await?;
    if !any {
        return Ok(0);
    }
    signing::ensure(pool, keys, ws).await?;
    let mut tx = workspace_db::begin(pool, db).await?;
    let signer = signing::locked(&mut tx, db, keys, ws).await?;
    let signed_at: String = sqlx::query_scalar(crate::sql!(
        "SELECT to_char(now() AT TIME ZONE 'UTC', {RFC3339})"
    ))
    .fetch_one(&mut *tx)
    .await?;
    let rows: Vec<Unsigned> = sqlx::query_as(unsigned_query(
        &format!(
            "SELECT v.id, e.id, e.locale, v.number, COALESCE(v.url, ''),
                    to_char(v.published_at AT TIME ZONE 'UTC', {RFC3339}), v.fields::text"
        ),
        &format!("ORDER BY v.id LIMIT {BATCH} FOR UPDATE OF v"),
    ))
    .fetch_all(&mut *tx)
    .await?;
    let mut signed = 0;
    for (version_id, entry_id, locale, number, url, published_at, fields) in &rows {
        // 選ぶ文でオブジェクトに絞っている
        let Value::Object(fields) = serde_json::from_str::<Value>(fields)? else {
            bail!("the fields of version {version_id} are not an object");
        };
        let signature = signer.sign(&Version {
            entry_id: *entry_id,
            locale,
            number: *number,
            url,
            published_at,
            signed_at: &signed_at,
            fields: &fields,
        })?;
        let updated = sqlx::query(
            "UPDATE versions SET signing_key_id = $2, signature = $3, signed_content = $4
             WHERE id = $1 AND signature IS NULL",
        )
        .bind(version_id)
        .bind(signature.key_id)
        .bind(&signature.value)
        .bind(&signature.content)
        .execute(&mut *tx)
        .await?;
        signed += usize::try_from(updated.rows_affected())?;
    }
    tx.commit().await?;
    Ok(signed)
}

/// 署名のない公開中の版を選ぶ文（`head` と `tail` で前後を付ける。呼ぶ側の定数だけを渡す）。
/// 削除した記事と、本文を抹消した版（fields が NULL）は対象にしない。
fn unsigned_query(head: &str, tail: &str) -> sqlx::AssertSqlSafe<String> {
    crate::sql!(
        "{head} FROM entries e JOIN versions v ON v.id = e.published_version_id
         WHERE e.deleted_at IS NULL AND jsonb_typeof(v.fields) = 'object' AND v.signature IS NULL {tail}"
    )
}
