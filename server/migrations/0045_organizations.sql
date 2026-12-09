-- 組織（11-permissions-and-audit.md「組織」、2026-11-25）。ワークスペースの上に置く層。
-- すべてのワークスペースは、どれか1つの組織に属する（別の組織に移す操作は作らない）。
-- 導入のときに「既定の組織」を作り、今あるワークスペースと所属者をそこに入れる。

CREATE TABLE yomi.organizations (
    id          uuid PRIMARY KEY,
    -- 組織の入口（/admin/login?org=<slug>）で使う。サーバー管理者が変えられ、古い値は使えなくなる（Q12）
    slug        text NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$'),
    name        text NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
    -- 既定の組織（インスタンスのIdPのJITで作った利用者の所属先。Q13）。ちょうど1つ
    is_default  boolean NOT NULL DEFAULT false,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX organizations_one_default ON yomi.organizations ((true)) WHERE is_default;

INSERT INTO yomi.organizations (id, slug, name, is_default)
VALUES (gen_random_uuid(), 'default', 'Default', true);

-- 組織の所属者（Q1）。ワークスペースの所属は、組織の所属を前提にする（下の memberships の外部キー）。
-- 組織から外すと、その組織のワークスペースの所属も外れる（Q16。外部キーの ON DELETE CASCADE）。
CREATE TABLE yomi.organization_members (
    organization_id  uuid NOT NULL REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    user_id          uuid NOT NULL REFERENCES yomi.users (id) ON DELETE CASCADE,
    created_at       timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (organization_id, user_id)
);
CREATE INDEX organization_members_user ON yomi.organization_members (user_id);

-- 組織の管理者（Q1）。組織の所属者でなければならず、所属から外れると管理者でもなくなる。
CREATE TABLE yomi.organization_admins (
    organization_id  uuid NOT NULL,
    user_id          uuid NOT NULL,
    created_at       timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (organization_id, user_id),
    FOREIGN KEY (organization_id, user_id)
        REFERENCES yomi.organization_members (organization_id, user_id) ON DELETE CASCADE
);
CREATE INDEX organization_admins_user ON yomi.organization_admins (user_id);

-- ワークスペースの組織。組織の削除は、その組織のワークスペースをすべて消してから行う（Q15）ので、CASCADE にしない。
ALTER TABLE yomi.workspaces ADD COLUMN organization_id uuid REFERENCES yomi.organizations (id);
UPDATE yomi.workspaces SET organization_id = (SELECT id FROM yomi.organizations WHERE is_default);
ALTER TABLE yomi.workspaces ALTER COLUMN organization_id SET NOT NULL;
CREATE INDEX workspaces_organization ON yomi.workspaces (organization_id);
-- 所属の外部キーの参照先（ワークスペースとその組織の組）
ALTER TABLE yomi.workspaces ADD CONSTRAINT workspaces_id_organization UNIQUE (id, organization_id);

-- 今あるワークスペースの所属者を、既定の組織の所属者にする
INSERT INTO yomi.organization_members (organization_id, user_id)
SELECT DISTINCT w.organization_id, m.user_id
FROM yomi.memberships m JOIN yomi.workspaces w ON w.id = m.workspace_id;

-- 最初のサーバー管理者を、既定の組織の管理者にする（11-permissions-and-audit.md「組織とワークスペース」）。
-- まだいなければ、create-server-admin で最初のサーバー管理者を作るときに付ける。
INSERT INTO yomi.organization_members (organization_id, user_id)
SELECT o.id, u.id FROM yomi.organizations o,
    (SELECT id FROM yomi.users WHERE is_server_admin ORDER BY created_at, id LIMIT 1) u
WHERE o.is_default
ON CONFLICT DO NOTHING;
INSERT INTO yomi.organization_admins (organization_id, user_id)
SELECT o.id, u.id FROM yomi.organizations o,
    (SELECT id FROM yomi.users WHERE is_server_admin ORDER BY created_at, id LIMIT 1) u
WHERE o.is_default;

-- ワークスペースの所属に組織を持たせ、組織の所属がなければ入れられないようにする（Q1）。
-- 組織は所属の行から辿れるワークスペースの組織と必ず一致する（workspaces_id_organization への外部キー）。
ALTER TABLE yomi.memberships ADD COLUMN organization_id uuid;
UPDATE yomi.memberships m SET organization_id = w.organization_id
FROM yomi.workspaces w WHERE w.id = m.workspace_id;
ALTER TABLE yomi.memberships ALTER COLUMN organization_id SET NOT NULL;
ALTER TABLE yomi.memberships
    ADD CONSTRAINT memberships_workspace_organization
        FOREIGN KEY (workspace_id, organization_id)
        REFERENCES yomi.workspaces (id, organization_id) ON DELETE CASCADE,
    ADD CONSTRAINT memberships_organization_member
        FOREIGN KEY (organization_id, user_id)
        REFERENCES yomi.organization_members (organization_id, user_id) ON DELETE CASCADE;
