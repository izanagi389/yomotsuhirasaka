//! 公開中の記事の検索の、1回分の流れ（接続先の設定 → 検索語の埋め込み → 検索）。
//! 配信APIの `search` と、MCP の `search_entries` が同じものを使う（見せてよいかの照合と予算の扱いを、2か所に書かない）。

use anyhow::Result;
use sqlx::{Postgres, Transaction};

use super::query::{self, Mode, Outcome, Request, Services};
use crate::http::AppState;
use crate::workspace_db::{self, WorkspaceDb};

/// 検索する。DBの接続を持たずに呼ぶ（埋め込みは別の接続と外部の応答を待つため）。
/// 検索に使ったトランザクションも返す（同じ状態で、続けて記事を読むため）。検索が失敗しても使える。
pub async fn search(
    app: &AppState,
    db: &WorkspaceDb,
    req: &Request<'_>,
) -> Result<(Transaction<'static, Postgres>, Result<Outcome>)> {
    let setup =
        crate::workspace_llm::embedding(&app.pool, &app.keys, &app.config, req.workspace_id)
            .await?;
    let services = Services {
        pool: &app.pool,
        config: &app.config,
        embedding: setup.as_ref().map(|s| &s.llm),
        egress: app.egress.as_ref(),
        cache: &app.search_cache,
        query_budget: crate::budget::Kind::VisitorEmbedding,
    };
    let mut tx = workspace_db::begin_owned(&app.pool, db).await?;
    let mut embedding = Ok(None);
    if req.mode != Mode::Keyword && req.first > 0 {
        let masked = query::masked_query(req.text);
        (tx, embedding) =
            query::query_embedding(&services, db, tx, req.workspace_id, &masked).await?;
    }
    let result = match embedding {
        Ok(embedding) => query::search(&services, &mut tx, req, embedding.map(|e| e.vector)).await,
        Err(e) => Err(e),
    };
    Ok((tx, result))
}
