-- どの組織の入口で作られたか（13-security.md「組織のセッション」、INV-ORG-12）。
-- 組織の入口（その組織のOIDCの接続先）でログインしたセッションと、そこで作ったものに、入口の組織を記録する。
-- NULL は、インスタンスの入口（パスワード、インスタンスのOIDC）。組織への所属の記録（organization_members）とは別のもの:
-- 同じ人でも、どの入口でログインしたかで、届く範囲が変わる。
ALTER TABLE yomi.sessions
    ADD COLUMN entrance_organization_id uuid REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    -- 組織の入口は、いつもOIDCでのログイン
    ADD CONSTRAINT sessions_entrance_is_oidc CHECK (entrance_organization_id IS NULL OR auth_method = 'oidc');
ALTER TABLE yomi.personal_tokens
    ADD COLUMN entrance_organization_id uuid REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    -- デプロイの範囲のトークンは、入口の組織のものだけ
    ADD CONSTRAINT personal_tokens_deploy_within_entrance
        CHECK (entrance_organization_id IS NULL OR organization_id IS NULL OR organization_id = entrance_organization_id);
-- ひも付けは入口ごとに別のもの。組織の発行者がインスタンスや別の組織の発行者と同じでも、互いに影響しない
ALTER TABLE yomi.external_identities
    ADD COLUMN entrance_organization_id uuid REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    DROP CONSTRAINT external_identities_issuer_subject_key,
    DROP CONSTRAINT external_identities_one_per_issuer,
    ADD CONSTRAINT external_identities_one_user
        UNIQUE NULLS NOT DISTINCT (issuer, subject, entrance_organization_id),
    ADD CONSTRAINT external_identities_one_per_issuer
        UNIQUE NULLS NOT DISTINCT (user_id, issuer, entrance_organization_id);
-- 履歴は、組織が消えても本人の記録として残す
ALTER TABLE yomi.login_history
    ADD COLUMN entrance_organization_id uuid REFERENCES yomi.organizations (id) ON DELETE SET NULL;

-- 組織を消すときに、参照を探すため
CREATE INDEX sessions_entrance ON yomi.sessions (entrance_organization_id) WHERE entrance_organization_id IS NOT NULL;
CREATE INDEX personal_tokens_entrance ON yomi.personal_tokens (entrance_organization_id) WHERE entrance_organization_id IS NOT NULL;
CREATE INDEX external_identities_entrance ON yomi.external_identities (entrance_organization_id) WHERE entrance_organization_id IS NOT NULL;
CREATE INDEX login_history_entrance ON yomi.login_history (entrance_organization_id) WHERE entrance_organization_id IS NOT NULL;
