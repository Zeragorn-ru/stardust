-- После истечения срока хранения удаляем только байты, не AI-вердикт.
ALTER TABLE external_mod_files
    ALTER COLUMN bytes DROP NOT NULL,
    DROP CONSTRAINT IF EXISTS external_mod_files_kind_check;

ALTER TABLE external_mod_files
    ADD CONSTRAINT external_mod_files_kind_check CHECK (kind IN ('mod', 'resourcepack', 'shader'));
