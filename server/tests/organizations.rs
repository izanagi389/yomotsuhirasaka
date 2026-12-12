//! 組織のデータの持ち方の結合テスト（本物のPostgreSQLを使う）。
//!
//! 確かめるのは移行（0045）とDBの制約と、組織の部品の振る舞い。組織の約束そのもの（INV-ORG-*）は
//! tests/invariants/ が外から確かめる。

mod common;

use common::with_scratch;
use sqlx::PgPool;
use uuid::Uuid;
use yomi_server::{db, migrate, organizations};

/// 組織を入れる前の最後の移行の版。
const BEFORE_ORGANIZATIONS: i32 = 44;

/// 版 `upto` までの移行を、`migrate::run` と同じく1つずつ記録しながら適用する（組織を入れる前のDBを作る）。
async fn migrate_upto(migration: &PgPool, upto: i32) {
    sqlx::raw_sql(
        "CREATE SCHEMA IF NOT EXISTS yomi;
         CREATE TABLE IF NOT EXISTS yomi.schema_migrations (version integer PRIMARY KEY, name text NOT NULL, applied_at timestamptz NOT NULL DEFAULT now())",
    )
    .execute(migration)
    .await
    .unwrap();
    for &(version, name, sql) in migrate::MIGRATIONS.iter().filter(|m| m.0 <= upto) {
        sqlx::raw_sql(sql).execute(migration).await.unwrap();
        sqlx::query("INSERT INTO yomi.schema_migrations (version, name) VALUES ($1, $2)")
            .bind(version)
            .bind(name)
            .execute(migration)
            .await
            .unwrap();
    }
}

async fn insert_user(pool: &PgPool, email: &str, server_admin: bool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO yomi.users (id, email, is_server_admin, created_at) VALUES ($1, $2, $3, now() + interval '1 second' * (SELECT count(*) FROM yomi.users))",
    )
    .bind(id)
    .bind(email)
    .bind(server_admin)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// スキーマを作らずに、ワークスペースの行だけを作る（共通のテーブルの制約を確かめるため）。
async fn insert_workspace_row(pool: &PgPool, organization: Option<Uuid>) -> Uuid {
    let id = Uuid::new_v4();
    let names = yomi_server::workspace_db::WorkspaceDb::names_for(id);
    let (columns, values) = if organization.is_some() {
        (
            "id, name, template, db_schema, db_role, organization_id",
            "$1, 'w', 'blog', $2, $3, $4",
        )
    } else {
        (
            "id, name, template, db_schema, db_role",
            "$1, 'w', 'blog', $2, $3",
        )
    };
    let sql = format!("INSERT INTO yomi.workspaces ({columns}) VALUES ({values})");
    let mut q = sqlx::query(db::trusted(sql))
        .bind(id)
        .bind(names.schema.as_str())
        .bind(names.role.as_str());
    if let Some(o) = organization {
        q = q.bind(o);
    }
    q.execute(pool).await.unwrap();
    id
}

