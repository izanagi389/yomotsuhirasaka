-- 削除した記事の復元（03-content-and-editing.md「記事の削除と復元」、2026-12-11、INV-DEL-01〜03）。
-- - url_gone: 復元した記事のURLを、公開し直すまで「消えた（410）」のままにする印。復元で立て、公開で下ろす。
-- - purged_at: 復元できる期間を過ぎて、中身（版の本文・下書き・チャンクなど）を消した時刻。記事の行とURLの記録は残す（原則8）。
-- - restore_settings（1行だけ）: 削除から復元できる日数（既定は30日）。
ALTER TABLE entries
    ADD COLUMN url_gone boolean NOT NULL DEFAULT false,
    ADD COLUMN purged_at timestamptz;
CREATE INDEX entries_deleted ON entries (deleted_at) WHERE deleted_at IS NOT NULL AND purged_at IS NULL;

CREATE TABLE restore_settings (
    singleton       boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    retention_days  integer NOT NULL DEFAULT 30 CHECK (retention_days BETWEEN 1 AND 365)
);
INSERT INTO restore_settings DEFAULT VALUES;
