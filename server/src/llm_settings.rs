//! LLM の接続設定の上書きの保存（10-llm-and-budget.md「接続設定の単位」）。ワークスペースと組織で同じ形を使う。
//!
//! - 接続先は、サーバーの設定の許可の一覧（`[[llm.allowed_endpoints]]`）の名前で選ぶ。URL は受け付けない（SSRF対策）。
//! - 接続先とAPIキーは必ず組で持つ。モデル名だけの上書きでは、どちらも持たない（上の段の接続先とキーで呼ぶ）。
//! - APIキーは暗号化の鍵で暗号化して持つ（AAD は持ち主のIDと用途。別の行に付け替えても復号できない）。
//!   管理APIは「設定済みか」と「設定した日時」だけを返し、キーそのものは返さない。ログ・監査ログ・エラーにも出さない
//!   （INV-LLM-02、INV-ORG-11）。
//!
//! 上書きを許しているかの確認は、呼び出し側（`workspace_llm`・`organization_llm`）が行う。
//! どの段の値を使うかは `llm_tiers` が決める。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::config::{Config, LlmConfig};
use crate::db::{Ident, InvalidIdent};
use crate::keys::KeyRing;

const RFC3339: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS"Z"'"#;
/// APIキーとモデル名の長さの上限（文字）。
const MAX_KEY_CHARS: usize = 1000;
const MAX_MODEL_CHARS: usize = 200;

/// 上書きの持ち主。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Workspace(Uuid),
    Organization(Uuid),
}

impl Owner {
    pub fn id(self) -> Uuid {
        match self {
            Owner::Workspace(id) | Owner::Organization(id) => id,
        }
    }

    /// 上書きを持つテーブルと、持ち主のIDの列。
    pub fn table(self) -> Result<(Ident, Ident), InvalidIdent> {
        let (table, id) = match self {
            Owner::Workspace(_) => ("workspace_llm", "workspace_id"),
            Owner::Organization(_) => ("organization_llm", "organization_id"),
        };
        Ok((Ident::new(table)?, Ident::new(id)?))
    }

    /// APIキーの暗号化の AAD（持ち主と用途にひも付ける）。
    pub fn key_aad(self) -> Vec<u8> {
        let mut aad = match self {
            Owner::Workspace(_) => b"workspace-llm-key:".to_vec(),
            Owner::Organization(_) => b"organization-llm-key:".to_vec(),
        };
        aad.extend_from_slice(self.id().as_bytes());
        aad
    }
}

/// 選べる接続先の名前（サーバーの設定の許可の一覧）。
pub fn endpoint_names(config: &Config) -> Vec<String> {
    let llm = config.llm.iter();
    llm.flat_map(|l| l.allowed_endpoints.iter().map(|e| e.name.clone()))
        .collect()
}

/// 選べる埋め込みのモデルの名前（サーバーの設定の許可の一覧）。
pub fn embedding_model_names(config: &Config) -> Vec<String> {
    let llm = config.llm.iter();
    llm.flat_map(|l| l.allowed_embedding_models.iter().map(|m| m.model.clone()))
        .collect()
}

/// 管理APIで返す上書き（キーそのものは返さない）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// 接続先の名前（モデル名だけの上書きなら null）。
    pub endpoint: Option<String>,
    pub chat_model: Option<String>,
    pub chat_input_price: Option<f64>,
    pub chat_output_price: Option<f64>,
    /// 埋め込みのモデル（なければ上の段のモデル）。
    pub embedding_model: Option<String>,
    /// 画像を読むモデル（なければ上の段のモデル）。
    pub vision_model: Option<String>,
    pub api_key_set: bool,
    pub api_key_updated_at: Option<String>,
}

type SettingsRow = (
    Option<String>,
    Option<String>,
    Option<f64>,
    Option<f64>,
    Option<String>,
    Option<String>,
    bool,
    Option<String>,
);

/// 保存してある上書きを読む（なければ None）。
pub async fn read(executor: impl sqlx::PgExecutor<'_>, owner: Owner) -> Result<Option<Settings>> {
    let (table, id) = owner.table()?;
    let row: Option<SettingsRow> = sqlx::query_as(crate::sql!(
        "SELECT endpoint, chat_model, chat_input_price, chat_output_price, embedding_model, vision_model,
                api_key IS NOT NULL, to_char(api_key_updated_at AT TIME ZONE 'UTC', {RFC3339})
         FROM yomi.{table} WHERE {id} = $1"
    ))
    .bind(owner.id())
    .fetch_optional(executor)
    .await?;
    Ok(row.map(
        |(
            endpoint,
            chat_model,
            chat_input_price,
            chat_output_price,
            embedding_model,
            vision_model,
            api_key_set,
            api_key_updated_at,
        )| Settings {
            endpoint,
            chat_model,
            chat_input_price,
            chat_output_price,
            embedding_model,
            vision_model,
            api_key_set,
            api_key_updated_at,
        },
    ))
}

