-- Stable remote idempotency key for the current dirty publication. Existing jobs get a
-- cryptographically random identity so a process restart cannot allocate a second document.
ALTER TABLE upload_jobs ADD COLUMN upload_id BLOB CHECK(upload_id IS NULL OR length(upload_id) = 16);
UPDATE upload_jobs SET upload_id = randomblob(16) WHERE upload_id IS NULL;
CREATE TRIGGER upload_jobs_default_identity
AFTER INSERT ON upload_jobs
WHEN NEW.upload_id IS NULL
BEGIN
    UPDATE upload_jobs SET upload_id = randomblob(16) WHERE node = NEW.node;
END;
