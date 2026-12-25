-- 記事を非公開にしたら予約公開も取り消す（03-content-and-editing.md「予約公開（Q78）」、2026-12-25）。取り消しの理由に unpublished を足す。
ALTER TABLE schedules
    DROP CONSTRAINT schedules_reason_check,
    ADD CONSTRAINT schedules_reason_check CHECK (reason IS NULL OR reason IN (
        'cancelled', 'replaced', 'corrected', 'published', 'deleted', 'unpublished'));
