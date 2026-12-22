-- 見張りのワークスペースごとの設定と、「今すぐ確かめる」（06-corrections-and-freshness.md「リンクと引用元の見張り」）。
ALTER TABLE yomi.link_check_runs
    -- 確かめる間隔（日）。NULL なら予定の確かめを止める（今すぐ確かめることはできる）
    ADD COLUMN interval_days integer DEFAULT 7 CHECK (interval_days BETWEEN 1 AND 30),
    -- 予定を待たずに始めるよう求められた時刻（始めたら NULL に戻す）
    ADD COLUMN requested_at  timestamptz,
    -- 失敗した後、次にやり直す時刻（それまでは始めず、進めない）
    ADD COLUMN retry_at      timestamptz;
