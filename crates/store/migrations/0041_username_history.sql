-- Хронология Minecraft-ников по UUID аккаунта. Возврат к старому нику — новая запись.
CREATE TABLE account_username_history (
    id           BIGSERIAL PRIMARY KEY,
    account_uuid TEXT NOT NULL REFERENCES accounts (uuid) ON DELETE CASCADE,
    username     TEXT NOT NULL,
    recorded_at  TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

CREATE INDEX idx_account_username_history_account
    ON account_username_history (account_uuid, id DESC);

-- Запись истории и изменение аккаунта происходят в одной транзакции.
CREATE FUNCTION record_account_username()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    INSERT INTO account_username_history (account_uuid, username)
    VALUES (NEW.uuid, NEW.username);
    RETURN NEW;
END;
$$;

CREATE TRIGGER accounts_username_history_insert
AFTER INSERT ON accounts
FOR EACH ROW
EXECUTE FUNCTION record_account_username();

CREATE TRIGGER accounts_username_history_update
AFTER UPDATE OF username ON accounts
FOR EACH ROW WHEN (OLD.username IS DISTINCT FROM NEW.username)
EXECUTE FUNCTION record_account_username();

-- Для существующих аккаунтов известен только текущий ник на момент миграции.
INSERT INTO account_username_history (account_uuid, username)
SELECT uuid, username FROM accounts;
