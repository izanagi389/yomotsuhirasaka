-- 最後に MCP の下書きの道具で書かれた下書きか（07-ai-delivery.md「MCP」の「表示」）。
-- 管理画面の編集画面に「AIの道具が書いた下書き」と出すために使う。MCP で作成・保存すると true、人が管理画面や管理APIで保存すると false にする。
ALTER TABLE entries ADD COLUMN written_by_mcp boolean NOT NULL DEFAULT false;
