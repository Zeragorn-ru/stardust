-- Согласие игрока на показ его скина и ника на публичном сайте.
-- По умолчанию выключено: включается админом в карточке игрока.
ALTER TABLE accounts
    ADD COLUMN IF NOT EXISTS site_showcase BOOLEAN NOT NULL DEFAULT FALSE;
