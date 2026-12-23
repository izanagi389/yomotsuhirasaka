-- 似た質問をまとめる近さの基準（09-qa-chatbot.md「似た質問のまとめ」、M5）。
-- まとまりどうしの平均のコサイン類似度がこれ以上なら、1つにまとめる。空なら、意味ではまとめない（同じ文だけをまとめる）。
ALTER TABLE question_log_settings
    ADD COLUMN group_similarity double precision DEFAULT 0.7
        CHECK (group_similarity BETWEEN 0.5 AND 0.95);