async fn org_members(pool: &PgPool, organization: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT user_id FROM yomi.organization_members WHERE organization_id = $1 ORDER BY user_id",
    )
    .bind(organization)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn org_admins(pool: &PgPool, organization: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT user_id FROM yomi.organization_admins WHERE organization_id = $1 ORDER BY user_id",
    )
    .bind(organization)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn upgrade_puts_existing_workspaces_and_members_into_the_default_organization() {
    with_scratch(|_app, migration_cfg| async move {
        let migration = db::migration_pool(&migration_cfg).await.unwrap();
        migrate_upto(&migration, BEFORE_ORGANIZATIONS).await;
        let first_admin = insert_user(&migration, "first@example.com", true).await;
        let later_admin = insert_user(&migration, "later@example.com", true).await;
        let member = insert_user(&migration, "member@example.com", false).await;
        let outsider = insert_user(&migration, "outsider@example.com", false).await;
        let ws = insert_workspace_row(&migration, None).await;
        sqlx::query(
            "INSERT INTO yomi.memberships (workspace_id, user_id, role) VALUES ($1, $2, 'editor')",
        )
        .bind(ws)
        .bind(member)
        .execute(&migration)
        .await
        .unwrap();

        assert_eq!(
            migrate::run(&migration).await.unwrap(),
            migrate::MIGRATIONS
                .iter()
                .map(|m| m.0)
                .filter(|&v| v > BEFORE_ORGANIZATIONS)
                .collect::<Vec<_>>()
        );

        let default = organizations::default_id(&migration).await.unwrap();
        let ws_org: Uuid =
            sqlx::query_scalar("SELECT organization_id FROM yomi.workspaces WHERE id = $1")
                .bind(ws)
                .fetch_one(&migration)
                .await
                .unwrap();
        assert_eq!(ws_org, default);
        // 所属者と最初のサーバー管理者だけが既定の組織に入り、管理者は最初のサーバー管理者だけ
        let mut expected = vec![first_admin, member];
        expected.sort();
        assert_eq!(org_members(&migration, default).await, expected);
        assert_eq!(org_admins(&migration, default).await, vec![first_admin]);
        assert!(
            !org_members(&migration, default)
                .await
                .contains(&later_admin)
        );
        assert!(!org_members(&migration, default).await.contains(&outsider));
        migration.close().await;
    })
    .await;
}

#[tokio::test]
async fn workspace_membership_requires_organization_membership() {
    with_scratch(|_app, migration_cfg| async move {
        let migration = db::migration_pool(&migration_cfg).await.unwrap();
        migrate::run(&migration).await.unwrap();
        let default = organizations::default_id(&migration).await.unwrap();
        let other = Uuid::new_v4();
        sqlx::query("INSERT INTO yomi.organizations (id, slug, name) VALUES ($1, 'other', 'Other')")
            .bind(other)
            .execute(&migration)
            .await
            .unwrap();
        let user = insert_user(&migration, "u@example.com", false).await;
        let ws = insert_workspace_row(&migration, Some(default)).await;
        let insert = |organization: Uuid| {
            sqlx::query(
                "INSERT INTO yomi.memberships (workspace_id, organization_id, user_id, role) VALUES ($1, $2, $3, 'viewer')",
            )
            .bind(ws)
            .bind(organization)
            .bind(user)
        };

        // 組織に所属していなければ、ワークスペースに所属させられない
        assert!(insert(default).execute(&migration).await.is_err());
        // ほかの組織の所属を使っても、ワークスペースの組織と違えば入らない
        organizations::add_member(&migration, other, user).await.unwrap();
        assert!(insert(other).execute(&migration).await.is_err());
        organizations::add_member(&migration, default, user).await.unwrap();
        insert(default).execute(&migration).await.unwrap();

        // 組織から外すと、その組織のワークスペースの所属も外れる（Q16）
        sqlx::query("DELETE FROM yomi.organization_members WHERE organization_id = $1 AND user_id = $2")
            .bind(default)
            .bind(user)
            .execute(&migration)
            .await
            .unwrap();
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.memberships WHERE user_id = $1")
            .bind(user)
            .fetch_one(&migration)
            .await
            .unwrap();
        assert_eq!(left, 0);

        // 組織の管理者は、その組織の所属者でなければならない
        let admin_insert = sqlx::query(
            "INSERT INTO yomi.organization_admins (organization_id, user_id) VALUES ($1, $2)",
        )
        .bind(default)
        .bind(user)
        .execute(&migration)
        .await;
        assert!(admin_insert.is_err());

        // ワークスペースが残っている組織は消せない（組織の削除は、ワークスペースを消してから。Q15）
        assert!(
            sqlx::query("DELETE FROM yomi.organizations WHERE id = $1")
                .bind(default)
                .execute(&migration)
                .await
                .is_err()
        );
        // 既定の組織は1つだけ
        assert!(
            sqlx::query("UPDATE yomi.organizations SET is_default = true WHERE id = $1")
                .bind(other)
                .execute(&migration)
                .await
                .is_err()
        );
        migration.close().await;
    })
    .await;
}

