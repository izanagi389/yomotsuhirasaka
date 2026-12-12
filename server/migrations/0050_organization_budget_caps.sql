-- 組織の予算の上限（10-llm-and-budget.md「組織の上限」、11-permissions-and-audit.md「組織の上限と予算」）。
-- サーバー管理者が、組織ごとに3つの予算（訪問者向けの回答・編集者向けの支援・埋め込みの作成）の月ごとの上限を決める。
-- 入力と出力は合わせて1つの数で数える（2026-12-12 の持ち主の判断）。NULL は上限なし（既定の組織は既定で上限なし）。
ALTER TABLE yomi.organizations
    ADD COLUMN answer_tokens_per_month    bigint CHECK (answer_tokens_per_month >= 0),
    ADD COLUMN assist_tokens_per_month    bigint CHECK (assist_tokens_per_month >= 0),
    ADD COLUMN embedding_tokens_per_month bigint CHECK (embedding_tokens_per_month >= 0);

-- 組織の月ごとの使用量（入力と出力の合計）。ワークスペースの budget_usage と同じ確保と精算で数える。
-- 訪問者の検索語と質問文の埋め込み（visitor_embedding）は、埋め込みの上限を当てて、記事の分と別に数える。
-- ワークスペースを削除しても、その月の組織の使用量は減らさない（組織の行に持つ）。
-- exhausted_at: この月で初めて組織の上限で断った時刻（組織の管理者への知らせは月に1回。上限を変えたら消す）。
CREATE TABLE yomi.organization_budget_usage (
    organization_id uuid NOT NULL REFERENCES yomi.organizations (id) ON DELETE CASCADE,
    kind            text NOT NULL CHECK (kind IN ('visitor_answers', 'editor_assist', 'embedding', 'visitor_embedding')),
    period_start    date NOT NULL,
    tokens          bigint NOT NULL DEFAULT 0 CHECK (tokens >= 0),
    exhausted_at    timestamptz,
    PRIMARY KEY (organization_id, kind, period_start)
);
