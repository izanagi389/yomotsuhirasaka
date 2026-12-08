//! 常駐の定期処理を1つのプロセスだけで行う仕組みの結合テスト（本物のPostgreSQL）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::server::*;
use common::with_scratch;
use tokio::sync::oneshot;
use yomi_server::periodic::{self, Task};

#[tokio::test]
async fn only_one_process_runs_a_periodic_task_at_a_time() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let pool = server.pool.clone();
        // 1つ目のプロセスの代わり: ロックを持ったまま、合図を待つ
        let (started_tx, started_rx) = oneshot::channel();
        let (finish_tx, finish_rx) = oneshot::channel::<()>();
        let first = tokio::spawn(async move {
            periodic::exclusively(&pool, Task::Sweeper, async move {
                started_tx.send(()).unwrap();
                finish_rx.await.unwrap();
                "first"
            })
            .await
            .unwrap()
        });
        started_rx.await.unwrap();
        // 同じ処理は、他のプロセスでは行われない
        let skipped = periodic::exclusively(&server.pool, Task::Sweeper, async { "second" })
            .await
            .unwrap();
        assert_eq!(skipped, None);
        // 別の処理は止まらない
        let other = periodic::exclusively(&server.pool, Task::Alerts, async { "alerts" })
            .await
            .unwrap();
        assert_eq!(other, Some("alerts"));
        finish_tx.send(()).unwrap();
        assert_eq!(first.await.unwrap(), Some("first"));
        // 終わればロックは外れ、次の回は他のプロセスでも行える
        let next = periodic::exclusively(&server.pool, Task::Sweeper, async { "next" })
            .await
            .unwrap();
        assert_eq!(next, Some("next"));
    })
    .await;
}
