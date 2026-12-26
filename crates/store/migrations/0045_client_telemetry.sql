CREATE TABLE IF NOT EXISTS client_telemetry_samples (
    id BIGSERIAL PRIMARY KEY,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    account_uuid TEXT NOT NULL,
    launcher_version TEXT,
    manifest_sha TEXT,
    selected_profile TEXT,
    player_choices JSONB,
    duration_seconds BIGINT,
    hardware JSONB,
    fps JSONB,
    video_settings JSONB,
    shaders JSONB
);

CREATE INDEX IF NOT EXISTS client_telemetry_samples_recorded_at_idx
    ON client_telemetry_samples (recorded_at);

CREATE INDEX IF NOT EXISTS client_telemetry_samples_account_idx
    ON client_telemetry_samples (account_uuid, recorded_at);
