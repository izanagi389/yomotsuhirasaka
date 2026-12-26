-- 1.0.0-rc.9 までのデプロイは、消したフィールドの値を公開した版に残していた。残った値を、更新した後の起動のときに一度だけ消す
-- （02-schema-and-delivery-api.md「消した値を残さない」、2026-12-26）。
-- まだ確かめていないワークスペースだけ true。これから作るワークスペースには残らないので false。
ALTER TABLE yomi.workspaces ADD COLUMN leftover_values boolean NOT NULL DEFAULT true;
ALTER TABLE yomi.workspaces ALTER COLUMN leftover_values SET DEFAULT false;
