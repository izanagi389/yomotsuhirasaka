//! 公開版の署名（06-corrections-and-freshness.md「改ざんの検知」、INV-SIG-01〜03）。
//!
//! - ワークスペースごとに Ed25519 の鍵の組を持つ（`yomi.signing_keys`）。秘密鍵は PKCS#8 にして、ほかの秘密と同じく
//!   暗号化の鍵で暗号化して保存し、どのAPIからも返さない（INV-SIG-02）。使っている鍵はワークスペースごとに1つで、
//!   入れ替えた鍵は使い終えた日時を付けて残す（INV-SIG-03）。
//! - 鍵は、ワークスペースで初めて要るときに作る。
//! - 署名するのは、版の内容をまとめた JSON（[`Version`]）の UTF-8 のバイト列。オブジェクトのキーは辞書順で、空白を入れない。
//!   署名した JSON の文字列そのものを版に保存して返すので、確かめる側は正規化をやり直さなくてよい。
//! - 暗号処理は `aws-lc-rs` を使う（自作しない。13-security.md「鍵の管理」）。

use anyhow::{Context as _, Result, anyhow, bail};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair as _};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::keys::KeyRing;
use crate::workspace_db::{self, WorkspaceDb};

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;

/// 署名の方式の名前（公開鍵の一覧で返す）。
pub const ALGORITHM: &str = "Ed25519";

/// 秘密鍵の暗号化のAAD。暗号文を別のワークスペースや別の鍵の行に移しても復号できないように。
pub fn aad(workspace_id: Uuid, key_id: Uuid) -> Vec<u8> {
    format!("yomi:signing-key:{workspace_id}:{key_id}").into_bytes()
}

/// 署名する版の内容。
pub struct Version<'a> {
    pub entry_id: Uuid,
    pub locale: &'a str,
    pub number: i32,
    pub url: &'a str,
    /// 公開日時（配信APIの `publishedAt` と同じ書式）
    pub published_at: &'a str,
    /// 署名した日時（公開日時と同じ書式）
    pub signed_at: &'a str,
    /// 版のフィールドの値（保存した形のまま。画像やメディアは `yomi-media:<ID>` のまま）
    pub fields: &'a Map<String, Value>,
}

/// 版の署名。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub key_id: Uuid,
    /// Ed25519 の署名（64バイト）
    pub value: Vec<u8>,
    /// 署名した JSON の文字列そのもの
    pub content: String,
}

/// ワークスペースの、使っている鍵で署名するもの。
pub struct Signer {
    workspace_id: Uuid,
    key_id: Uuid,
    pair: Ed25519KeyPair,
}

impl Signer {
    pub fn key_id(&self) -> Uuid {
        self.key_id
    }

    /// 版の内容に署名する。
    pub fn sign(&self, version: &Version<'_>) -> Result<Signature> {
        let content = canonical_json(json!({
            "workspaceId": self.workspace_id,
            "entryId": version.entry_id,
            "locale": version.locale,
            "version": version.number,
            "url": version.url,
            "publishedAt": version.published_at,
            "signedAt": version.signed_at,
            "keyId": self.key_id,
            "fields": Value::Object(version.fields.clone()),
        }))?;
        let value = self
            .pair
            .try_sign(content.as_bytes())
            .map_err(|_| anyhow!("signing a version failed"))?;
        Ok(Signature {
            key_id: self.key_id,
            value: value.as_ref().to_vec(),
            content,
        })
    }
}

/// 公開鍵の一覧の1件（配信APIと `/.well-known/yomi-signing-keys/<ワークスペースID>` で返す）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicKey {
    pub key_id: Uuid,
    pub algorithm: &'static str,
    /// 生の32バイトの公開鍵（Base64）
    pub public_key: String,
    pub created_at: String,
    /// 使い終えた日時。使っている鍵は None
    pub retired_at: Option<String>,
}

