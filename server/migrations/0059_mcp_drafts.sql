-- ワークスペースの「MCPでの下書き」（07-ai-delivery.md「MCP」、2026-12-17 の持ち主の判断）。
-- 既定は OFF。OFF の間は、発行済みの `mcp-draft` のトークンでも下書きを読み書きできない（INV-MCP-06）。
ALTER TABLE yomi.workspace_settings ADD COLUMN mcp_drafts boolean NOT NULL DEFAULT false;
