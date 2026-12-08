//! メトリクス（Prometheus の形式。01-architecture.md「実行構成」、13-security.md「メトリクス」、Q5、Q6）。
//!
//! - 設定の `[metrics] listen` を指定したときだけ、その管理用のポートから `/metrics` で返す。配信APIと管理APIのポートからは
//!   返さない（INV-MET-01）。認証はしないので、外に開かないポートで待ち受ける（公式の Docker Compose はポートを開けない）。
//! - 記事の本文、質問文、秘密の値、利用者のメールアドレス、URLのパスは、ラベルにも値にも入れない（原則7）。ラベルは
//!   ここで決めた種類の名前と、ワークスペースID（予算とジョブの滞留だけ）に限る。
//! - プロセスの中で数えるもの（リクエスト、外部への送信の失敗、画像の変換を断った数）は、プロセスごとの値になる。
//!   DBから読むもの（ジョブ、予算、接続）は、読むたびに今の値にする。ジョブと予算はインスタンス全体の値なので、
//!   複数のプロセスから集めたときは合計せずに1つを使う。

use std::cell::Cell;
use std::sync::LazyLock;
use std::time::Instant;

use anyhow::{Context as _, Result};
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use prometheus_client::encoding::{EncodeLabelSet, EncodeLabelValue};
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::metrics::histogram::{Histogram, exponential_buckets};
use prometheus_client::registry::Registry;
use sqlx::PgPool;

/// メトリクスを返すパス（管理用のポート）。
pub const PATH: &str = "/metrics";

/// リクエストの種類（パスはラベルにしない）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, EncodeLabelValue)]
pub enum Api {
    Delivery,
    Answer,
    Admin,
    Media,
    Other,
}

impl Api {
    /// パスから種類を決める。回答は配信APIの中で `mark_answer` が決める。
    fn of_path(path: &str) -> Self {
        if path.starts_with("/ws/") {
            Self::Delivery
        } else if path.starts_with("/api/admin/") || path == "/api/admin" {
            Self::Admin
        } else if path.starts_with("/media/") {
            Self::Media
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, EncodeLabelSet)]
struct RequestLabels {
    api: Api,
    /// 状態コードの百の位（"2xx" など）。
    status: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, EncodeLabelSet)]
struct ApiLabels {
    api: Api,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, EncodeLabelSet)]
struct ReasonLabels {
    reason: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, EncodeLabelSet)]
struct JobLabels {
    kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, EncodeLabelSet)]
struct JobBacklogLabels {
    kind: String,
    /// インスタンス全体のジョブは空。
    workspace_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, EncodeLabelSet)]
struct BudgetLabels {
    workspace_id: String,
    kind: String,
    direction: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, EncodeLabelSet)]
struct PoolLabels {
    state: &'static str,
}

/// リクエストの時間の区切り（5ミリ秒から約80秒まで）。
fn duration_histogram() -> Histogram {
    Histogram::new(exponential_buckets(0.005, 2.0, 15))
}

struct Metrics {
    registry: Registry,
    requests: Family<RequestLabels, Counter>,
    request_seconds: Family<ApiLabels, Histogram, fn() -> Histogram>,
    rate_limited: Family<ApiLabels, Counter>,
    egress_failures: Family<ReasonLabels, Counter>,
    transform_refusals: Counter,
    jobs_pending: Family<JobBacklogLabels, Gauge>,
    jobs_failed: Family<JobLabels, Gauge>,
    budget_tokens: Family<BudgetLabels, Gauge>,
    db_connections: Family<PoolLabels, Gauge>,
}

static METRICS: LazyLock<Metrics> = LazyLock::new(|| {
    let mut registry = Registry::with_prefix("yomi");
    let m = Metrics {
        registry: Registry::default(),
        requests: Family::default(),
        request_seconds: Family::new_with_constructor(duration_histogram),
        rate_limited: Family::default(),
        egress_failures: Family::default(),
        transform_refusals: Counter::default(),
        jobs_pending: Family::default(),
        jobs_failed: Family::default(),
        budget_tokens: Family::default(),
        db_connections: Family::default(),
    };
    registry.register(
        "http_requests",
        "Requests by API kind and status class",
        m.requests.clone(),
    );
    registry.register(
        "http_request_duration_seconds",
        "Time to produce the response headers, by API kind",
        m.request_seconds.clone(),
    );
    registry.register(
        "rate_limited_requests",
        "Requests refused by a rate limit (429), by API kind",
        m.rate_limited.clone(),
    );
    registry.register(
        "egress_failures",
        "Outbound HTTP requests that failed, by reason",
        m.egress_failures.clone(),
    );
    registry.register(
        "image_transform_refusals",
        "Image transformations refused because too many were running",
        m.transform_refusals.clone(),
    );
    registry.register(
        "jobs_pending",
        "Jobs not yet finished, waiting or running (instance-wide), by kind and workspace",
        m.jobs_pending.clone(),
    );
    registry.register(
        "jobs_failed",
        "Jobs that failed for good and are kept (instance-wide), by kind",
        m.jobs_failed.clone(),
    );
    registry.register(
        "budget_used_tokens",
        "Tokens used this UTC month (instance-wide), by workspace, budget and direction",
        m.budget_tokens.clone(),
    );
    registry.register(
        "db_pool_connections",
        "Database connections of this process, by state",
        m.db_connections.clone(),
    );
    Metrics { registry, ..m }
});

tokio::task_local! {
    /// 処理中のリクエストの種類（`track_requests` が置き、配信APIが回答なら書き換える）。
    static CURRENT_API: Cell<Api>;
}

/// 処理中のリクエストを、回答のリクエストとして数える（配信APIの回答のフィールドを選ぶ文）。
pub fn mark_answer() {
    let _ = CURRENT_API.try_with(|api| api.set(Api::Answer));
}

