-- 組織の LLM の接続設定の上書き（10-llm-and-budget.md「接続設定の単位」の「組織」、2026-12-13、INV-ORG-11）。
-- 項目ごとに、ワークスペース → 組織 → インスタンスの順に引き継ぐ。
-- - llm_override: サーバー管理者が、組織の上書きを許しているか。既定は許さない。取り消したら organization_llm を消す。
-- - workspace_llm_forbidden: 組織の管理者が、組織のワークスペースの上書きをまとめて禁止しているか。既定は禁止しない。
--   禁止したら、組織のワークスペースの workspace_llm を消す。
ALTER TABLE yomi.organizations
    ADD COLUMN llm_override            boolean NOT NULL DEFAULT false,
    ADD COLUMN workspace_llm_forbidden boolean NOT NULL DEFAULT false;

-- 列の意味は workspace_llm と同じ。api_key は、暗号化の鍵で暗号化した値（AAD は組織IDと用途）。
-- 接続先とAPIキーは必ず組で持つ。モデル名だけの上書きでは、どちらも NULL（上の段の接続先とキーで呼ぶ）。
CREATE TABLE yomi.organization_llm (
    organization_id       uuid PRIMARY KEY REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    endpoint              text,
    api_key               bytea,
    api_key_updated_at    timestamptz,
    chat_model            text,
    chat_input_price      double precision CHECK (chat_input_price >= 0),
    chat_output_price     double precision CHECK (chat_output_price >= 0),
    vision_model          text,
    embedding_model       text,
    embedding_dimensions  integer CHECK (embedding_dimensions BETWEEN 1 AND 2000),
    updated_by            uuid REFERENCES yomi.users (id) ON DELETE SET NULL,
    updated_at            timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT organization_llm_connection CHECK (
        (endpoint IS NULL) = (api_key IS NULL) AND (endpoint IS NULL) = (api_key_updated_at IS NULL)
    ),
    CONSTRAINT organization_llm_embedding_pair CHECK ((embedding_model IS NULL) = (embedding_dimensions IS NULL))
);

-- ワークスペースも、モデル名だけを上書きできるようにする。
-- api_key_updated_at の既定値は残す（サーバーを順に入れ替える間、古い版の保存が既定値に頼る）。
ALTER TABLE yomi.workspace_llm
    ALTER COLUMN endpoint DROP NOT NULL,
    ALTER COLUMN api_key DROP NOT NULL,
    ALTER COLUMN api_key_updated_at DROP NOT NULL,
    ADD CONSTRAINT workspace_llm_connection CHECK (
        (endpoint IS NULL) = (api_key IS NULL) AND (endpoint IS NULL) = (api_key_updated_at IS NULL)
    );
