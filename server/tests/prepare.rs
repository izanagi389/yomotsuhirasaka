//! 起動時のDBの準備の結合テスト（本物のPostgreSQLを使う）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する（使い捨てのDBを作って消す）。

mod common;

use common::server::config;
use common::with_scratch;
use yomi_server::{db, migrate, prepare};

/// 同時に起動するプロセスの数。
const PROCESSES: usize = 4;

/// 同じDBを使う複数のプロセスが同時に起動しても、どれも準備に失敗せず、移行は1回だけ適用される。
#[tokio::test]
async fn processes_started_together_all_prepare_the_database() {
    with_scratch(|app, migration| async move {
        let cfg = config(&app, &migration);
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..PROCESSES {
            let cfg = cfg.clone();
            tasks.spawn(async move {
                // プロセスごとに別のプールを持つ
                let migration = db::migration_pool(&cfg.migration_database).await.unwrap();
                let app = db::app_pool(&cfg.database).await.unwrap();
                let app_role = db::current_role(&app).await.unwrap();
                prepare::database(&migration, &app_role, &cfg).await
            });
        }
        let mut applied: Vec<Vec<i32>> = Vec::new();
        while let Some(joined) = tasks.join_next().await {
            applied.push(
                joined
                    .unwrap()
                    .expect("every process prepares the database"),
            );
        }
        applied.sort();
        let all: Vec<i32> = migrate::MIGRATIONS.iter().map(|m| m.0).collect();
        let mut expected = vec![Vec::new(); PROCESSES - 1];
        expected.push(all);
        assert_eq!(applied, expected, "only one process applies the migrations");
    })
    .await;
}