/// 外部への送信の失敗を数える。
pub fn egress_failed(reason: &'static str) {
    METRICS
        .egress_failures
        .get_or_create(&ReasonLabels { reason })
        .inc();
}

/// 画像の変換を、混んでいて断ったことを数える。
pub fn transform_refused() {
    METRICS.transform_refusals.inc();
}

/// リクエストの数と時間を数える（公開するポートのすべてのリクエスト）。
pub async fn track_requests(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let started = Instant::now();
    let api = Cell::new(Api::of_path(req.uri().path()));
    let (res, api) = CURRENT_API
        .scope(api, async {
            let res = next.run(req).await;
            (res, CURRENT_API.with(Cell::get))
        })
        .await;
    let status = res.status();
    METRICS
        .requests
        .get_or_create(&RequestLabels {
            api,
            status: status_class(status),
        })
        .inc();
    METRICS
        .request_seconds
        .get_or_create(&ApiLabels { api })
        .observe(started.elapsed().as_secs_f64());
    if status == StatusCode::TOO_MANY_REQUESTS {
        METRICS.rate_limited.get_or_create(&ApiLabels { api }).inc();
    }
    res
}

fn status_class(status: StatusCode) -> &'static str {
    match status.as_u16() {
        100..=199 => "1xx",
        200..=299 => "2xx",
        300..=399 => "3xx",
        400..=499 => "4xx",
        _ => "5xx",
    }
}

/// 管理用のポートの応答（`/metrics` だけ）。
pub fn router(pool: PgPool) -> axum::Router {
    axum::Router::new()
        .route(PATH, axum::routing::get(scrape))
        .with_state(pool)
}

async fn scrape(State(pool): State<PgPool>) -> Response {
    let text = match render(&pool).await {
        Ok(text) => text,
        Err(e) => {
            tracing::error!("metrics: cannot encode: {e:#}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let mut res = text.into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/openmetrics-text; version=1.0.0; charset=utf-8"),
    );
    res
}

/// メトリクスをテキストの形式にする。DBに届かなくても、プロセスの中で数えたものは返す。
pub async fn render(pool: &PgPool) -> Result<String> {
    if let Err(e) = refresh_from_db(pool).await {
        tracing::error!("metrics: cannot read from the database: {e:#}");
    }
    let mut text = String::new();
    prometheus_client::encoding::text::encode(&mut text, &METRICS.registry)
        .context("encode metrics")?;
    Ok(text)
}

/// DBから読むものを、今の値にする。
async fn refresh_from_db(pool: &PgPool) -> Result<()> {
    let m = &*METRICS;
    let idle = u32::try_from(pool.num_idle()).unwrap_or(u32::MAX);
    m.db_connections
        .get_or_create(&PoolLabels { state: "idle" })
        .set(i64::from(idle));
    m.db_connections
        .get_or_create(&PoolLabels { state: "in_use" })
        .set(i64::from(pool.size().saturating_sub(idle)));

    let pending: Vec<(String, Option<uuid::Uuid>, i64)> = sqlx::query_as(
        "SELECT kind, workspace_id, count(*) FROM yomi.jobs
         WHERE failed_at IS NULL GROUP BY kind, workspace_id",
    )
    .fetch_all(pool)
    .await
    .context("count pending jobs")?;
    let failed: Vec<(String, i64)> = sqlx::query_as(
        "SELECT kind, count(*) FROM yomi.jobs WHERE failed_at IS NOT NULL GROUP BY kind",
    )
    .fetch_all(pool)
    .await
    .context("count failed jobs")?;
    let budget: Vec<(uuid::Uuid, String, String, i64)> = sqlx::query_as(
        "SELECT workspace_id, kind, direction, tokens FROM yomi.budget_usage
         WHERE period = 'month' AND period_start = date_trunc('month', now() AT TIME ZONE 'UTC')::date",
    )
    .fetch_all(pool)
    .await
    .context("read budget usage")?;

    // 消えたもの（実行し終えたジョブ、削除したワークスペース）が残らないよう、作り直す
    m.jobs_pending.clear();
    for (kind, workspace, n) in pending {
        let workspace_id = workspace.map(|w| w.to_string()).unwrap_or_default();
        m.jobs_pending
            .get_or_create(&JobBacklogLabels { kind, workspace_id })
            .set(n);
    }
    m.jobs_failed.clear();
    for (kind, n) in failed {
        m.jobs_failed.get_or_create(&JobLabels { kind }).set(n);
    }
    m.budget_tokens.clear();
    for (workspace, kind, direction, tokens) in budget {
        m.budget_tokens
            .get_or_create(&BudgetLabels {
                workspace_id: workspace.to_string(),
                kind,
                direction,
            })
            .set(tokens);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_kind_comes_from_the_path_prefix() {
        assert_eq!(Api::of_path("/ws/abc/graphql"), Api::Delivery);
        assert_eq!(Api::of_path("/api/admin/me"), Api::Admin);
        assert_eq!(Api::of_path("/media/abc/x.png"), Api::Media);
        assert_eq!(Api::of_path("/admin/"), Api::Other);
        assert_eq!(Api::of_path("/healthz"), Api::Other);
        // 似た名前のパスを取り違えない
        assert_eq!(Api::of_path("/api/administrator"), Api::Other);
    }

    #[test]
    fn status_classes() {
        assert_eq!(status_class(StatusCode::OK), "2xx");
        assert_eq!(status_class(StatusCode::TOO_MANY_REQUESTS), "4xx");
        assert_eq!(status_class(StatusCode::SERVICE_UNAVAILABLE), "5xx");
    }
}
