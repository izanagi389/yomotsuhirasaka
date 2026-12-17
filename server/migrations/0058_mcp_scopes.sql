-- MCP の範囲（07-ai-delivery.md「MCP」、2026-12-17 の持ち主の判断）。
-- 配信APIのキーの `mcp`（読む）と、個人トークンの `mcp-draft`（下書きを書く）。
-- どちらも MCP だけに使え、ほかの範囲とは混ぜられない（INV-MCP-05）。発行の検査に加えて、DB でも守る。
ALTER TABLE yomi.api_keys DROP CONSTRAINT api_keys_scopes_check;
ALTER TABLE yomi.api_keys ADD CONSTRAINT api_keys_scopes_check
    CHECK (scopes <@ ARRAY['read', 'register', 'answer', 'mcp']::text[] AND cardinality(scopes) > 0);
ALTER TABLE yomi.api_keys ADD CONSTRAINT api_keys_mcp_exclusive
    CHECK ('mcp' <> ALL (scopes) OR cardinality(scopes) = 1);

ALTER TABLE yomi.personal_tokens DROP CONSTRAINT personal_tokens_scopes_check;
ALTER TABLE yomi.personal_tokens ADD CONSTRAINT personal_tokens_scopes_check
    CHECK (scopes <@ ARRAY['read', 'write', 'deploy', 'mcp-draft']::text[] AND cardinality(scopes) > 0);
ALTER TABLE yomi.personal_tokens ADD CONSTRAINT personal_tokens_mcp_exclusive
    CHECK ('mcp-draft' <> ALL (scopes) OR cardinality(scopes) = 1);
