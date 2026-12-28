-- 組織のSSO必須（13-security.md「OIDC/SSO」の「SSO必須」、2026-12-28）。
-- 有効にした時刻。NULL なら必須にしていない。接続先の行に置くので、接続先のない組織は必須にできない。
ALTER TABLE yomi.organization_oidc ADD COLUMN sso_required_since timestamptz;

-- リクエストのたびに、必須の組織だけを読む
CREATE INDEX organization_oidc_sso_required ON yomi.organization_oidc (organization_id)
    WHERE sso_required_since IS NOT NULL;
