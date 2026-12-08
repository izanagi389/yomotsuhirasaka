//! メトリクスの結合テスト（本物のPostgreSQL）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::server::*;
use common::with_scratch;
use yomi_server::{jobs, metrics};

#[tokio::test]
async fn jobs_and_connections_are_read_from_the_database() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        // 実行できない種類のジョブ（取り出し手が先に取れば、失敗として残る）
        jobs::enqueue(
            &server.pool,
            &server.state.keys,
            None,
            "metrics_test",
            b"x",
            1,
        )
        .await
        .unwrap();
        let text = metrics::render(&server.pool).await.unwrap();
        // ジョブ・予算・接続を読む問い合わせが、すべて通っている（どれかが失敗すると、ジョブの値も入らない）
        let job_line = text.lines().find(|l| {
            (l.starts_with("yomi_jobs_pending{") || l.starts_with("yomi_jobs_failed{"))
                && l.contains("kind=\"metrics_test\"")
        });
        assert!(job_line.is_some_and(|l| l.ends_with(" 1")), "{text}");
        assert!(
            text.contains("yomi_db_pool_connections{state=\"in_use\"}"),
            "{text}"
        );
        // OpenMetrics の形式で終わる
        assert!(text.ends_with("# EOF\n"), "{text}");
    })
    .await;
}