#[tokio::test]
async fn only_the_first_server_admin_becomes_the_default_organization_admin() {
    with_scratch(|app_cfg, migration_cfg| async move {
        let migration = db::migration_pool(&migration_cfg).await.unwrap();
        migrate::run(&migration).await.unwrap();
        let app = db::app_pool(&app_cfg).await.unwrap();
        let app_role = db::current_role(&app).await.unwrap();
        migrate::apply_grants(&migration, &app_role).await.unwrap();
        let first = insert_user(&migration, "a@example.com", true).await;
        let second = insert_user(&migration, "b@example.com", true).await;

        // 普段用のロールの権限で動くこと
        let mut tx = app.begin().await.unwrap();
        assert!(
            organizations::adopt_first_default_admin(&mut tx, first)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
        let mut tx = app.begin().await.unwrap();
        assert!(
            !organizations::adopt_first_default_admin(&mut tx, second)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();

        let default = organizations::default_id(&app).await.unwrap();
        assert_eq!(org_admins(&app, default).await, vec![first]);
        app.close().await;
        migration.close().await;
    })
    .await;
}

/// 組織の監査ログを入れる前の最後の移行の版。
const BEFORE_ORGANIZATION_AUDIT_LOG: i32 = 46;

async fn insert_audit(
    pool: &PgPool,
    workspace: Option<Uuid>,
    action: &str,
    targets: &[Uuid],
) -> Uuid {
    let id = Uuid::new_v4();
    let targets: Vec<String> = targets.iter().map(Uuid::to_string).collect();
    sqlx::query(
        "INSERT INTO yomi.audit_log (id, workspace_id, action, target_ids) VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(workspace)
    .bind(action)
    .bind(targets)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// 記録の時刻を、組織を入れる移行（0045）より前にする。
async fn before_organizations(pool: &PgPool, id: Uuid) -> Uuid {
    sqlx::query("UPDATE yomi.audit_log SET created_at = now() - interval '1 day' WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn upgrade_puts_existing_audit_records_into_their_organizations() {
    with_scratch(|_app, migration_cfg| async move {
        let migration = db::migration_pool(&migration_cfg).await.unwrap();
        migrate_upto(&migration, BEFORE_ORGANIZATION_AUDIT_LOG).await;
        let default = organizations::default_id(&migration).await.unwrap();
        let x = Uuid::new_v4();
        sqlx::query("INSERT INTO yomi.organizations (id, slug, name) VALUES ($1, 'x', 'X')")
            .bind(x)
            .execute(&migration)
            .await
            .unwrap();
        let user = insert_user(&migration, "u@example.com", false).await;
        let live = insert_workspace_row(&migration, Some(x)).await;
        // 組織を入れた後に消したワークスペース（削除の記録は [ワークスペース, 組織]）と、入れる前に消したもの。
        // 組織を入れた後で、削除の記録が残らなかったものは、組織が分からないので埋めない
        let gone = Uuid::new_v4();
        let gone_before = Uuid::new_v4();
        let gone_unknown = Uuid::new_v4();

        let expected = [
            (
                insert_audit(&migration, Some(live), "entry.created", &[]).await,
                Some(x),
            ),
            (
                insert_audit(&migration, Some(gone), "entry.created", &[]).await,
                Some(x),
            ),
            (
                before_organizations(
                    &migration,
                    insert_audit(&migration, Some(gone_before), "entry.created", &[]).await,
                )
                .await,
                Some(default),
            ),
            (
                insert_audit(&migration, Some(gone_unknown), "entry.created", &[]).await,
                None,
            ),
            (
                insert_audit(&migration, None, "organization.admin_granted", &[x, user]).await,
                Some(x),
            ),
            (
                insert_audit(&migration, None, "workspace.deleted", &[gone, x]).await,
                Some(x),
            ),
            (
                before_organizations(
                    &migration,
                    insert_audit(&migration, None, "workspace.deleted", &[gone_before]).await,
                )
                .await,
                Some(default),
            ),
            (
                insert_audit(&migration, None, "user.created", &[user]).await,
                None,
            ),
        ];
        migrate::run(&migration).await.unwrap();
        for (id, org) in expected {
            let got: Option<Uuid> =
                sqlx::query_scalar("SELECT organization_id FROM yomi.audit_log WHERE id = $1")
                    .bind(id)
                    .fetch_one(&migration)
                    .await
                    .unwrap();
            assert_eq!(got, org, "record {id}");
        }
        migration.close().await;
    })
    .await;
}

/// 組織のテンプレートを入れる前の最後の移行の版。
const BEFORE_ORGANIZATION_TEMPLATES: i32 = 48;

/// 移行（0049）で、今あるテンプレートは既定の組織の持ち物になり、既定の組織以外のワークスペースが使うものは
/// その組織ごとに複製される。デプロイの範囲のトークンは既定の組織を選んだものになる（2026-12-11、持ち主の判断）。
#[tokio::test]
async fn upgrade_gives_each_organization_its_own_copy_of_the_templates_it_uses() {
    with_scratch(|_app, migration_cfg| async move {
        let migration = db::migration_pool(&migration_cfg).await.unwrap();
        migrate_upto(&migration, BEFORE_ORGANIZATION_TEMPLATES).await;
        let default = organizations::default_id(&migration).await.unwrap();
        let other = Uuid::new_v4();
        sqlx::query("INSERT INTO yomi.organizations (id, slug, name) VALUES ($1, 'other', 'Other')")
            .bind(other)
            .execute(&migration)
            .await
            .unwrap();
        for name in ["blog", "unused"] {
            sqlx::query(
                "INSERT INTO yomi.templates (name, manifest) VALUES ($1, jsonb_build_object('name', $1::text))",
            )
            .bind(name)
            .execute(&migration)
            .await
            .unwrap();
        }
        // どちらの組織にも blog を使うワークスペースがある（insert_workspace_row は blog を使う）
        insert_workspace_row(&migration, Some(default)).await;
        insert_workspace_row(&migration, Some(other)).await;
        let user = insert_user(&migration, "root@example.com", true).await;
        for scope in ["deploy", "read"] {
            sqlx::query(
                "INSERT INTO yomi.personal_tokens (id, user_id, name, token_hash, display_prefix, scopes, workspace_ids, expires_at)
                 VALUES ($1, $2, $3, $4, 'yomi_', ARRAY[$3], '{}', now() + interval '1 day')",
            )
            .bind(Uuid::new_v4())
            .bind(user)
            .bind(scope)
            .bind(scope.as_bytes())
            .execute(&migration)
            .await
            .unwrap();
        }

        migrate::run(&migration).await.unwrap();

        let templates: Vec<(Uuid, String, String)> = sqlx::query_as(
            "SELECT organization_id, name, manifest->>'name' FROM yomi.templates ORDER BY name, organization_id = $1 DESC",
        )
        .bind(default)
        .fetch_all(&migration)
        .await
        .unwrap();
        // 複製は中身（マニフェスト）も同じ
        assert_eq!(
            templates,
            vec![
                (default, "blog".to_owned(), "blog".to_owned()),
                (other, "blog".to_owned(), "blog".to_owned()),
                (default, "unused".to_owned(), "unused".to_owned()),
            ]
        );
        let tokens: Vec<(String, Option<Uuid>)> = sqlx::query_as(
            "SELECT name, organization_id FROM yomi.personal_tokens ORDER BY name",
        )
        .fetch_all(&migration)
        .await
        .unwrap();
        assert_eq!(
            tokens,
            vec![("deploy".to_owned(), Some(default)), ("read".to_owned(), None)]
        );
        migration.close().await;
    })
    .await;
}
