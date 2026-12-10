-- 組織の監査ログ（11-permissions-and-audit.md「組織の監査ログと通知」、Q10、M5 手順6）。
-- 記録に組織のIDを持たせる。組織の監査ログは、組織の操作と、その組織のワークスペースの記録（削除したワークスペースのものも）。
-- 組織の行を消しても記録は残す（追記のみ。外部キーは付けない。ワークスペースの列と同じ。0040）。
ALTER TABLE yomi.audit_log ADD COLUMN organization_id uuid;
CREATE INDEX audit_log_organization_created ON yomi.audit_log (organization_id, created_at, id)
    WHERE organization_id IS NOT NULL;

-- 今ある記録を埋め戻す。
-- 1. ワークスペースの記録: そのワークスペースの組織
UPDATE yomi.audit_log a SET organization_id = w.organization_id
FROM yomi.workspaces w
WHERE a.workspace_id = w.id;

-- 2. 削除したワークスペースの記録: 削除の記録（対象は [ワークスペース, 組織]。0046 以降）にある組織
UPDATE yomi.audit_log a SET organization_id = d.target_ids[2]::uuid
FROM yomi.audit_log d
WHERE a.organization_id IS NULL
  AND a.workspace_id IS NOT NULL
  AND d.action = 'workspace.deleted'
  AND d.workspace_id IS NULL
  AND array_length(d.target_ids, 1) >= 2
  AND d.target_ids[1] = a.workspace_id::text;

-- 3. 組織の操作（組織のIDが対象の先頭。組織の中のリセットもこの形）。
--    今ある組織だけ埋める（削除した組織のログはもう誰も読めない。ほかの操作の対象を組織と取り違えない）
UPDATE yomi.audit_log a SET organization_id = o.id
FROM yomi.organizations o
WHERE a.organization_id IS NULL
  AND a.workspace_id IS NULL
  AND a.target_ids[1] = o.id::text;

-- 4. ワークスペースの削除の記録（対象の2番目が組織）
UPDATE yomi.audit_log a SET organization_id = a.target_ids[2]::uuid
WHERE a.organization_id IS NULL
  AND a.workspace_id IS NULL
  AND a.action = 'workspace.deleted'
  AND array_length(a.target_ids, 1) >= 2;

-- 5. 組織を入れる前（0045 より前）の記録で、削除したワークスペースのものは、既定の組織にあった。
--    0045 より後の記録で組織が分からないもの（削除の記録が残らなかったなど）は、ほかの組織のものを
--    既定の組織に見せないように NULL のまま残す（INV-ORG-01）
UPDATE yomi.audit_log a SET organization_id = (SELECT id FROM yomi.organizations WHERE is_default)
WHERE a.organization_id IS NULL
  AND a.created_at < (SELECT applied_at FROM yomi.schema_migrations WHERE version = 45)
  AND (a.workspace_id IS NOT NULL
       OR (a.action = 'workspace.deleted' AND array_length(a.target_ids, 1) = 1));
