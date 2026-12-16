-- 公開の終了の予約（03-content-and-editing.md「公開の終了の予約」、INV-PUB-07）。unpublish_at は、公開を終える日時（記事ごとに1つ）。
-- 日時を過ぎた記事は、ジョブが非公開にする前でも、見せてよい記事から除く（content/unpublish_schedule.rs の not_ended）。
-- 予約を取り消したとき・終わったときは消す（誰がいつ予約したかは監査ログに残る）。
ALTER TABLE entries ADD COLUMN unpublish_at timestamptz;
