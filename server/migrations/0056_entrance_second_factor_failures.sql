-- 組織の入口のセッションでの、再認証（TOTP・復旧コード・パスキー）の失敗。利用者と入口の組織の組ごとに数える
-- （13-security.md「組織のセッション」、2026-12-15 の持ち主の判断）。
-- 組織の管理者は、自分のIdPで所属者のログインを偽れる。アカウントの失敗（yomi.users の second_factor_*）に数えると、
-- 失敗を送り続けるだけで、本人のほかの手段でのログインまで止められる。
-- セッションごとには数えない（ログインし直すたびに数え直しになり、コードを総当たりできる）。
-- 組織から外しても行は残す（外して入れ直すことで、数え直しにさせない）。
CREATE TABLE yomi.entrance_second_factor_failures (
    user_id          uuid NOT NULL REFERENCES yomi.users (id) ON DELETE CASCADE,
    organization_id  uuid NOT NULL REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    failed_count     integer NOT NULL,
    blocked_until    timestamptz,
    PRIMARY KEY (user_id, organization_id)
);
CREATE INDEX entrance_second_factor_failures_organization
    ON yomi.entrance_second_factor_failures (organization_id);
