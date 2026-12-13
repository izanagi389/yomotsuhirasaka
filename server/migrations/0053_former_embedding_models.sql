-- 上書きの埋め込みのモデルを変えた後も、そろうまでは前のモデルで検索を続けるための記録
-- （10-llm-and-budget.md「接続設定の単位」の「埋め込みのモデル」、08-search-and-related.md「モデルの変更」、2026-12-13）。
-- 今の接続先のままで選んだことのあるモデルの名前。その接続先とキーで呼べるものだけを残すので、接続先を変えたら空にする。
ALTER TABLE yomi.workspace_llm
    ADD COLUMN former_embedding_models text[] NOT NULL DEFAULT '{}';
ALTER TABLE yomi.organization_llm
    ADD COLUMN former_embedding_models text[] NOT NULL DEFAULT '{}';