/// 管理APIの変更。接続先は名前だけ（URL の項目はない。知らない項目は受け付けない）。
/// 埋め込みのモデルのほかは、送った値に置き換える（なければ外す）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Change {
    /// 接続先の名前。なければ、モデル名だけの上書きにする（保存してあるキーも消す）。
    #[serde(default)]
    pub endpoint: Option<String>,
    /// 新しいキー（なければ、保存してあるキーを使い続ける。接続先を初めて選ぶときと変えるときは必須）。
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub chat_model: Option<String>,
    #[serde(default)]
    pub chat_input_price: Option<f64>,
    #[serde(default)]
    pub chat_output_price: Option<f64>,
    /// 埋め込みのモデル（許可の一覧の名前）。項目がなければ変えない。null で上の段のモデルに戻す。
    #[serde(default, deserialize_with = "present")]
    pub embedding_model: Option<Option<String>>,
    /// 画像を読むモデル（代替テキストの案）。
    #[serde(default)]
    pub vision_model: Option<String>,
}

/// 項目が「ない」ことと「null」を区別する（ない: None、null: Some(None)）。
#[allow(clippy::option_option)] // 「項目なし」と null を区別するため
fn present<'de, D>(d: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(d).map(Some)
}

impl Change {
    /// 変えた項目の名前（監査ログに残す。キーの値は残さない）。
    fn fields(&self) -> Vec<&'static str> {
        let mut out = vec!["endpoint"];
        for (set, name) in [
            (self.api_key.is_some(), "apiKey"),
            (self.chat_model.is_some(), "chatModel"),
            (self.chat_input_price.is_some(), "chatInputPrice"),
            (self.chat_output_price.is_some(), "chatOutputPrice"),
            (self.embedding_model.is_some(), "embeddingModel"),
            (self.vision_model.is_some(), "visionModel"),
        ] {
            if set {
                out.push(name);
            }
        }
        out
    }

    /// 保存してあるものによらない、値の検査。
    fn check(&self, llm: Option<&LlmConfig>) -> Result<(), Rejected> {
        let invalid = |problem: String| Err(Rejected::Invalid(problem));
        if let Some(name) = &self.endpoint
            && !llm.is_some_and(|l| l.allowed_endpoints.iter().any(|e| &e.name == name))
        {
            return Err(Rejected::UnknownEndpoint);
        }
        if self.endpoint.is_none() && self.api_key.is_some() {
            return invalid("`apiKey` needs an `endpoint`".to_owned());
        }
        for (name, value, max) in [
            ("apiKey", &self.api_key, MAX_KEY_CHARS),
            ("chatModel", &self.chat_model, MAX_MODEL_CHARS),
            ("visionModel", &self.vision_model, MAX_MODEL_CHARS),
        ] {
            if let Some(v) = value
                && (v.trim().is_empty()
                    || v.chars().count() > max
                    || v.chars().any(char::is_control))
            {
                return invalid(format!(
                    "`{name}` must be 1 to {max} characters without control characters"
                ));
            }
        }
        let prices = [self.chat_input_price, self.chat_output_price];
        if prices.iter().flatten().any(|p| !p.is_finite() || *p < 0.0) {
            return invalid(
                "`chatInputPrice` and `chatOutputPrice` must be non-negative numbers".to_owned(),
            );
        }
        // 単価は、接続先かチャットのモデルを決めた段のものだけを使う。どちらも決めないなら、書いても使われない
        if self.endpoint.is_none()
            && self.chat_model.is_none()
            && prices.iter().any(Option::is_some)
        {
            return invalid(
                "`chatInputPrice` and `chatOutputPrice` need an `endpoint` or a `chatModel`"
                    .to_owned(),
            );
        }
        Ok(())
    }
}

/// 変更が拒否された理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejected {
    /// 持ち主（組織）がない。
    NotFound,
    /// サーバー管理者が上書きを許していない。
    NotAllowed,
    /// 組織の管理者が、組織のワークスペースの上書きを禁止している。
    ForbiddenByOrganization,
    /// 許可の一覧にない接続先。
    UnknownEndpoint,
    /// 許可の一覧にない埋め込みのモデル。
    UnknownEmbeddingModel,
    /// 値の誤り（説明。キーの値は含めない）。
    Invalid(String),
}

