-- 組織ごとのOIDCの接続先と、組織に割り当てたJITのドメイン（13-security.md「OIDC/SSO」の「組織の入口」、2026-12-15）。

-- 接続先は組織ごとに1つ。設定するのは組織の管理者。
-- client_secret は、暗号化の鍵で暗号化した値（AAD は組織IDと用途）。後から読み出させない。
CREATE TABLE yomi.organization_oidc (
    organization_id  uuid PRIMARY KEY REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    issuer           text NOT NULL,
    client_id        text NOT NULL,
    client_secret    bytea NOT NULL CHECK (octet_length(client_secret) > 0),
    updated_by       uuid REFERENCES yomi.users (id) ON DELETE SET NULL,
    updated_at       timestamptz NOT NULL DEFAULT now()
);

-- JITのドメインは、サーバー管理者だけが組織に割り当てる。1つのドメインは1つの組織にだけ割り当てられる（主キー）。
-- 照合は完全一致（サブドメインは含めない）。小文字で保存する。
CREATE TABLE yomi.organization_jit_domains (
    domain           text PRIMARY KEY CHECK (domain = lower(domain)),
    organization_id  uuid NOT NULL REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    assigned_by      uuid REFERENCES yomi.users (id) ON DELETE SET NULL,
    assigned_at      timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX organization_jit_domains_organization ON yomi.organization_jit_domains (organization_id);
