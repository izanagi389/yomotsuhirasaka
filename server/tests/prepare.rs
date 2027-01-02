//! 起動時のDBの準備の結合テスト（本物のPostgreSQLを使う）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する（使い捨てのDBを作って消す）。

mod common;

use std::time::Duration;

use common::server::config;
use common::with_scratch;
use yomi_server::http::error::ApiError;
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

/// テーブルを使っている処理があるとき、移行の接続は待ち続けずに諦める（待つ間、後から来た問い合わせも止まるため）。
/// 準備やデプロイの順番待ちは、それより長くても順番が来るまで待つ。
#[tokio::test]
async fn migrations_give_up_on_busy_tables_but_wait_for_their_turn() {
    const KEY: i64 = 42;
    with_scratch(|app, migration| async move {
        let cfg = config(&app, &migration);
        let app = db::app_pool(&cfg.database).await.unwrap();
        let migration = db::migration_pool(&cfg.migration_database).await.unwrap();
        let app_role = db::current_role(&app).await.unwrap();
        prepare::database(&migration, &app_role, &cfg)
            .await
            .unwrap();

        let busy_table = async {
            let mut reader = app.begin().await.unwrap();
            sqlx::query("SELECT count(*) FROM yomi.workspaces")
                .execute(&mut *reader)
                .await
                .unwrap();
            let refused =
                sqlx::query("ALTER TABLE yomi.workspaces ADD COLUMN scratch_column integer")
                    .execute(&migration)
                    .await
                    .expect_err("the table is in use");
            let refused = anyhow::Error::from(refused);
            assert!(db::is_lock_timeout(&refused), "{refused:#}");
            assert_eq!(ApiError::from(refused).code, "database_busy");
            reader.rollback().await.unwrap();
        };
        let turn = async {
            let first = db::migration_pool(&cfg.migration_database).await.unwrap();
            let second = db::migration_pool(&cfg.migration_database).await.unwrap();
            let mut holder = first.acquire().await.unwrap();
            db::wait_for_advisory_lock(&mut holder, KEY).await.unwrap();
            let release = async {
                tokio::time::sleep(Duration::from_secs(12)).await;
                holder.close().await.unwrap();
            };
            let wait = async {
                let mut waiter = second.acquire().await.unwrap();
                db::wait_for_advisory_lock(&mut waiter, KEY).await.unwrap();
                // 順番が来た後は、上限が元に戻っている
                let limit: String = sqlx::query_scalar("SHOW lock_timeout")
                    .fetch_one(&mut *waiter)
                    .await
                    .unwrap();
                assert_eq!(limit, "10s");
            };
            tokio::join!(release, wait);
        };
        tokio::join!(busy_table, turn);
    })
    .await;
}
