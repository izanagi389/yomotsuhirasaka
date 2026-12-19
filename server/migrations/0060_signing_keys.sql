-- 公開版の署名の鍵（06-corrections-and-freshness.md「改ざんの検知」、INV-SIG-01〜03）。ワークスペースごとの Ed25519。
-- 秘密鍵は PKCS#8 を暗号化の鍵で暗号化して保存し（AAD にワークスペースIDと鍵のID）、どのAPIからも返さない（INV-SIG-02）。
-- 使っている鍵（retired_at が NULL）はワークスペースごとに1つ。入れ替えた鍵は、使い終えた日時を付けて残す
-- （入れ替えの前に公開した版の署名を、古い公開鍵で確かめられるように。INV-SIG-03）。
CREATE TABLE yomi.signing_keys (
    id              uuid PRIMARY KEY,
    workspace_id    uuid NOT NULL REFERENCES yomi.workspaces (id) ON DELETE CASCADE,
    public_key      bytea NOT NULL,
    private_key_enc bytea NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    retired_at      timestamptz
);
CREATE UNIQUE INDEX signing_keys_active ON yomi.signing_keys (workspace_id) WHERE retired_at IS NULL;
CREATE INDEX signing_keys_workspace ON yomi.signing_keys (workspace_id, created_at);
