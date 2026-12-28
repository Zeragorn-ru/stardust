-- Синхронизация карты и меток Xaero World Map / Minimap между устройствами.
-- Храним только данные игрового сервера (Multiplayer_play.stardust-mc.xyz):
-- региональные .zip мира, а также текстовые файлы waypoints. Содержимое
-- хранится по SHA-256 в общем блобе (строки) и привязка к аккаунту отдельно,
-- поэтому одинаковые файлы от разных аккаунтов не дублируются.
CREATE TABLE IF NOT EXISTS xaero_sync_blobs (
    sha256      TEXT PRIMARY KEY,
    bytes       BYTEA NOT NULL,
    size_bytes  BIGINT NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT xaero_sync_blobs_sha_check CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    CONSTRAINT xaero_sync_blobs_size_check CHECK (size_bytes = octet_length(bytes))
);

CREATE TABLE IF NOT EXISTS xaero_sync_files (
    account_uuid TEXT NOT NULL REFERENCES accounts (uuid) ON DELETE CASCADE,
    path         TEXT NOT NULL,
    sha256       TEXT NOT NULL REFERENCES xaero_sync_blobs (sha256),
    size_bytes   BIGINT NOT NULL,
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account_uuid, path),
    CONSTRAINT xaero_sync_files_path_check CHECK (path <> '' AND char_length(path) <= 1024)
);

CREATE INDEX IF NOT EXISTS xaero_sync_files_blob_idx
    ON xaero_sync_files (sha256);

-- Составной индекс ускоряет проверку принадлежности блоба при скачивании.
CREATE INDEX IF NOT EXISTS xaero_sync_files_account_blob_idx
    ON xaero_sync_files (account_uuid, sha256);

-- Квота считается без пересчёта всего манифеста на каждый PUT.
-- Счётчики и файлы меняются в одной транзакции под блокировкой аккаунта.
CREATE TABLE IF NOT EXISTS xaero_sync_usage (
    account_uuid TEXT PRIMARY KEY REFERENCES accounts (uuid) ON DELETE CASCADE,
    file_count   BIGINT NOT NULL DEFAULT 0 CHECK (file_count >= 0),
    used_bytes   BIGINT NOT NULL DEFAULT 0 CHECK (used_bytes >= 0)
);
