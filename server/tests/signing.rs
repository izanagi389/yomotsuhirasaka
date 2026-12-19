//! 公開版の署名の結合テスト（本物のPostgreSQLとHTTPを使う）。
//! 配信APIでの返し方と公開鍵の一覧は、約束のテスト（`tests/invariants/signing.test.ts`）で確かめる。
//! ここでは、公開のときに署名して保存すること、抹消で署名も消えること、暗号化の鍵の入れ替えの後も署名の鍵を使えることを確かめる。
//!
//! 環境変数 `YOMI_TEST_PG_SUPERUSER_URL` があるときだけ実行する。

mod common;

use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::content::*;
use common::server::*;
use common::with_scratch;
use serde_json::{Value, json};
use uuid::Uuid;
use yomi_server::keys::{self, KeyRing};

fn parse(res: &Resp) -> Value {
    serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{}", res.body))
}

/// 版の署名（鍵のID、署名、署名した内容）。
async fn stored_signature(
    server: &Server,
    ws: Uuid,
    version: &str,
) -> (Option<Uuid>, Option<Vec<u8>>, Option<String>) {
    let db = yomi_server::workspace_db::lookup(&server.pool, ws)
        .await
        .unwrap()
        .unwrap();
    let mut tx = yomi_server::workspace_db::begin(&server.pool, &db)
        .await
        .unwrap();
    sqlx::query_as("SELECT signing_key_id, signature, signed_content FROM versions WHERE id = $1")
        .bind(version.parse::<Uuid>().unwrap())
        .fetch_one(&mut *tx)
        .await
        .unwrap()
}

