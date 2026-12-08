-- 回数の制限の数え（13-security.md「複数のプロセス」、01-architecture.md「実行構成」）。
-- 複数のプロセスで動かしても上限が台数倍にならないよう、数えた回数の正本をDBに置く。
--
-- key は数えるもの（APIキー、ワークスペース、訪問者、接続元のIPアドレスなど）を、種類ごとに区切って並べた値のハッシュ。
-- 訪問者の識別子やIPアドレスそのものは書かない。数えるもののキーには必ずワークスペースIDを含める（INV-TEN-03）。
-- 数えは長くても1日で切れる一時的なものなので UNLOGGED にする（DBが異常終了したら空になり、数え直しになる）。
-- 期限の切れた行は、常駐の片付けの処理が消す。

CREATE UNLOGGED TABLE yomi.rate_limits (
    key         bytea PRIMARY KEY,
    -- 数えている区切り（1分か1日）の終わり
    expires_at  timestamptz NOT NULL,
    count       bigint NOT NULL
);
CREATE INDEX rate_limits_expires ON yomi.rate_limits (expires_at);
