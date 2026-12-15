-- 組織の入口でのログイン（13-security.md「OIDC/SSO」の「組織の入口」、2026-12-15 の持ち主の判断）。

-- 始めた入口。NULL はインスタンスの入口。戻ってきたときに、同じ入口の戻り先であることを確かめる
ALTER TABLE yomi.oidc_logins
    ADD COLUMN entrance_organization_id uuid REFERENCES yomi.organizations (id) ON DELETE CASCADE;
CREATE INDEX oidc_logins_entrance ON yomi.oidc_logins (entrance_organization_id)
    WHERE entrance_organization_id IS NOT NULL;

-- 組織の入口でログインした端末。新しい端末の通知にだけ使う。
-- パスワードのログインの「知っている端末」（yomi.known_devices）とは分ける。組織の管理者は所属者のログインを偽れるので、
-- 同じ表に入れると、偽のログインで登録した端末から、アカウントの待ち時間を避けてパスワードを試せる。
CREATE TABLE yomi.entrance_devices (
    user_id          uuid NOT NULL REFERENCES yomi.users (id) ON DELETE CASCADE,
    organization_id  uuid NOT NULL REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    device_hash      bytea NOT NULL,
    last_seen_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, organization_id, device_hash)
);
CREATE INDEX entrance_devices_organization ON yomi.entrance_devices (organization_id);
CREATE INDEX entrance_devices_last_seen ON yomi.entrance_devices (last_seen_at);
