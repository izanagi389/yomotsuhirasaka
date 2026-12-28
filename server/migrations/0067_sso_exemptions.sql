-- 組織のSSO必須の例外（13-security.md「OIDC/SSO」の「SSO必須」、INV-ORG-14・16、2026-12-28）。
-- 期限は必須。組織から外れると、指定も消える（入り直しても、もう一度指定するまで例外にならない）。
CREATE TABLE yomi.sso_exemptions (
    organization_id  uuid NOT NULL,
    user_id          uuid NOT NULL,
    -- 指定した時刻。延長では変えず、期限が切れた後の指定では新しくする。これより前に発行した個人トークンは使えない
    designated_at    timestamptz NOT NULL,
    expires_at       timestamptz NOT NULL,
    PRIMARY KEY (organization_id, user_id),
    FOREIGN KEY (organization_id, user_id)
        REFERENCES yomi.organization_members (organization_id, user_id) ON DELETE CASCADE
);
CREATE INDEX sso_exemptions_user ON yomi.sso_exemptions (user_id);

-- CMS側のパスキーで一度でも本人を確かめたセッションと、そのようなセッションから発行した個人トークン。
-- 例外の人は、これが真のときだけ届く。パスキーを足す・外す前の確認にも使う。これまでのセッションとトークンは、確かめていないものとして扱う
ALTER TABLE yomi.sessions ADD COLUMN passkey_confirmed boolean NOT NULL DEFAULT false;
ALTER TABLE yomi.personal_tokens ADD COLUMN passkey_confirmed boolean NOT NULL DEFAULT false;
