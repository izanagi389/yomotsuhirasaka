//! 組織のメディアの容量の上限の結合テスト（本物のPostgreSQL。11-permissions-and-audit.md「組織の上限と予算」）。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::content::png;
use common::organizations::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::workspace_db;

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

async fn ws_in(server: &Server, root: &Login, org: Uuid, name: &str) -> Uuid {
    let res = create_ws_in(server, root, org, name).await;
    assert_eq!(res.status, 201, "{}", res.body);
    res.json_str("id").unwrap().parse().unwrap()
}

/// サーバー管理者に、そのワークスペースの管理者のロールを付ける。
async fn media_path(server: &Server, ws: Uuid) -> String {
    common::content::add_member(server, ws, "root@example.test", "admin").await;
    format!("/api/admin/workspaces/{ws}/media")
}

async fn set_cap(server: &Server, root: &Login, org: Uuid, bytes: Value) {
    let res = send(
        server,
        "PATCH",
        &format!("/api/admin/organizations/{org}"),
        root,
        Some(&json!({"caps": {"mediaBytes": bytes}}).to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert_eq!(parse(&res)["caps"]["mediaBytes"], bytes);
}

async fn media_usage(server: &Server, root: &Login, org: Uuid) -> Value {
    let res = get(
        server,
        &format!("/api/admin/organizations/{org}/usage"),
        root,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.body);
    parse(&res)["media"].clone()
}

fn assert_refused_by_organization(res: &Resp) {
    assert_eq!(res.status, 413, "{}", res.body);
    assert_eq!(
        res.json_str("error").as_deref(),
        Some("media_quota_exceeded")
    );
    assert!(res.body.contains("organization"), "{}", res.body);
}

#[tokio::test]
async fn the_organization_media_cap_counts_every_workspace_in_it() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = create_org(&server, &root, "capped", "{}").await;
        let free_org = create_org(&server, &root, "free", "{}").await;
        let a = media_path(&server, ws_in(&server, &root, org, "a").await).await;
        let b = media_path(&server, ws_in(&server, &root, org, "b").await).await;
        let free = media_path(&server, ws_in(&server, &root, free_org, "free").await).await;
        let image = png(60, 60, 3);

        // 上限がなくても、使っている容量は数える
        let first = upload(&server, &a, &root, "image/png", &image).await;
        assert_eq!(first.status, 201, "{}", first.body);
        let size = parse(&first)["bytes"].as_i64().unwrap();
        assert_eq!(
            media_usage(&server, &root, org).await,
            json!({"bytes": size, "cap": null})
        );

        // 組織の2つのワークスペースから同時にアップロードしても、合計は上限を超えない（あと2つ分だけ入る）
        set_cap(&server, &root, org, json!(size * 3 + 10)).await;
        let results = tokio::join!(
            upload(&server, &a, &root, "image/png", &image),
            upload(&server, &b, &root, "image/png", &image),
            upload(&server, &a, &root, "image/png", &image),
            upload(&server, &b, &root, "image/png", &image),
        );
        let results = [results.0, results.1, results.2, results.3];
        assert_eq!(results.iter().filter(|r| r.status == 201).count(), 2);
        for refused in results.iter().filter(|r| r.status != 201) {
            assert_refused_by_organization(refused);
        }
        assert_eq!(media_usage(&server, &root, org).await["bytes"], size * 3);

        // 対照: ほかの組織のワークスペースは止まらず、この組織の使用量にも入らない
        assert_eq!(
            upload(&server, &free, &root, "image/png", &image)
                .await
                .status,
            201
        );
        assert_eq!(media_usage(&server, &root, org).await["bytes"], size * 3);

        // 消すと、そのぶん入る
        let id = parse(&first)["id"].as_str().unwrap().to_owned();
        let res = send(&server, "DELETE", &format!("{a}/{id}"), &root, None).await;
        assert_eq!(res.status, 204, "{}", res.body);
        assert_eq!(media_usage(&server, &root, org).await["bytes"], size * 2);
        assert_eq!(
            upload(&server, &b, &root, "image/png", &image).await.status,
            201
        );

        // 同じワークスペースで同時に消しても、使用量は残っているメディアの合計と一致する
        for _ in 0..2 {
            assert_eq!(
                upload(&server, &free, &root, "image/png", &image)
                    .await
                    .status,
                201
            );
        }
        let listed = parse(&get(&server, &free, &root).await);
        let ids: Vec<&str> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids.len(), 3);
        let (first_path, second_path) =
            (format!("{free}/{}", ids[0]), format!("{free}/{}", ids[1]));
        let (x, y) = tokio::join!(
            send(&server, "DELETE", &first_path, &root, None),
            send(&server, "DELETE", &second_path, &root, None),
        );
        assert_eq!((x.status, y.status), (204, 204));
        assert_eq!(media_usage(&server, &root, free_org).await["bytes"], size);

        // 使っている量より上限を下げても、今あるファイルは残る。新しいアップロードだけを断る
        set_cap(&server, &root, org, json!(1)).await;
        assert_refused_by_organization(&upload(&server, &a, &root, "image/png", &image).await);
        assert_eq!(
            media_usage(&server, &root, org).await,
            json!({"bytes": size * 3, "cap": 1})
        );

        // 上限を外すと、また入る。負の数は断る
        set_cap(&server, &root, org, Value::Null).await;
        assert_eq!(
            upload(&server, &a, &root, "image/png", &image).await.status,
            201
        );
        let res = send(
            &server,
            "PATCH",
            &format!("/api/admin/organizations/{org}"),
            &root,
            Some("{\"caps\":{\"mediaBytes\":-1}}"),
        )
        .await;
        assert_eq!(res.status, 400, "{}", res.body);
    })
    .await;
}