/// ワークスペースの公開鍵の一覧（作った順）。使い終えた鍵も含める（入れ替えの前の署名を確かめられるように。INV-SIG-03）。
/// 秘密鍵の列は読まない（INV-SIG-02）。
pub async fn public_keys(pool: &PgPool, workspace_id: Uuid) -> Result<Vec<PublicKey>> {
    let rows: Vec<(Uuid, Vec<u8>, String, Option<String>)> = sqlx::query_as(crate::sql!(
        "SELECT id, public_key,
                to_char(created_at AT TIME ZONE 'UTC', {RFC3339}),
                to_char(retired_at AT TIME ZONE 'UTC', {RFC3339})
         FROM yomi.signing_keys WHERE workspace_id = $1 ORDER BY created_at, id"
    ))
    .bind(workspace_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(key_id, public_key, created_at, retired_at)| PublicKey {
            key_id,
            algorithm: ALGORITHM,
            public_key: STANDARD.encode(public_key),
            created_at,
            retired_at,
        })
        .collect())
}

/// ワークスペースの使っている鍵。なければ作る。ロックを掛けないので、署名には使わない（公開は [`locked`]）。結合テストが使う。
pub async fn active(pool: &PgPool, keys: &KeyRing, workspace_id: Uuid) -> Result<Signer> {
    ensure(pool, keys, workspace_id).await?;
    let row: Option<KeyRow> = sqlx::query_as(ACTIVE_KEY)
        .bind(workspace_id)
        .fetch_optional(pool)
        .await?;
    signer(
        row.context("the workspace has no signing key")?,
        keys,
        workspace_id,
    )
}

/// ワークスペースに使っている鍵がなければ作る。公開のトランザクションを始める前に呼ぶ（[`locked`] は鍵を作らない）。
pub async fn ensure(pool: &PgPool, keys: &KeyRing, workspace_id: Uuid) -> Result<()> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM yomi.signing_keys WHERE workspace_id = $1 AND retired_at IS NULL)",
    )
    .bind(workspace_id)
    .fetch_one(pool)
    .await?;
    if !exists {
        create(pool, keys, workspace_id).await?;
    }
    Ok(())
}

/// 公開のトランザクションの中で、使っている鍵を読み、トランザクションの終わりまで共有のロックを掛ける。
/// 入れ替え（[`rotate`]）は排他のロックを取るので、公開が終わるまで待つ。こうして、使い終えた後に古い鍵で署名することがない。
/// 鍵は共通のスキーマにあるので、普段用のロールに戻して読む。
pub async fn locked(
    tx: &mut Transaction<'_, Postgres>,
    db: &WorkspaceDb,
    keys: &KeyRing,
    workspace_id: Uuid,
) -> Result<Signer> {
    workspace_db::leave_role(tx).await?;
    let read = read_locked(tx, workspace_id).await;
    // 読めなかったときも、ワークスペースのロールに戻してから返す
    workspace_db::enter_role(tx, db).await?;
    let row = read?.context("the active signing key changed or is missing")?;
    signer(row, keys, workspace_id)
}

/// トランザクションの終わりまで、ワークスペースの公開と予約（[`locked`]）を待たせ、動いているものが終わるのを待つ。
/// 版を書き換えるテンプレートの切り替え（`schema::switch`）が、書き換えの後に古い形の版を確定させないように、
/// ほかのロックより先に呼ぶ。鍵は、先に [`ensure`] で作っておく。鍵の値は読まない。
pub(crate) async fn block_publishing(
    conn: &mut sqlx::PgConnection,
    workspace_id: Uuid,
) -> Result<()> {
    // ロックを待つ間に入れ替えが終わったときは、文をやり直す（[`read_locked`] と同じ）
    for _ in 0..2 {
        let locked: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM yomi.signing_keys WHERE workspace_id = $1 AND retired_at IS NULL FOR UPDATE",
        )
        .bind(workspace_id)
        .fetch_optional(&mut *conn)
        .await?;
        if locked.is_some() {
            return Ok(());
        }
    }
    bail!("the active signing key changed or is missing")
}

