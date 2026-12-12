-- テンプレートを組織の持ち物にする（11-permissions-and-audit.md「組織のテンプレート」、2026-12-11 の持ち主の判断）。
-- 名前は組織の中で重ならなければよい。ワークスペースが使えるのは、自分の組織のテンプレートだけ。

ALTER TABLE yomi.templates
    ADD COLUMN organization_id uuid REFERENCES yomi.organizations (id) ON DELETE CASCADE;

-- 今あるテンプレートは既定の組織の持ち物にする
UPDATE yomi.templates SET organization_id = (SELECT id FROM yomi.organizations WHERE is_default);

ALTER TABLE yomi.templates ALTER COLUMN organization_id SET NOT NULL;
ALTER TABLE yomi.templates DROP CONSTRAINT templates_pkey;
ALTER TABLE yomi.templates ADD PRIMARY KEY (organization_id, name);

-- 既定の組織以外のワークスペースが使っているテンプレートは、その組織ごとに同じ名前で複製する
INSERT INTO yomi.templates (organization_id, name, manifest, deployed_by, deployed_at)
SELECT DISTINCT w.organization_id, t.name, t.manifest, t.deployed_by, t.deployed_at
FROM yomi.workspaces w
JOIN yomi.templates t ON t.name = w.template
WHERE w.organization_id <> t.organization_id;

-- デプロイの範囲の個人トークンは、発行のときに組織を1つ選ぶ（13-security.md「デプロイ」）。
-- 今あるデプロイの範囲のトークンは、既定の組織を選んだものとして扱う。
ALTER TABLE yomi.personal_tokens
    ADD COLUMN organization_id uuid REFERENCES yomi.organizations (id) ON DELETE CASCADE;
UPDATE yomi.personal_tokens SET organization_id = (SELECT id FROM yomi.organizations WHERE is_default)
WHERE 'deploy' = ANY (scopes);
ALTER TABLE yomi.personal_tokens
    ADD CONSTRAINT personal_tokens_deploy_organization
    CHECK (('deploy' = ANY (scopes)) = (organization_id IS NOT NULL));
