-- リンクと引用元の見張りの知らせ（06-corrections-and-freshness.md「リンクと引用元の見張り」の「知らせ方」）。
-- 「確認した」と「対象から外す」は、記事のリンクごとに持つ（同じURLが別の記事にあっても、それぞれで見直せるように）。
ALTER TABLE link_checks
    -- 今の状態になった時刻
    ADD COLUMN status_since       timestamptz,
    -- 引用元のテキストの変化を最後に見つけた時刻
    ADD COLUMN content_changed_at timestamptz;
UPDATE link_checks SET status_since = checked_at,
    content_changed_at = CASE WHEN content_changed THEN checked_at END,
    -- 「変わった」は記事ごとに求めるので、URL の状態としては持たない
    status = CASE WHEN status = 'changed' THEN 'ok' ELSE status END;
ALTER TABLE link_checks DROP COLUMN content_changed,
    DROP CONSTRAINT link_checks_status_check,
    ADD CONSTRAINT link_checks_status_check CHECK (status IN (
        'pending', 'ok', 'broken', 'redirected', 'temporaryFailure',
        'blocked', 'disallowedByRobots', 'refused', 'notHttps'));

ALTER TABLE entry_links
    -- 記事のこのリンクを見張り始めた時刻（これより前の変化は知らせない）
    ADD COLUMN linked_at       timestamptz NOT NULL DEFAULT now(),
    -- 「確認した」にした時刻（引用元の変化は分けて持ち、ほかの問題の確認で、見ていない変化を消さないようにする）
    ADD COLUMN acknowledged_at timestamptz,
    ADD COLUMN content_acknowledged_at timestamptz,
    -- 見張りの対象から外したか
    ADD COLUMN excluded        boolean NOT NULL DEFAULT false;
-- この移行より前に見つけた変化も知らせる
UPDATE entry_links SET linked_at = '-infinity';