/// 使っている鍵の行を、共有のロックを掛けて読む。
async fn read_locked(
    tx: &mut Transaction<'_, Postgres>,
    workspace_id: Uuid,
) -> Result<Option<KeyRow>> {
    // ロックを待つ間に入れ替えが終わると、その文では新しい鍵が見えないので、文をやり直す（1回で足りる）
    for _ in 0..2 {
        let row: Option<KeyRow> = sqlx::query_as(crate::sql!("{ACTIVE_KEY} FOR SHARE"))
            .bind(workspace_id)
            .fetch_optional(&mut **tx)
            .await?;
        if row.is_some() {
            return Ok(row);
        }
    }
    Ok(None)
}

/// 入れ替えた鍵（ワークスペース、使い終えた鍵、新しい鍵）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rotated {
    pub workspace_id: Uuid,
    pub retired_key_id: Uuid,
    pub new_key_id: Uuid,
}

/// 署名の鍵を入れ替える（サーバー上のCLI `rotate-signing-keys`。`workspace` が None ならすべてのワークスペース）。
/// 使っている鍵に使い終えた日時を付けて秘密鍵を消し（公開鍵は公開し続ける。INV-SIG-03）、新しい鍵を作る。
/// まだ鍵のないワークスペースは対象にしない（初めて要るときに作る）。ワークスペースごとに確定し、監査ログに残して管理者に知らせる。
pub async fn rotate(
    pool: &PgPool,
    keys: &KeyRing,
    workspace: Option<Uuid>,
) -> Result<Vec<Rotated>> {
    let workspaces: Vec<Uuid> = sqlx::query_scalar(
        "SELECT workspace_id FROM yomi.signing_keys
         WHERE retired_at IS NULL AND ($1::uuid IS NULL OR workspace_id = $1)
         ORDER BY workspace_id",
    )
    .bind(workspace)
    .fetch_all(pool)
    .await?;
    let mut rotated = Vec::with_capacity(workspaces.len());
    // ワークスペースごとに確定する（公開を待つ間、ほかのワークスペースの公開を止めないように）
    for workspace_id in workspaces {
        if let Some(r) = rotate_one(pool, keys, workspace_id).await? {
            rotated.push(r);
        }
    }
    Ok(rotated)
}

/// 1つのワークスペースの鍵を入れ替える。公開中の処理の共有のロックが外れるのを待つ。
async fn rotate_one(pool: &PgPool, keys: &KeyRing, workspace_id: Uuid) -> Result<Option<Rotated>> {
    let mut tx = pool.begin().await?;
    let current: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM yomi.signing_keys WHERE workspace_id = $1 AND retired_at IS NULL FOR UPDATE",
    )
    .bind(workspace_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(retired_key_id) = current else {
        // 一覧を取った後にワークスペースが削除された
        return Ok(None);
    };
    sqlx::query(
        "UPDATE yomi.signing_keys SET retired_at = now(), private_key_enc = NULL WHERE id = $1",
    )
    .bind(retired_key_id)
    .execute(&mut *tx)
    .await?;
    let new_key_id = create(&mut *tx, keys, workspace_id)
        .await?
        .context("a new signing key could not be added")?;
    crate::audit::record(
        &mut *tx,
        Some(workspace_id),
        None,
        crate::audit::action::SIGNING_KEYS_ROTATED,
        &[retired_key_id, new_key_id],
    )
    .await?;
    tx.commit().await?;
    Ok(Some(Rotated {
        workspace_id,
        retired_key_id,
        new_key_id,
    }))
}

/// 新しい鍵を作って、使っている鍵にする。すでに使っている鍵があれば何もしない（同時に作ろうとしたとき）。作った鍵のIDを返す。
async fn create<'e>(
    exec: impl sqlx::PgExecutor<'e>,
    keys: &KeyRing,
    workspace_id: Uuid,
) -> Result<Option<Uuid>> {
    let pair =
        Ed25519KeyPair::generate().map_err(|_| anyhow!("generating a signing key failed"))?;
    let pkcs8 = pair
        .to_pkcs8()
        .map_err(|_| anyhow!("encoding a signing key failed"))?;
    let id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO yomi.signing_keys (id, workspace_id, public_key, private_key_enc)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (workspace_id) WHERE retired_at IS NULL DO NOTHING",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(pair.public_key().as_ref())
    .bind(keys.encrypt(pkcs8.as_ref(), &aad(workspace_id, id))?)
    .execute(exec)
    .await?;
    Ok((inserted.rows_affected() == 1).then_some(id))
}

