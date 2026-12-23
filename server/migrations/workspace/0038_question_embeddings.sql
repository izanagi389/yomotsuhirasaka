-- 答えられなかった質問の埋め込み（09-qa-chatbot.md「似た質問のまとめ」、M5）。
-- - 回答のときに作った、マスクした質問文の埋め込みと、そのモデル・次元数。似た質問をまとめるのに使う。
-- - 質問文と同じ行に持つ。質問文を消せば（保存期間・無効にする操作・候補の削除）、埋め込みも必ず一緒に消える（INV-LOG-03, 04）。
-- - 同じ質問（key）では、ふつう、埋め込みを作れた中でいちばん新しい行だけが持つ（同じ文の埋め込みを何度も持たない）。
--   まれに2つの行が持つことがあるので、読む側は「必ず1行」を前提にしない。
-- - 埋め込みを作れなかった質問（予算切れ、埋め込みの接続先がないなど）と、この移行より前の質問は、空のまま。
ALTER TABLE question_log
    ADD COLUMN embedding            real[],
    ADD COLUMN embedding_model      text,
    ADD COLUMN embedding_dimensions integer,
    ADD CONSTRAINT question_log_embedding_complete CHECK (
        num_nulls(embedding, embedding_model, embedding_dimensions) = 3
        OR (num_nulls(embedding, embedding_model, embedding_dimensions) = 0
            AND cardinality(embedding) = embedding_dimensions));
