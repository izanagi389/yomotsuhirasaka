-- 署名の鍵の入れ替え（06-corrections-and-freshness.md「改ざんの検知」、2026-12-19 の持ち主の判断）。
-- 使い終えた鍵の秘密鍵は入れ替えのときに消す（古い署名を確かめるのに要るのは公開鍵だけ）。使っている鍵は必ず秘密鍵を持つ。
ALTER TABLE yomi.signing_keys ALTER COLUMN private_key_enc DROP NOT NULL;
ALTER TABLE yomi.signing_keys ADD CONSTRAINT signing_keys_active_has_private_key
    CHECK (retired_at IS NOT NULL OR private_key_enc IS NOT NULL);
