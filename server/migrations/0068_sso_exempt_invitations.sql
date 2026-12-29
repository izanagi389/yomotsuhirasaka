-- SSO必須の例外に指定する招待（13-security.md「OIDC/SSO」の「SSO必須」、INV-ORG-18、2026-12-28）。
-- 承諾すると所属と同時に、この時刻までの例外になる。NULL なら例外にしない。組織への招待だけに付けられる。
ALTER TABLE yomi.invitations
    ADD COLUMN sso_exempt_until timestamptz,
    ADD CONSTRAINT invitations_exempt_only_in_organization
        CHECK (sso_exempt_until IS NULL OR workspace_id IS NULL);
