-- リンクと引用元の見張りの、ホストごとの状態（06-corrections-and-freshness.md「リンクと引用元の見張り」）。
-- 多くのワークスペースが同じサイトを指すので、同じホストへの間隔はインスタンス全体で守る（複数のプロセスでも、DBで1つに数える）。
-- robots.txt は、見張りに効く規則だけを24時間覚える（相手の応答の本文そのものは書かない）。
--
-- host は「ホスト名:ポート」（小文字）。どちらも一時的な値なので UNLOGGED にする（DBが異常終了したら空になり、読み直すだけ）。
-- しばらく使われていない行は、見張りの処理が消す。

CREATE UNLOGGED TABLE yomi.link_check_hosts (
    host               text PRIMARY KEY,
    -- 次にこのホストへ送ってよい時刻
    next_request_at    timestamptz NOT NULL,
    -- robots.txt を読んだ時刻と、その結果（rules: 規則を読めた・404 か 410 なので全部を許す、
    -- not_readable: リダイレクトした・401 や 403 などで断られたので確かめない）
    robots_fetched_at  timestamptz,
    robots_state       text CHECK (robots_state IN ('rules', 'not_readable')),
    -- 見張りに効く規則（[{"allow": bool, "pattern": "/path"}]）。robots_state が rules のときだけ
    robots_rules       jsonb,
    CHECK ((robots_state IS NULL) = (robots_fetched_at IS NULL)),
    CHECK ((robots_state IS NOT DISTINCT FROM 'rules') = (robots_rules IS NOT NULL))
);
CREATE INDEX link_check_hosts_next_request ON yomi.link_check_hosts (next_request_at);
