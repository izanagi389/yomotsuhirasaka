-- リンクと引用元の見張りの、ワークスペースごとの予定（06-corrections-and-freshness.md「リンクと引用元の見張り」）。
-- 1回の確かめは、公開中の記事のリンクを集めて始まり、その回に確かめるリンクがなくなると終わる（結果はワークスペースのスキーマの link_checks）。
CREATE TABLE yomi.link_check_runs (
    workspace_id  uuid PRIMARY KEY REFERENCES yomi.workspaces (id) ON DELETE CASCADE,
    -- 次の回を始める時刻
    next_run_at   timestamptz NOT NULL DEFAULT now(),
    -- 今の回を始めた時刻（確かめている間だけ）
    started_at    timestamptz
);
CREATE INDEX link_check_runs_next ON yomi.link_check_runs (next_run_at);
