-- 使っているメディアの容量の控え（yomi.workspace_media_usage）の行を作り、今あるメディアの合計を入れる。
INSERT INTO yomi.workspace_media_usage (workspace_id, bytes)
SELECT w.id, (SELECT COALESCE(sum(bytes), 0)::bigint FROM media WHERE deleted_at IS NULL)
FROM yomi.workspaces w WHERE w.db_schema = current_schema()
ON CONFLICT (workspace_id) DO UPDATE SET bytes = EXCLUDED.bytes;