/// この仕組みを入れる前からあったメディアも、起動時の移行で組織の合計に入る。
#[tokio::test]
async fn media_uploaded_before_the_migration_is_counted() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (_, root) = user(&server, "root@example.test", true, true).await;
        let org = create_org(&server, &root, "old", "{}").await;
        let ws = ws_in(&server, &root, org, "a").await;
        let media = media_path(&server, ws).await;
        let res = upload(&server, &media, &root, "image/png", &png(60, 60, 3)).await;
        let size = parse(&res)["bytes"].as_i64().unwrap();

        // 控えの移行の前の状態に戻す
        sqlx::query("DELETE FROM yomi.workspace_media_usage")
            .execute(&server.state.migration)
            .await
            .unwrap();
        // 控えの移行より後の移行が変えたものも戻す（移行をやり直せるように）
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE ws_{}.entries DROP COLUMN unpublish_at, DROP COLUMN written_by_mcp",
            ws.simple()
        )))
        .execute(&server.state.migration)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE ws_{}.versions DROP COLUMN signing_key_id, DROP COLUMN signature, DROP COLUMN signed_content",
            ws.simple()
        )))
        .execute(&server.state.migration)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP TABLE ws_{0}.entry_links, ws_{0}.link_checks",
            ws.simple()
        )))
        .execute(&server.state.migration)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE ws_{}.question_log DROP COLUMN embedding, DROP COLUMN embedding_model, DROP COLUMN embedding_dimensions",
            ws.simple()
        )))
        .execute(&server.state.migration)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE ws_{}.question_log_settings DROP COLUMN group_similarity, DROP COLUMN reembedding_stopped",
            ws.simple()
        )))
        .execute(&server.state.migration)
        .await
        .unwrap();
        sqlx::query("UPDATE yomi.workspaces SET base_version = 31")
            .execute(&server.state.migration)
            .await
            .unwrap();
        assert_eq!(media_usage(&server, &root, org).await["bytes"], 0);
        workspace_db::upgrade_all(&server.state.migration)
            .await
            .unwrap();
        assert_eq!(media_usage(&server, &root, org).await["bytes"], size);
    })
    .await;
}