/// ワークスペースの署名の鍵（ID、公開鍵、使い終えたか）。
async fn signing_keys(server: &Server, ws: Uuid) -> Vec<(Uuid, Vec<u8>, bool)> {
    sqlx::query_as(
        "SELECT id, public_key, retired_at IS NOT NULL FROM yomi.signing_keys
         WHERE workspace_id = $1 ORDER BY created_at",
    )
    .bind(ws)
    .fetch_all(&server.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn versions_are_signed_when_published() {
    with_scratch(|app, migration| async move {
        let dir = std::env::temp_dir().join(format!("yomi-signing-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let key_file = dir.join("encryption.key");
        let key_text = keys::generate_key_file();
        std::fs::write(&key_file, &key_text).unwrap();
        let mut cfg = config(&app, &migration);
        cfg.encryption_key_file = Some(key_file.clone());
        let server = start(cfg).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(
            deploy(&server, &token, "blog", &blog_manifest(), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let other_ws = workspace_with_template(&server, &root, "B", "blog").await;
        create_user(&server.pool, "admin@example.test", false).await;
        add_member(&server, ws, "admin@example.test", "admin").await;
        let admin = login(&server, "admin@example.test", PASSWORD).await;
        // 版の抹消は、多要素認証を設定した管理者が行う
        enroll(&server, &admin).await;

        // 鍵は、初めて公開するときに作る
        assert!(signing_keys(&server, ws).await.is_empty());
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let body =
            json!({"contentType": "post", "fields": {"title": "署名の題名", "slug": "signed"}});
        let res = send(&server, "POST", &entries, &admin, Some(&body.to_string())).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let id = parse(&res)["id"].as_str().unwrap().to_owned();
        let entry = format!("{entries}/{id}");
        let publish = |rev: i64| {
            let (server, admin, entry) = (&server, &admin, &entry);
            async move {
                let res = send(
                    server,
                    "POST",
                    &format!("{entry}/publish"),
                    admin,
                    Some(&json!({"revision": rev}).to_string()),
                )
                .await;
                assert_eq!(res.status, 200, "{}", res.body);
                parse(&res)["versionId"].as_str().unwrap().to_owned()
            }
        };
        let v1 = publish(1).await;

        let stored = signing_keys(&server, ws).await;
        assert_eq!(stored.len(), 1);
        let (key_id, public_key, retired) = stored[0].clone();
        assert!(!retired);
        assert!(
            signing_keys(&server, other_ws).await.is_empty(),
            "keys are per workspace"
        );

        // 署名は、保存した内容をそのワークスペースの公開鍵で確かめられる。内容を変えると通らない
        let (signed_by, signature, content) = stored_signature(&server, ws, &v1).await;
        let (signature, content) = (signature.unwrap(), content.unwrap());
        assert_eq!(signed_by, Some(key_id));
        let public_key_bytes = public_key.clone();
        let public = UnparsedPublicKey::new(&ED25519, public_key);
        public.verify(content.as_bytes(), &signature).unwrap();
        assert!(
            public
                .verify(
                    content.replace("署名の題名", "別の題名").as_bytes(),
                    &signature
                )
                .is_err()
        );
        let signed: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(signed["workspaceId"], ws.to_string());
        assert_eq!(signed["entryId"], id);
        assert_eq!(signed["keyId"], key_id.to_string());
        assert_eq!(
            (signed["version"].as_i64(), signed["locale"].as_str()),
            (Some(1), Some("ja"))
        );
        assert_eq!(signed["fields"]["title"], "署名の題名");
        assert_eq!(signed["publishedAt"], signed["signedAt"]);
        // キーは辞書順で、空白を入れない
        assert!(content.starts_with("{\"entryId\":"), "{content}");

        // 次の版も同じ鍵で署名する
        let res = send(
            &server,
            "PUT",
            &format!("{entry}/draft"),
            &admin,
            Some(&json!({"revision": 1, "fields": {"title": "二版"}}).to_string()),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        let v2 = publish(2).await;
        assert_eq!(stored_signature(&server, ws, &v2).await.0, Some(key_id));
        assert_eq!(signing_keys(&server, ws).await.len(), 1);

        // 配信API: 公開版と一緒に、保存した署名をそのまま返す。公開鍵は配信APIと /.well-known/ で返す
        let key = |scopes: &[&str]| {
            let (server, root) = (&server, &root);
            let scopes: Vec<String> = scopes.iter().map(|s| (*s).to_owned()).collect();
            async move {
                let res = send(server, "POST", &format!("/api/admin/workspaces/{ws}/api-keys"), root, Some(&json!({"scopes": scopes}).to_string())).await;
                assert_eq!(res.status, 201, "{}", res.body);
                res.json_str("key").unwrap()
            }
        };
        let (read, reg) = (key(&["read"]).await, key(&["register"]).await);
        let register = |query: &str| {
            let (server, reg) = (&server, &reg);
            let body = json!({"query": query}).to_string();
            async move {
                let res = request(server, "POST", &format!("/ws/{ws}/graphql/queries"), &[("Authorization", &format!("Bearer {reg}"))], Some(&body)).await;
                assert!(matches!(res.status, 200 | 201), "{}", res.body);
                parse(&res)["id"].as_str().unwrap().to_owned()
            }
        };
        let by_id = register("query ($id: ID!) { post(id: $id) { title versionSignature { keyId value content } } }").await;
        let keys_query = register("{ signingKeys { keyId algorithm publicKey createdAt retiredAt } }").await;
        let deliver = |query: &str, headers: Vec<(&'static str, String)>| {
            let (server, read) = (&server, &read);
            let variables: String = json!({"id": id}).to_string().bytes().map(|b| format!("%{b:02X}")).collect();
            let path = format!("/ws/{ws}/graphql?id={query}&variables={variables}");
            async move {
                let auth = format!("Bearer {read}");
                let mut h: Vec<(&str, &str)> = vec![("Authorization", auth.as_str())];
                h.extend(headers.iter().map(|(k, v)| (*k, v.as_str())));
                let res = request(server, "GET", &path, &h, None).await;
                assert_eq!(res.status, 200, "{}", res.body);
                parse(&res)
            }
        };
        let delivered = deliver(&by_id, Vec::new()).await;
        let sig = &delivered["data"]["post"]["versionSignature"];
        // 返すのは公開中の版（v2）の署名
        let (_, current_value, current_content) = stored_signature(&server, ws, &v2).await;
        assert_eq!(sig["keyId"], key_id.to_string());
        assert_eq!(sig["content"], current_content.unwrap());
        assert_eq!(sig["value"], STANDARD.encode(current_value.unwrap()));
        let listed = deliver(&keys_query, Vec::new()).await;
        let expected = json!([{"keyId": key_id.to_string(), "algorithm": "Ed25519", "publicKey": STANDARD.encode(public_key_bytes.clone()), "createdAt": listed["data"]["signingKeys"][0]["createdAt"].clone(), "retiredAt": null}]);
        assert_eq!(listed["data"]["signingKeys"], expected);
        let well_known = request(&server, "GET", &format!("/.well-known/yomi-signing-keys/{ws}"), &[], None).await;
        assert_eq!(well_known.status, 200, "{}", well_known.body);
        assert_eq!(parse(&well_known)["keys"], expected);
        // ないワークスペースにも空の一覧を返す（あるかどうかを漏らさない）。IDの形でなければ 404
        let unknown = request(&server, "GET", &format!("/.well-known/yomi-signing-keys/{}", Uuid::new_v4()), &[], None).await;
        assert_eq!((unknown.status, parse(&unknown)["keys"].clone()), (200, json!([])));
        assert_eq!(request(&server, "GET", "/.well-known/yomi-signing-keys/not-an-id", &[], None).await.status, 404);
        // プレビュー（下書きから作る）には署名を付けない
        let res = send(&server, "POST", &format!("{entry}/preview-tokens"), &admin, Some("{}")).await;
        assert_eq!(res.status, 201, "{}", res.body);
        let token = res.json_str("token").unwrap();
        let previewed = deliver(&by_id, vec![("x-yomi-preview-token", token)]).await;
        assert!(previewed["data"]["post"]["title"].is_string(), "{previewed}");
        assert_eq!(previewed["data"]["post"]["versionSignature"], Value::Null);

        // 版の本文を抹消したら、署名も消える（署名した内容に本文が入っているため）
        let res = send(
            &server,
            "POST",
            &format!("{entry}/versions/{v1}/erase"),
            &admin,
            Some("{\"deleteMediaIds\":[]}"),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        assert_eq!(stored_signature(&server, ws, &v1).await, (None, None, None));
        assert!(stored_signature(&server, ws, &v2).await.1.is_some());

        // 暗号化の鍵を入れ替えても、署名の鍵を使える（秘密鍵も暗号化し直す対象。INV-KEY-03）
        let (with_v2, new_version) = keys::with_new_key(&key_text).unwrap();
        let both = KeyRing::parse(&with_v2).unwrap();
        let in_use = yomi_server::rekey::versions_in_use(&server.pool)
            .await
            .unwrap();
        assert!(in_use.contains_key(&1));
        let outcome = yomi_server::rekey::reencrypt_all(&server.pool, &both)
            .await
            .unwrap();
        assert_eq!(outcome.failed, 0);
        let in_use = yomi_server::rekey::versions_in_use(&server.pool)
            .await
            .unwrap();
        assert!(
            !in_use.contains_key(&1),
            "nothing is left on the old key: {in_use:?}"
        );
        let only_new = KeyRing::parse(&keys::without_version(&with_v2, 1).unwrap()).unwrap();
        assert_eq!(only_new.active_version(), new_version);
        let signer = yomi_server::signing::active(&server.pool, &only_new, ws)
            .await
            .unwrap();
        assert_eq!(
            signer.key_id(),
            key_id,
            "the same signing key, not a new one"
        );
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await;
}

#[tokio::test]
async fn rotating_signing_keys_waits_for_publishing_and_keeps_old_signatures_verifiable() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(deploy(&server, &token, "blog", &blog_manifest(), "").await.status, 200);
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let without_key = workspace_with_template(&server, &root, "B", "blog").await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let publish_new = |slug: &'static str| {
            let (server, root, entries) = (&server, &root, &entries);
            async move {
                let body = json!({"contentType": "post", "fields": {"title": slug, "slug": slug}});
                let res = send(server, "POST", entries, root, Some(&body.to_string())).await;
                assert_eq!(res.status, 201, "{}", res.body);
                let id = parse(&res)["id"].as_str().unwrap().to_owned();
                let res = send(server, "POST", &format!("{entries}/{id}/publish"), root, Some("{\"revision\":1}")).await;
                assert_eq!(res.status, 200, "{}", res.body);
                parse(&res)["versionId"].as_str().unwrap().to_owned()
            }
        };
        let before = publish_new("before").await;
        let (old_key, old_public, _) = signing_keys(&server, ws).await[0].clone();
        let keys = &server.state.keys;

        // 公開のトランザクションが鍵を使っている間は、入れ替えは終わらない
        let db = yomi_server::workspace_db::lookup(&server.pool, ws).await.unwrap().unwrap();
        let mut tx = yomi_server::workspace_db::begin(&server.pool, &db).await.unwrap();
        let signer = yomi_server::signing::locked(&mut tx, &db, keys, ws).await.unwrap();
        assert_eq!(signer.key_id(), old_key);
        let rotation = tokio::spawn({
            let state = server.state.clone();
            async move {
                yomi_server::signing::rotate(&state.pool, &state.keys, Some(ws))
                    .await
                    .unwrap()
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert!(!rotation.is_finished(), "rotation must wait for the publishing transaction");
        tx.commit().await.unwrap();
        let rotated = rotation.await.unwrap();
        assert_eq!(rotated.len(), 1);
        assert_eq!((rotated[0].workspace_id, rotated[0].retired_key_id), (ws, old_key));
        let new_key = rotated[0].new_key_id;

        // 古い鍵は使い終えた日時を付けて残り（公開鍵は公開し続ける）、秘密鍵は消える
        let stored = signing_keys(&server, ws).await;
        assert_eq!(stored.iter().map(|k| (k.0, k.2)).collect::<Vec<_>>(), vec![(old_key, true), (new_key, false)]);
        let old_private: Option<Vec<u8>> = sqlx::query_scalar("SELECT private_key_enc FROM yomi.signing_keys WHERE id = $1")
            .bind(old_key)
            .fetch_one(&server.pool)
            .await
            .unwrap();
        assert_eq!(old_private, None);
        // 入れ替えの前の署名は古い公開鍵で確かめられ、入れ替えの後の公開は新しい鍵で署名する
        let (signed_by, signature, content) = stored_signature(&server, ws, &before).await;
        assert_eq!(signed_by, Some(old_key));
        UnparsedPublicKey::new(&ED25519, old_public).verify(content.unwrap().as_bytes(), &signature.unwrap()).unwrap();
        let after = publish_new("after").await;
        assert_eq!(stored_signature(&server, ws, &after).await.0, Some(new_key));
        // 監査ログに残る。鍵のないワークスペースは対象にしない
        let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM yomi.audit_log WHERE workspace_id = $1 AND action = 'signing_key.rotated'")
            .bind(ws)
            .fetch_one(&server.pool)
            .await
            .unwrap();
        assert_eq!(audited, 1);
        assert!(yomi_server::signing::rotate(&server.pool, keys, Some(without_key)).await.unwrap().is_empty());
        assert!(signing_keys(&server, without_key).await.is_empty());
        // 暗号化し直すときも、消した秘密鍵で失敗しない
        let outcome = yomi_server::rekey::reencrypt_all(&server.pool, keys).await.unwrap();
        assert_eq!(outcome.failed, 0);
    })
    .await;
}

#[tokio::test]
async fn versions_published_before_signing_are_signed_later() {
    with_scratch(|app, migration| async move {
        let server = start(config(&app, &migration)).await;
        let (root, token) = root_with_deploy_token(&server).await;
        assert_eq!(
            deploy(&server, &token, "blog", &blog_manifest(), "")
                .await
                .status,
            200
        );
        let ws = workspace_with_template(&server, &root, "A", "blog").await;
        let unpublished_only = workspace_with_template(&server, &root, "B", "blog").await;
        let entries = format!("/api/admin/workspaces/{ws}/entries");
        let create = |slug: &'static str| {
            let (server, root, entries) = (&server, &root, &entries);
            async move {
                let body = json!({"contentType": "post", "fields": {"title": slug, "slug": slug}});
                let res = send(server, "POST", entries, root, Some(&body.to_string())).await;
                assert_eq!(res.status, 201, "{}", res.body);
                format!("{entries}/{}", parse(&res)["id"].as_str().unwrap())
            }
        };
        let publish = |entry: String, rev: i64| {
            let (server, root) = (&server, &root);
            async move {
                let res = send(
                    server,
                    "POST",
                    &format!("{entry}/publish"),
                    root,
                    Some(&json!({"revision": rev}).to_string()),
                )
                .await;
                assert_eq!(res.status, 200, "{}", res.body);
                parse(&res)["versionId"].as_str().unwrap().to_owned()
            }
        };
        let a = create("a").await;
        let a_old = publish(a.clone(), 1).await;
        let res = send(
            &server,
            "PUT",
            &format!("{a}/draft"),
            &root,
            Some(&json!({"revision": 1, "fields": {"title": "a2"}}).to_string()),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.body);
        let a_current = publish(a.clone(), 2).await;
        let b_current = publish(create("b").await, 1).await;
        let deleted = create("c").await;
        let deleted_version = publish(deleted.clone(), 1).await;
        assert_eq!(send(&server, "DELETE", &deleted, &root, None).await.status, 204);
        let draft_only = format!("/api/admin/workspaces/{unpublished_only}/entries");
        let res = send(
            &server,
            "POST",
            &draft_only,
            &root,
            Some(
                &json!({"contentType": "post", "fields": {"title": "d", "slug": "d"}}).to_string(),
            ),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.body);

        // この機能より前に公開した版（署名がない）にする
        let db = yomi_server::workspace_db::lookup(&server.pool, ws)
            .await
            .unwrap()
            .unwrap();
        let mut tx = yomi_server::workspace_db::begin(&server.pool, &db)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE versions SET signing_key_id = NULL, signature = NULL, signed_content = NULL",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        // 公開中の版にだけ署名する。古い版と、公開した版のないワークスペースには何もしない（鍵も作らない）
        let keys = &server.state.keys;
        assert_eq!(
            yomi_server::signing_backfill::run_once(&server.pool, keys)
                .await
                .unwrap()
                .signed,
            2
        );
        for skipped in [&a_old, &deleted_version] {
            assert_eq!(stored_signature(&server, ws, skipped).await, (None, None, None));
        }
        let (key_id, public_key, _) = signing_keys(&server, ws).await[0].clone();
        let public = UnparsedPublicKey::new(&ED25519, public_key);
        for version in [&a_current, &b_current] {
            let (signed_by, signature, content) = stored_signature(&server, ws, version).await;
            assert_eq!(signed_by, Some(key_id));
            let content = content.unwrap();
            public
                .verify(content.as_bytes(), &signature.unwrap())
                .unwrap();
            let signed: Value = serde_json::from_str(&content).unwrap();
            assert!(
                signed["publishedAt"].is_string() && signed["signedAt"].is_string(),
                "{content}"
            );
        }
        let a_signed: Value =
            serde_json::from_str(&stored_signature(&server, ws, &a_current).await.2.unwrap())
                .unwrap();
        assert_eq!(
            (
                a_signed["version"].as_i64(),
                a_signed["fields"]["title"].as_str()
            ),
            (Some(2), Some("a2"))
        );
        assert!(signing_keys(&server, unpublished_only).await.is_empty());
        // 署名のない公開版がなくなれば、何もしない
        assert_eq!(
            yomi_server::signing_backfill::run_once(&server.pool, keys)
                .await
                .unwrap(),
            yomi_server::signing_backfill::Outcome::default()
        );
        // 鍵を入れ替えた後は、新しい鍵で署名する
        let rotated = yomi_server::signing::rotate(&server.pool, keys, Some(ws)).await.unwrap();
        let mut tx = yomi_server::workspace_db::begin(&server.pool, &db).await.unwrap();
        sqlx::query("UPDATE versions SET signing_key_id = NULL, signature = NULL, signed_content = NULL WHERE id = $1::uuid")
            .bind(&b_current)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(yomi_server::signing_backfill::run_once(&server.pool, keys).await.unwrap().signed, 1);
        assert_eq!(stored_signature(&server, ws, &b_current).await.0, Some(rotated[0].new_key_id));
    })
    .await;
}
