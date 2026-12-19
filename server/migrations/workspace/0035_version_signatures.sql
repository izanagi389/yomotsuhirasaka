-- 公開版の署名（06-corrections-and-freshness.md「改ざんの検知」）。署名は公開のときに作って保存する。
-- signed_content は署名した JSON の文字列そのもの（配信APIでそのまま返し、確かめる側が正規化をやり直さなくてよいように）。
-- 版の本文を抹消したら、署名も消す。この機能より前に公開した版は、後で裏の処理が署名する（それまでは NULL）。
ALTER TABLE versions
    ADD COLUMN signing_key_id uuid,
    ADD COLUMN signature      bytea,
    ADD COLUMN signed_content text;