/// 保存してある接続先の名前・埋め込みのモデル・次元数・前に選んでいた埋め込みのモデル。
type Current = (Option<String>, Option<String>, Option<i32>, Vec<String>);

/// 上書きを保存する（なければ作る）。変えた項目の名前（監査ログに残す）を返す。許しているかの確認と、同時の変更を防ぐ行のロックは、呼び出し側が先に済ませる。
pub async fn store(
    conn: &mut PgConnection,
    keys: &KeyRing,
    config: &Config,
    owner: Owner,
    user: Uuid,
    change: &Change,
) -> Result<Result<Vec<&'static str>, Rejected>> {
    let llm = config.llm.as_ref();
    if let Err(rejected) = change.check(llm) {
        return Ok(Err(rejected));
    }
    let (table, id) = owner.table()?;
    let current: Option<Current> = sqlx::query_as(crate::sql!(
        "SELECT endpoint, embedding_model, embedding_dimensions, former_embedding_models FROM yomi.{table} WHERE {id} = $1 FOR UPDATE"
    ))
    .bind(owner.id())
    .fetch_optional(&mut *conn)
    .await?;
    let (current_endpoint, current_embedding, current_dimensions, current_former) =
        current.unwrap_or_default();

    // 保存済みのキーを、入れ直しなしで別の接続先へ送らない
    let keep_key = change.endpoint.is_some() && change.api_key.is_none();
    if keep_key && current_endpoint.is_none() {
        return Ok(Err(Rejected::Invalid(
            "`apiKey` is required the first time".to_owned(),
        )));
    }
    if keep_key && current_endpoint != change.endpoint {
        return Ok(Err(Rejected::Invalid(
            "`apiKey` is required when the endpoint changes".to_owned(),
        )));
    }
    let embedding = match &change.embedding_model {
        None => current_embedding.clone().zip(current_dimensions),
        Some(None) => None,
        Some(Some(name)) => {
            let mut known = llm.iter().flat_map(|l| l.allowed_embedding_models.iter());
            let Some(m) = known.find(|m| &m.model == name) else {
                return Ok(Err(Rejected::UnknownEmbeddingModel));
            };
            Some((m.model.clone(), i32::try_from(m.dimensions)?))
        }
    };
    let (embedding_model, embedding_dimensions) = embedding.unzip();
    let embedding_changed = current_embedding != embedding_model;
    let former = if current_endpoint == change.endpoint {
        former_models(
            current_former,
            current_embedding,
            embedding_model.as_deref(),
        )
    } else {
        Vec::new()
    };
    // モデルを外した後も、前のモデルで検索を続ける間は、何も選んでいない上書きを残せる
    if change.endpoint.is_none()
        && change.chat_model.is_none()
        && change.vision_model.is_none()
        && embedding_model.is_none()
        && former.is_empty()
    {
        return Ok(Err(Rejected::Invalid(
            "choose an `endpoint` or at least one model".to_owned(),
        )));
    }
    let sealed = match &change.api_key {
        Some(k) => Some(keys.encrypt(k.as_bytes(), &owner.key_aad())?),
        None => None,
    };
    sqlx::query(crate::sql!(
        "INSERT INTO yomi.{table} ({id}, api_key_updated_at) VALUES ($1, NULL) ON CONFLICT DO NOTHING"
    ))
    .bind(owner.id())
    .execute(&mut *conn)
    .await?;
    // 接続先を外したらキーも消す。キーを送らなければ、保存してあるキーを使い続ける（上で確かめた）
    sqlx::query(crate::sql!(
        "UPDATE yomi.{table} SET
           endpoint = $2,
           api_key = CASE WHEN $2 IS NULL THEN NULL ELSE COALESCE($3, api_key) END,
           api_key_updated_at = CASE WHEN $2 IS NULL THEN NULL
                                     WHEN $3 IS NULL THEN api_key_updated_at
                                     ELSE now() END,
           chat_model = $4, chat_input_price = $5, chat_output_price = $6, vision_model = $7,
           embedding_model = $8, embedding_dimensions = $9, former_embedding_models = $11,
           updated_by = $10, updated_at = now()
         WHERE {id} = $1"
    ))
    .bind(owner.id())
    .bind(change.endpoint.as_deref())
    .bind(sealed.as_deref())
    .bind(change.chat_model.as_deref().map(str::trim))
    .bind(change.chat_input_price)
    .bind(change.chat_output_price)
    .bind(change.vision_model.as_deref().map(str::trim))
    .bind(embedding_model)
    .bind(embedding_dimensions)
    .bind(user)
    .bind(&former)
    .execute(&mut *conn)
    .await?;
    if embedding_changed {
        forget_embedding_starts(conn, owner).await?;
    }
    let mut fields = change.fields();
    if change.endpoint.is_none() && current_endpoint.is_some() {
        // 接続先を外して、保存してあったキーも消した
        fields.push("apiKey");
    }
    Ok(Ok(fields))
}

