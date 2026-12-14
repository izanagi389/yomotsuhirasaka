//! LLM の接続設定の3段の引き継ぎ（10-llm-and-budget.md「接続設定の単位」の「組織」、2026-12-13、INV-ORG-11）。
//!
//! 項目ごとに、ワークスペース → 組織 → インスタンスの順に引き継ぐ。
//! - 接続先とAPIキーは必ず組で、同じ段のものを使う。
//! - 回答の単価は、接続先かチャットのモデルを決めた、いちばん下の段のものを使う。その段に単価がなければ費用を出さない
//!   （上の段の単価は、別のモデルの値段なので使わない）。
//! - 上書きを許されていない段、組織の管理者が禁止したワークスペースの段、許可の一覧から消えた接続先の段は使わない。

use anyhow::{Result, anyhow};
use sqlx::PgPool;
use uuid::Uuid;

use crate::config::{AllowedEmbeddingModel, LlmConfig, NextEmbeddingConfig};
use crate::keys::KeyRing;
use crate::llm_settings::Owner;

/// 1つの段の上書き（なければその段は値を決めていない）。
#[derive(Debug, Clone)]
pub struct Tier {
    pub owner: Owner,
    /// 接続先の名前と、暗号化したAPIキー。
    connection: Option<(String, Vec<u8>)>,
    pub chat_model: Option<String>,
    pub vision_model: Option<String>,
    /// 回答の単価（100万トークンあたり、入力・出力）。
    prices: (Option<f64>, Option<f64>),
    pub embedding_model: Option<String>,
    /// 今の接続先のままで、前に選んでいた埋め込みのモデル。
    former_embedding_models: Vec<String>,
}

impl Tier {
    /// 接続先の名前（モデル名だけの上書きなら None）。
    pub fn endpoint(&self) -> Option<&str> {
        self.connection.as_ref().map(|(name, _)| name.as_str())
    }
}

/// 呼び出しに使う接続先。
pub struct Connection {
    pub base_url: String,
    pub api_key: String,
    /// 接続先の名前（インスタンスの設定なら空）。
    pub endpoint: String,
}

/// 効いている上書きの段（下の段から。インスタンスの設定は含まない）。
#[derive(Debug, Clone)]
pub struct Tiers {
    active: Vec<Tier>,
    skipped: Vec<Owner>,
}

type Row = (
    Uuid,
    bool,
    Option<String>,
    Option<Vec<u8>>,
    Option<String>,
    Option<String>,
    Option<f64>,
    Option<f64>,
    Option<String>,
    Vec<String>,
);

