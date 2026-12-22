-- リンクと引用元の見張りの結果（06-corrections-and-freshness.md「リンクと引用元の見張り」）。
-- 相手の応答の本文・取り出したテキスト・転送先のURLは書かない（本文のテキストのハッシュだけを持つ）。

-- 確かめるURL（ワークスペースの中で1つ）。
CREATE TABLE link_checks (
    -- URL の SHA-256（URL は索引に入れられる長さを超えることがある）
    url_hash         bytea PRIMARY KEY CHECK (octet_length(url_hash) = 32),
    url              text NOT NULL,
    -- 確かめる先のホスト（ホスト名:ポート）。HTTPS でないリンクは確かめないので NULL
    host             text,
    status           text NOT NULL DEFAULT 'pending' CHECK (status IN (
                         'pending', 'ok', 'broken', 'redirected', 'changed', 'temporaryFailure',
                         'blocked', 'disallowedByRobots', 'refused', 'notHttps')),
    checked_at       timestamptz,
    -- 続けて失敗した回数と、その種類（unreachable: 名前解決・接続・TLS、temporary: 429・5xx・タイムアウトなど）
    failures         integer NOT NULL DEFAULT 0 CHECK (failures >= 0),
    failure_kind     text CHECK (failure_kind IN ('unreachable', 'temporary')),
    -- 引用元のテキストのハッシュ（HTML の応答だけ）と、変化を見つけてまだ編集者が確認していないか
    content_hash     bytea,
    content_changed  boolean NOT NULL DEFAULT false,
    -- 今の回で、まだ確かめていないか
    due              boolean NOT NULL DEFAULT false,
    CHECK ((failures = 0) = (failure_kind IS NULL)),
    CHECK (host IS NOT NULL OR NOT due)
);
CREATE INDEX link_checks_due ON link_checks (host) WHERE due;

-- 記事の公開中の版にあるリンク。
CREATE TABLE entry_links (
    entry_id    uuid NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
    url_hash    bytea NOT NULL REFERENCES link_checks (url_hash) ON DELETE CASCADE,
    -- リンクを取り出した版。公開中の版と違えば、そのリンクは確かめない
    version_id  uuid NOT NULL REFERENCES versions (id) ON DELETE CASCADE,
    PRIMARY KEY (entry_id, url_hash)
);
CREATE INDEX entry_links_url ON entry_links (url_hash);