/// 同じ接続先のままモデルを変えたときに、前のモデルとして残す名前（切り替えがそろうまで、前のモデルで検索を続ける）。
fn former_models(
    mut former: Vec<String>,
    previous: Option<String>,
    chosen: Option<&str>,
) -> Vec<String> {
    former.extend(previous);
    former.sort();
    former.dedup();
    former.retain(|m| Some(m.as_str()) != chosen);
    former
}

/// 上書きをやめる（上の段の設定に戻す。キーも消す）。消したものがなければ false。
pub async fn remove(conn: &mut PgConnection, owner: Owner) -> Result<bool> {
    let (table, id) = owner.table()?;
    let done = sqlx::query(crate::sql!("DELETE FROM yomi.{table} WHERE {id} = $1"))
        .bind(owner.id())
        .execute(&mut *conn)
        .await?;
    let removed = done.rows_affected() > 0;
    if removed {
        forget_embedding_starts(conn, owner).await?;
    }
    Ok(removed)
}

/// 埋め込みのモデルの選び方が変わったので、切り替えの開始の記録を消す。残すと、後で同じモデルを選び直したときに、
/// 見積もりと開始なしで作り直しが始まる。組織では、自分でモデルを選んでいるワークスペースの記録は残す。
pub async fn forget_embedding_starts(conn: &mut PgConnection, owner: Owner) -> Result<()> {
    let sql = match owner {
        Owner::Workspace(_) => {
            "DELETE FROM yomi.workspace_embedding_switch WHERE workspace_id = $1"
        }
        Owner::Organization(_) => {
            "DELETE FROM yomi.workspace_embedding_switch s USING yomi.workspaces w
             WHERE w.id = s.workspace_id AND w.organization_id = $1
               AND NOT EXISTS (SELECT 1 FROM yomi.workspace_llm l
                               WHERE l.workspace_id = w.id AND l.embedding_model IS NOT NULL)"
        }
    };
    sqlx::query(sql).bind(owner.id()).execute(conn).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(json: &str) -> Change {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn changes_have_no_url_field_and_audit_names_only() {
        let c = change(r#"{"endpoint":"mock","apiKey":"sk-secret","chatModel":"m"}"#);
        assert_eq!(c.fields(), vec!["endpoint", "apiKey", "chatModel"]);
        // URL を直接渡す項目はない
        assert!(
            serde_json::from_str::<Change>(
                r#"{"endpoint":"mock","baseUrl":"http://169.254.169.254"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn keys_and_prices_need_what_they_belong_to() {
        assert_eq!(change(r#"{"chatModel":"m"}"#).check(None), Ok(()));
        assert_eq!(
            change(r#"{"chatModel":"m","chatInputPrice":1}"#).check(None),
            Ok(())
        );
        for body in [
            r#"{"chatModel":"m","apiKey":"k"}"#,
            r#"{"visionModel":"m","chatInputPrice":1}"#,
            r#"{"chatModel":" "}"#,
            r#"{"chatModel":"m","chatInputPrice":-1}"#,
        ] {
            assert!(
                matches!(change(body).check(None), Err(Rejected::Invalid(_))),
                "{body}"
            );
        }
        assert_eq!(
            change(r#"{"endpoint":"mock","apiKey":"k"}"#).check(None),
            Err(Rejected::UnknownEndpoint)
        );
    }

    #[test]
    fn keys_are_bound_to_the_owner() {
        let id = Uuid::new_v4();
        let workspace = Owner::Workspace(id).key_aad();
        assert_ne!(workspace, Owner::Workspace(Uuid::new_v4()).key_aad());
        assert_ne!(workspace, Owner::Organization(id).key_aad());
        assert!(workspace.starts_with(b"workspace-llm-key:"));
    }

    #[test]
    fn former_models_exclude_the_chosen_one() {
        let former = |list: &[&str], previous: Option<&str>, chosen| {
            let list = list.iter().map(|m| (*m).to_owned()).collect();
            former_models(list, previous.map(str::to_owned), chosen)
        };
        assert_eq!(former(&[], Some("a"), Some("b")), ["a"]);
        assert_eq!(former(&["a"], Some("b"), None), ["a", "b"]);
        // 前のモデルに戻したら、外したモデルのほうを残す
        assert_eq!(former(&["a"], Some("b"), Some("a")), ["b"]);
        assert!(former(&[], Some("a"), Some("a")).is_empty());
    }
}
