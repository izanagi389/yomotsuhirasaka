-- 組織の管理（11-permissions-and-audit.md「組織」、M5 手順6）。
-- サーバー管理者が組織を作り・消し、組織の管理者が組織の中にワークスペースを作り・消し、所属者を招待する。

-- ワークスペースの数の上限（サーバー管理者が決める。NULL は上限なし。INV-ORG-03）。
-- 削除を始めた組織には、ワークスペースを作らない（削除は、ワークスペースをすべて消してから組織の行を消す。Q15）。
ALTER TABLE yomi.organizations
    ADD COLUMN max_workspaces integer CHECK (max_workspaces >= 0),
    ADD COLUMN deleting_at    timestamptz;

-- 組織への招待。ワークスペースを決めない招待（組織の所属だけ）も作れるようにする。
-- ワークスペースへの招待も組織を持ち、承諾すると組織にも所属させる（Q7）。
ALTER TABLE yomi.invitations ADD COLUMN organization_id uuid REFERENCES yomi.organizations (id) ON DELETE CASCADE;
UPDATE yomi.invitations i SET organization_id = w.organization_id
FROM yomi.workspaces w WHERE w.id = i.workspace_id;
ALTER TABLE yomi.invitations
    ALTER COLUMN organization_id SET NOT NULL,
    ALTER COLUMN workspace_id DROP NOT NULL,
    ALTER COLUMN role DROP NOT NULL,
    -- ワークスペースへの招待にだけロールがある
    ADD CONSTRAINT invitations_role_with_workspace CHECK ((workspace_id IS NULL) = (role IS NULL)),
    -- ワークスペースの組織と、招待の組織は同じ
    ADD CONSTRAINT invitations_workspace_organization
        FOREIGN KEY (workspace_id, organization_id)
        REFERENCES yomi.workspaces (id, organization_id) ON DELETE CASCADE;
CREATE INDEX invitations_pending_organization ON yomi.invitations (organization_id)
    WHERE workspace_id IS NULL AND accepted_at IS NULL AND revoked_at IS NULL;
