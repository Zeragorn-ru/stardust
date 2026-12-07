-- Индивидуальный запрет сторонних файлов: игроки, у которых лаунчер
-- при запуске удаляет всё, чего нет в сборке/реестре лаунчерных паков.
-- Заменяет глобальную настройку external_purge (settings).
CREATE TABLE IF NOT EXISTS external_purge_players (
    uuid TEXT PRIMARY KEY,
    username TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
