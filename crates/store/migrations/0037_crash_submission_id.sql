ALTER TABLE server_logs ADD COLUMN crash_submission_id TEXT;

CREATE UNIQUE INDEX server_logs_crash_submission_unique
    ON server_logs (account_uuid, crash_submission_id)
    WHERE crash_submission_id IS NOT NULL;