impl Tiers {
    /// ワークスペースに効く段を読む。組織の段は、そのワークスペースの組織のものだけ。
    pub async fn load(pool: &PgPool, base: &LlmConfig, workspace: Uuid) -> Result<Self> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT l.workspace_id, false AS is_organization, l.endpoint, l.api_key, l.chat_model, l.vision_model,
                    l.chat_input_price, l.chat_output_price, l.embedding_model,
                    l.former_embedding_models
             FROM yomi.workspace_llm l
             JOIN yomi.workspace_limits m ON m.workspace_id = l.workspace_id
             JOIN yomi.workspaces w ON w.id = l.workspace_id
             JOIN yomi.organizations o ON o.id = w.organization_id
             WHERE l.workspace_id = $1 AND m.llm_override AND NOT o.workspace_llm_forbidden
             UNION ALL
             SELECT l.organization_id, true, l.endpoint, l.api_key, l.chat_model, l.vision_model,
                    l.chat_input_price, l.chat_output_price, l.embedding_model,
                    l.former_embedding_models
             FROM yomi.organization_llm l
             JOIN yomi.organizations o ON o.id = l.organization_id
             JOIN yomi.workspaces w ON w.organization_id = o.id
             WHERE w.id = $1 AND o.llm_override
             ORDER BY is_organization",
        )
        .bind(workspace)
        .fetch_all(pool)
        .await?;
        let tiers = rows.into_iter().map(
            |(
                id,
                organization,
                endpoint,
                key,
                chat_model,
                vision_model,
                input,
                output,
                embedding_model,
                former_embedding_models,
            )| Tier {
                owner: if organization {
                    Owner::Organization(id)
                } else {
                    Owner::Workspace(id)
                },
                connection: endpoint.zip(key),
                chat_model,
                vision_model,
                prices: (input, output),
                embedding_model,
                former_embedding_models,
            },
        );
        Ok(Self::usable(tiers.collect(), base))
    }

    /// 接続先が許可の一覧にある段だけを残す（モデル名だけの段は、上の段の接続先を使うので残す）。
    fn usable(tiers: Vec<Tier>, base: &LlmConfig) -> Self {
        let (active, skipped): (Vec<Tier>, Vec<Tier>) = tiers.into_iter().partition(|tier| {
            tier.endpoint()
                .is_none_or(|name| base.allowed_endpoints.iter().any(|e| e.name == name))
        });
        Self {
            active,
            skipped: skipped.into_iter().map(|t| t.owner).collect(),
        }
    }

    /// 接続先が許可の一覧から消えたので、使わない段。
    pub fn skipped(&self) -> &[Owner] {
        &self.skipped
    }

    pub fn workspace(&self) -> Option<&Tier> {
        self.active
            .iter()
            .find(|t| matches!(t.owner, Owner::Workspace(_)))
    }

    pub fn organization(&self) -> Option<&Tier> {
        self.active
            .iter()
            .find(|t| matches!(t.owner, Owner::Organization(_)))
    }

    pub fn chat_model(&self, base: &LlmConfig) -> Option<String> {
        let own = self.active.iter().find_map(|t| t.chat_model.clone());
        own.or_else(|| base.chat_model.clone())
    }

    pub fn vision_model(&self, base: &LlmConfig) -> Option<String> {
        let own = self.active.iter().find_map(|t| t.vision_model.clone());
        own.or_else(|| base.vision_model.clone())
    }

    /// 回答の単価（100万トークンあたり、入力・出力）。
    pub fn chat_prices(&self, base: &LlmConfig) -> (Option<f64>, Option<f64>) {
        self.active
            .iter()
            .find(|t| t.connection.is_some() || t.chat_model.is_some())
            .map_or(
                (
                    base.chat_input_price_per_million_tokens,
                    base.chat_output_price_per_million_tokens,
                ),
                |t| t.prices,
            )
    }

    /// 呼び出しに使う接続先とキー。接続先を決めた、いちばん下の段の組（なければインスタンスの設定）。
    pub fn connection(&self, base: &LlmConfig, keys: &KeyRing) -> Result<Connection> {
        Self::connection_of(&self.active, base, keys)
    }

    fn connection_of(tiers: &[Tier], base: &LlmConfig, keys: &KeyRing) -> Result<Connection> {
        let chosen = tiers
            .iter()
            .find_map(|t| t.connection.as_ref().map(|c| (t.owner, c)));
        let Some((owner, (name, sealed))) = chosen else {
            return Ok(Connection {
                base_url: base.base_url.clone(),
                api_key: base.api_key.clone(),
                endpoint: String::new(),
            });
        };
        let allowed = base
            .allowed_endpoints
            .iter()
            .find(|e| &e.name == name)
            .ok_or_else(|| anyhow!("the LLM endpoint of an override is not allowed"))?;
        let key = keys
            .decrypt(sealed, &owner.key_aad())
            .map_err(|_| anyhow!("the API key of an LLM override could not be decrypted"))?;
        Ok(Connection {
            base_url: allowed.base_url.clone(),
            api_key: String::from_utf8(key)
                .map_err(|_| anyhow!("the API key of an LLM override is not text"))?,
            endpoint: name.clone(),
        })
    }

    /// 埋め込みのモデルを決めた段（許可の一覧にあるモデルを選んだ、いちばん下の段。なければ None）。
    pub fn embedding_owner(&self, base: &LlmConfig) -> Option<(Owner, AllowedEmbeddingModel)> {
        self.embedding_tier(base)
            .map(|(i, model)| (self.active[i].owner, model.clone()))
    }

    fn embedding_tier<'a>(
        &self,
        base: &'a LlmConfig,
    ) -> Option<(usize, &'a AllowedEmbeddingModel)> {
        self.active
            .iter()
            .enumerate()
            .find_map(|(i, t)| Some((i, allowed_embedding(base, t.embedding_model.as_deref()?)?)))
    }

    /// 決めた段のモデルの接続先。モデルを決めた段から上で探す: 組織が選んだモデルは、ワークスペースが自分の接続先を
    /// 決めていても、組織の接続先とキーで呼ぶ（ワークスペースの接続先に、そのモデルがあるとは限らない）。
    pub fn embedding(
        &self,
        base: &LlmConfig,
        keys: &KeyRing,
    ) -> Result<Option<(Owner, NextEmbeddingConfig)>> {
        let Some((i, model)) = self.embedding_tier(base) else {
            return Ok(None);
        };
        let connection = Self::connection_of(&self.active[i..], base, keys)?;
        Ok(Some((
            self.active[i].owner,
            embedding_config(model, connection),
        )))
    }

    /// どれかの段が今か前に選んでいて、その段の接続先で呼べるモデル。下の段がモデルを選んでも・外しても、
    /// 切り替えがそろうまで、上の段のモデルや前のモデルで検索を続けるため。
    pub fn callable_embeddings(
        &self,
        base: &LlmConfig,
        keys: &KeyRing,
    ) -> Result<Vec<NextEmbeddingConfig>> {
        let mut out = Vec::new();
        for (i, tier) in self.active.iter().enumerate() {
            let names = tier.embedding_model.iter();
            for name in names.chain(&tier.former_embedding_models) {
                if let Some(model) = allowed_embedding(base, name) {
                    let connection = Self::connection_of(&self.active[i..], base, keys)?;
                    out.push(embedding_config(model, connection));
                }
            }
        }
        Ok(out)
    }
}

