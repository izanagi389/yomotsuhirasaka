//! 削除した記事の復元と、復元できる期間を過ぎた記事の中身の削除の結合テスト（本物のPostgreSQLとHTTPを使う。
//! 03-content-and-editing.md「記事の削除と復元」）。復元そのものの約束は tests/invariants/entry-restore.test.ts。
//! ここでは、約束のテストでは確かめにくい「期間」と「定期処理による中身の削除」と「監査ログ」を確かめる。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use common::content::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use yomi_server::workspace_db::{self, WorkspaceDb};

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

/// すべての記事に、差し戻したレビュー依頼と「確認済み」の記録を足す。
async fn add_notes(server: &Server, db: &WorkspaceDb) {
    let mut tx = workspace_db::begin(&server.pool, db).await.unwrap();
    sqlx::query(
        "INSERT INTO review_requests (id, entry_id, requested_by, requested_revision, state, comment, closed_at)
         SELECT gen_random_uuid(), id, gen_random_uuid(), 1, 'rejected', 'PURGE-ME-4821', now() FROM entries",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO verifications (id, entry_id, memo) SELECT gen_random_uuid(), id, 'PURGE-ME-4821' FROM entries")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// 前の版が残したレビュー依頼と「確認済み」の記録を消す移行だけを、起動の準備と同じ接続で動かす。
async fn run_purge_migration(server: &Server, db: &WorkspaceDb) {
    let mut tx = server.state.migration.begin().await.unwrap();
    sqlx::query("SELECT set_config('search_path', $1, true)")
        .bind(format!("ws_{}", db.workspace_id.simple()))
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../migrations/workspace/0042_purge_entry_notes.sql"
    ))
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// レビュー依頼か「確認済み」の記録の残っている記事。
async fn noted_entries(server: &Server, db: &WorkspaceDb) -> Vec<String> {
    let mut tx = workspace_db::begin(&server.pool, db).await.unwrap();
    sqlx::query_scalar(
        "SELECT entry_id::text FROM review_requests UNION SELECT entry_id::text FROM verifications",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap()
}

#[tokio::test]
async fn restoring_and_purging_deleted_entries() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(deploy(&server, &token, "blog", &blog_manifest(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        for (email, role) in [("admin@example.test", "admin"), ("editor@example.test", "editor")] {
            create_user(&server.pool, email, false).await;
            add_member(&server, ws, email, role).await;
        }
        let admin = login(&server, "admin@example.test", PASSWORD).await;
        let (totp, _) = enroll(&server, &admin).await;
        let admin = login_with_totp(&server, "admin@example.test", &totp).await;
        let editor = login(&server, "editor@example.test", PASSWORD).await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let deleted = format!("/api/admin/workspaces/{ws}/deleted-entries");
        let db = workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let secret = "PURGE-ME-4821";

        // 公開して削除した記事を2つ作る
        let mut ids = Vec::new();
        for slug in ["kept", "expired"] {
            let body = json!({"contentType": "post", "fields": {"title": "t", "slug": slug,
                "body": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": secret}]}]}}});
            let res = send(&server, "POST", &entries, &editor, Some(&body.to_string())).await;
            assert_eq!(res.status, 201, "{}", res.body);
            let id = parse(&res)["id"].as_str().unwrap().to_owned();
            let res = send(&server, "POST", &format!("{entries}/{id}/publish"), &editor, Some("{\"revision\":1}")).await;
            assert_eq!(res.status, 200, "{}", res.body);
            assert_eq!(send(&server, "DELETE", &format!("{entries}/{id}"), &editor, None).await.status, 204);
            ids.push(id);
        }
        let (kept, expired) = (&ids[0], &ids[1]);

        // 一覧: 期間の日数（既定は30日）と、削除した記事
        let list = parse(&get(&server, &deleted, &editor).await);
        assert_eq!(list["retentionDays"], 30);
        let listed: Vec<&str> = list["entries"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
        assert_eq!(listed, vec![expired.as_str(), kept.as_str()], "newest deletion first");

        // 片方の削除を期間の外にずらす
        let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
        sqlx::query("UPDATE entries SET deleted_at = now() - interval '31 days' WHERE id = $1::uuid")
            .bind(expired)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        // どちらの記事にも、差し戻したレビュー依頼と「確認済み」の記録がある
        add_notes(&server, &db).await;

        // 期間を過ぎた記事は、一覧に出ず、復元できない
        let list = parse(&get(&server, &deleted, &editor).await);
        assert_eq!(list["entries"].as_array().unwrap().len(), 1);
        let res = send(&server, "POST", &format!("{entries}/{expired}/restore"), &editor, None).await;
        assert_eq!((res.status, res.json_str("error").as_deref()), (409, Some("restore_period_over")));
        // 削除していない記事・ない記事は 404
        let res = send(&server, "POST", &format!("{entries}/{}/restore", uuid::Uuid::new_v4()), &editor, None).await;
        assert_eq!(res.status, 404);

        // 定期処理: 期間を過ぎた記事だけ中身を消す。2回目は何もしない
        assert_eq!(yomi_server::content::restore::sweep(&server.pool).await.unwrap(), 1);
        assert_eq!(yomi_server::content::restore::sweep(&server.pool).await.unwrap(), 0);
        let mut tx = workspace_db::begin(&server.pool, &db).await.unwrap();
        let state = |id: &str| {
            sqlx::query_as::<_, (bool, bool, i64, i64, i64, bool)>(
                "SELECT e.purged_at IS NOT NULL, e.url IS NOT NULL,
                        (SELECT count(*) FROM versions v WHERE v.entry_id = e.id),
                        (SELECT count(*) FROM versions v WHERE v.entry_id = e.id AND v.fields IS NOT NULL),
                        (SELECT count(*) FROM url_changes c WHERE c.entry_id = e.id),
                        EXISTS (SELECT 1 FROM ct_post t WHERE t.entry_id = e.id)
                 FROM entries e WHERE e.id = $1::uuid",
            )
            .bind(id.to_owned())
        };
        // 消した記事: 記事の行・版の数・URL は残り、版の本文と下書きは消える
        let (purged, has_url, versions, with_body, _, has_draft) = state(expired).fetch_one(&mut *tx).await.unwrap();
        assert_eq!((purged, has_url, versions, with_body, has_draft), (true, true, 1, 0, false));
        // 期間の中の記事は変わらない
        let (purged, _, _, with_body, _, has_draft) = state(kept).fetch_one(&mut *tx).await.unwrap();
        assert_eq!((purged, with_body, has_draft), (false, 1, true));
        tx.commit().await.unwrap();
        // レビュー依頼と「確認済み」の記録も、中身を消した記事の分だけ消える
        assert_eq!(noted_entries(&server, &db).await, vec![kept.clone()]);
        // 前の版が残したものは、更新の後の移行で消える
        add_notes(&server, &db).await;
        assert_eq!(noted_entries(&server, &db).await.len(), 2);
        run_purge_migration(&server, &db).await;
        assert_eq!(noted_entries(&server, &db).await, vec![kept.clone()]);
        let res = send(&server, "POST", &format!("{entries}/{expired}/restore"), &editor, None).await;
        assert_eq!(res.status, 409, "a purged entry stays unrestorable");

        // 期間の中の記事は復元でき、下書きに戻る（公開し直さない）
        assert_eq!(send(&server, "POST", &format!("{entries}/{kept}/restore"), &editor, None).await.status, 204);
        let draft = parse(&get(&server, &format!("{entries}/{kept}"), &editor).await);
        assert_eq!(draft["publishedVersionId"], Value::Null);
        assert_eq!(parse(&get(&server, &deleted, &editor).await)["entries"], json!([]));
        // 2回目は、削除した記事がないので 404
        assert_eq!(send(&server, "POST", &format!("{entries}/{kept}/restore"), &editor, None).await.status, 404);

        // 期間の設定: 管理者だけ。範囲の外は断る
        let settings = format!("{deleted}/settings");
        assert_eq!(send(&server, "PUT", &settings, &editor, Some("{\"retentionDays\":7}")).await.status, 403);
        for bad in ["0", "366"] {
            let res = send(&server, "PUT", &settings, &admin, Some(&format!("{{\"retentionDays\":{bad}}}"))).await;
            assert_eq!((res.status, res.json_str("error").as_deref()), (422, Some("invalid_restore_settings")), "{bad}");
        }
        let res = send(&server, "PUT", &settings, &admin, Some("{\"retentionDays\":7}")).await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(parse(&get(&server, &settings, &admin).await)["retentionDays"], 7);

        // 監査ログ: 削除・復元・中身の削除・設定の変更は、誰が行っても残る。本文は書かない
        let actions: Vec<(String, Option<uuid::Uuid>)> = sqlx::query_as(
            "SELECT action, actor_user_id FROM yomi.audit_log
             WHERE workspace_id = $1 AND (action LIKE 'entry.%' OR action LIKE 'restore.%') AND action NOT IN ('entry.created', 'entry.published')
             ORDER BY created_at",
        )
        .bind(ws)
        .fetch_all(&server.pool)
        .await
        .unwrap();
        let names: Vec<&str> = actions.iter().map(|(a, _)| a.as_str()).collect();
        assert_eq!(names, vec!["entry.deleted", "entry.deleted", "entry.purged", "entry.restored", "restore.settings_changed"]);
        assert!(actions[2].1.is_none(), "the periodic task has no actor");
        let leaked: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.audit_log WHERE details::text LIKE '%' || $1 || '%'")
            .bind(secret)
            .fetch_one(&server.pool)
            .await
            .unwrap();
        assert_eq!(leaked, 0);
        let _ = root;
    })
    .await;
}
