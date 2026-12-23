-- 質問の埋め込みの作り直しが、途中で止まった理由（09-qa-chatbot.md「似た質問のまとめ」、M5）。
-- 空なら、止まっていない（始めていない、または最後まで終わった）。残りの件数は保存せず、見るたびに数える。
ALTER TABLE question_log_settings
    ADD COLUMN reembedding_stopped text CHECK (reembedding_stopped IN ('budgetExhausted', 'failed'));
