-- Скачанные образцы сторонних файлов (моды и ресурспаки, приложенные
-- лаунчером к отчёту /api/report-external-mods). Хранятся в БД (BYTEA),
-- чтобы деплой не зависел от volume на диске; дедуп по sha256 — файл
-- с уже известным хэшем не скачивается повторно, поэтому простое
-- переименование не порождает новый образец.
CREATE TABLE IF NOT EXISTS external_mod_files (
    sha256 TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('mod', 'resourcepack')),
    filename TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    bytes BYTEA NOT NULL,
    -- Логин первого игрока, приславшего файл (для связи с журналом).
    reported_by TEXT,
    fetched_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- Статус AI-проверки: NULL/pending/done/failed; вердикт в ai_verdict.
    ai_status TEXT,
    ai_verdict JSONB,
    CONSTRAINT external_mod_files_size_check CHECK (size_bytes = octet_length(bytes))
);
