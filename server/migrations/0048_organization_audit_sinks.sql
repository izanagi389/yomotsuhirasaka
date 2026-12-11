-- 組織の監査ログの書き出し先（11-permissions-and-audit.md「組織の監査ログと通知」、Q10）。
-- 書き出し先は、ワークスペースか組織のどちらか1つに属する。組織の書き出し先には、組織の操作の記録と、
-- その組織のワークスペースの記録（`audit_log.organization_id` が同じもの）を送る。

ALTER TABLE yomi.audit_sinks
    ALTER COLUMN workspace_id DROP NOT NULL,
    ADD COLUMN organization_id uuid REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    ADD CONSTRAINT audit_sinks_one_owner CHECK (num_nonnulls(workspace_id, organization_id) = 1);
CREATE INDEX audit_sinks_organization ON yomi.audit_sinks (organization_id) WHERE organization_id IS NOT NULL;
