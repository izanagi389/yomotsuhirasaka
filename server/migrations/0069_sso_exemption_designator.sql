-- SSO必須の例外を最後に決めた人（指定・延長・短縮した人。招待で例外になったときは、招待した人。2026-12-29）。
-- 一覧に出し、管理者を外すときに、その人が決めた例外を見直せるようにする。
-- NULL は、記録を始める前の指定か、アカウントが消えた人。
ALTER TABLE yomi.sso_exemptions
    ADD COLUMN designated_by uuid REFERENCES yomi.users (id) ON DELETE SET NULL;
