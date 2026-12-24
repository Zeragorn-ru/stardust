ALTER TABLE accounts
    ADD COLUMN completed_super_challenge_ids TEXT[] NOT NULL DEFAULT '{}';