-- 組織のメディアの容量の上限（11-permissions-and-audit.md「組織の上限と予算」）。NULL は上限なし（既定の組織は既定で上限なし）。
ALTER TABLE yomi.organizations ADD COLUMN media_bytes bigint CHECK (media_bytes >= 0);

-- ワークスペースごとの、使っているメディアの容量の控え（削除していないものの合計）。
-- メディアの記録はワークスペースのスキーマにあり、ほかのワークスペースの分は読めない（INV-DB-*）。組織の合計を出すために、
-- 記録を変えるたびに、そのワークスペースの合計を数え直して書く（`media/usage.rs`）。
-- 行はワークスペースの土台の移行（workspace/0032_media_usage.sql）が作る。
CREATE TABLE yomi.workspace_media_usage (
    workspace_id uuid PRIMARY KEY REFERENCES yomi.workspaces (id) ON DELETE CASCADE,
    bytes        bigint NOT NULL DEFAULT 0 CHECK (bytes >= 0)
);