fn allowed_embedding<'a>(base: &'a LlmConfig, name: &str) -> Option<&'a AllowedEmbeddingModel> {
    base.allowed_embedding_models
        .iter()
        .find(|m| m.model == name)
}

fn embedding_config(model: &AllowedEmbeddingModel, connection: Connection) -> NextEmbeddingConfig {
    NextEmbeddingConfig {
        model: model.model.clone(),
        dimensions: model.dimensions,
        base_url: Some(connection.base_url),
        api_key: Some(connection.api_key),
        embedding_price_per_million_tokens: model.embedding_price_per_million_tokens,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AllowedEndpoint;

    fn base() -> LlmConfig {
        toml::from_str(
            r#"
            base_url = "https://llm.example.test/v1"
            api_key = "instance-key"
            embedding_model = "embed"
            embedding_dimensions = 8
            chat_model = "instance-chat"
            vision_model = "instance-vision"
            chat_input_price_per_million_tokens = 1.0
            chat_output_price_per_million_tokens = 2.0
            "#,
        )
        .map(|llm: LlmConfig| LlmConfig {
            allowed_endpoints: ["a", "b"]
                .map(|name| AllowedEndpoint {
                    name: name.into(),
                    base_url: format!("https://{name}.example.test/v1"),
                })
                .into(),
            ..llm
        })
        .unwrap()
    }

    fn tier(owner: Owner, endpoint: Option<&str>, chat_model: Option<&str>) -> Tier {
        Tier {
            owner,
            connection: endpoint.map(|e| (e.to_owned(), vec![0; 4])),
            chat_model: chat_model.map(str::to_owned),
            vision_model: None,
            prices: (None, None),
            embedding_model: None,
            former_embedding_models: Vec::new(),
        }
    }

    fn workspace(endpoint: Option<&str>, chat_model: Option<&str>) -> Tier {
        tier(Owner::Workspace(Uuid::nil()), endpoint, chat_model)
    }

    fn organization(endpoint: Option<&str>, chat_model: Option<&str>) -> Tier {
        Tier {
            vision_model: Some("org-vision".into()),
            prices: (Some(3.0), Some(4.0)),
            ..tier(Owner::Organization(Uuid::nil()), endpoint, chat_model)
        }
    }

    #[test]
    fn each_item_comes_from_the_lowest_tier_that_sets_it() {
        let base = base();
        let none = Tiers::usable(Vec::new(), &base);
        assert!(none.workspace().is_none() && none.organization().is_none());
        assert_eq!(none.chat_model(&base).as_deref(), Some("instance-chat"));
        assert_eq!(none.chat_prices(&base), (Some(1.0), Some(2.0)));

        let both = Tiers::usable(
            vec![
                workspace(None, Some("ws-chat")),
                organization(Some("a"), Some("org-chat")),
            ],
            &base,
        );
        assert_eq!(both.chat_model(&base).as_deref(), Some("ws-chat"));
        assert_eq!(both.vision_model(&base).as_deref(), Some("org-vision"));
        // ワークスペースがモデルを決めて単価を書いていないので、費用は出さない（組織の単価は別のモデルの値段）
        assert_eq!(both.chat_prices(&base), (None, None));
    }

    #[test]
    fn prices_skip_tiers_that_set_neither_the_endpoint_nor_the_chat_model() {
        let base = base();
        let mut vision_only = workspace(None, None);
        vision_only.vision_model = Some("ws-vision".into());
        let tiers = Tiers::usable(vec![vision_only, organization(Some("a"), None)], &base);
        assert_eq!(tiers.chat_prices(&base), (Some(3.0), Some(4.0)));
        assert_eq!(tiers.vision_model(&base).as_deref(), Some("ws-vision"));
    }

    #[test]
    fn tiers_with_an_endpoint_that_is_no_longer_allowed_are_skipped_entirely() {
        let base = base();
        let tiers = Tiers::usable(
            vec![
                workspace(Some("gone"), Some("ws-chat")),
                organization(Some("b"), Some("org-chat")),
            ],
            &base,
        );
        assert!(tiers.workspace().is_none());
        assert_eq!(tiers.chat_model(&base).as_deref(), Some("org-chat"));
        assert_eq!(tiers.organization().and_then(Tier::endpoint), Some("b"));
    }
}