/// 使っている鍵の行（ID、公開鍵、暗号化した秘密鍵）。
type KeyRow = (Uuid, Vec<u8>, Vec<u8>);

const ACTIVE_KEY: &str = "SELECT id, public_key, private_key_enc FROM yomi.signing_keys
     WHERE workspace_id = $1 AND retired_at IS NULL";

fn signer(row: KeyRow, keys: &KeyRing, workspace_id: Uuid) -> Result<Signer> {
    let (key_id, public_key, sealed) = row;
    let pkcs8 = keys.decrypt(&sealed, &aad(workspace_id, key_id))?;
    let pair = Ed25519KeyPair::from_pkcs8(&pkcs8)
        .map_err(|_| anyhow!("the stored signing key of workspace {workspace_id} is not valid"))?;
    // 公開する鍵と署名する鍵の食い違い（DB の書き換えなど）に、署名する前に気づく
    if pair.public_key().as_ref() != public_key.as_slice() {
        bail!("the stored signing key of workspace {workspace_id} does not match its public key");
    }
    Ok(Signer {
        workspace_id,
        key_id,
        pair,
    })
}

/// オブジェクトのキーを辞書順（UTF-8 のバイト順）に並べ、空白を入れずに書いた JSON。
/// `serde_json` の `Map` の並びは機能の有無（`preserve_order`）で変わるので、ここで並べる。
fn canonical_json(mut value: Value) -> Result<String> {
    value.sort_all_objects();
    Ok(serde_json::to_string(&value)?)
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};

    use super::*;

    fn signer() -> Signer {
        Signer {
            workspace_id: Uuid::nil(),
            key_id: Uuid::from_u128(1),
            pair: Ed25519KeyPair::generate().unwrap(),
        }
    }

    #[test]
    fn canonical_json_sorts_keys_and_has_no_spaces() {
        let value = json!({ "b": [1, { "z": true, "a": null }], "a": "x y", "é": 1.5 });
        assert_eq!(
            canonical_json(value).unwrap(),
            r#"{"a":"x y","b":[1,{"a":null,"z":true}],"é":1.5}"#
        );
    }

    #[test]
    fn signature_verifies_with_the_public_key_and_fails_when_changed() {
        let signer = signer();
        let fields = json!({ "title": "題名", "cover": "yomi-media:abc" });
        let Value::Object(fields) = fields else {
            unreachable!()
        };
        let version = Version {
            entry_id: Uuid::from_u128(2),
            locale: "ja",
            number: 3,
            url: "/posts/a",
            published_at: "2026-12-19T00:00:00Z",
            signed_at: "2026-12-19T00:00:00Z",
            fields: &fields,
        };
        let signed = signer.sign(&version).unwrap();
        assert_eq!(signed.key_id, signer.key_id());
        let content: Value = serde_json::from_str(&signed.content).unwrap();
        assert_eq!(content["version"], 3);
        assert_eq!(content["fields"]["cover"], "yomi-media:abc");
        assert_eq!(content["keyId"], Uuid::from_u128(1).to_string());

        let public = UnparsedPublicKey::new(&ED25519, signer.pair.public_key().as_ref().to_vec());
        assert!(
            public
                .verify(signed.content.as_bytes(), &signed.value)
                .is_ok()
        );
        let changed = signed.content.replace("題名", "題名（改）");
        assert!(public.verify(changed.as_bytes(), &signed.value).is_err());
    }

    #[test]
    fn aad_ties_the_key_to_its_workspace_and_row() {
        let ws = Uuid::from_u128(7);
        assert_ne!(aad(ws, Uuid::from_u128(1)), aad(ws, Uuid::from_u128(2)));
        assert_ne!(
            aad(ws, Uuid::from_u128(1)),
            aad(Uuid::from_u128(8), Uuid::from_u128(1))
        );
    }
}
