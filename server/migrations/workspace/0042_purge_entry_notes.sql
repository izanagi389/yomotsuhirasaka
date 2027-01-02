-- 完全に削除した記事の中身に、レビュー依頼の記録（差し戻しのコメントを含む）と、「確認済み」の記録（メモを含む）も加えた
-- （03-content-and-editing.md「記事の削除と復元」、2027-01-01・2027-01-02）。これまでに完全に削除した記事に残っている分を消す。
-- 誰がいつ依頼・差し戻し・確認したかは、保存期間のあいだ監査ログに残る。
DELETE FROM review_requests r USING entries e WHERE e.id = r.entry_id AND e.purged_at IS NOT NULL;
DELETE FROM verifications v USING entries e WHERE e.id = v.entry_id AND e.purged_at IS NOT NULL;
