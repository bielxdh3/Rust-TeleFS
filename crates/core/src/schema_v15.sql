-- Keep the first received byte, local copy completion and final remote confirmation distinct.
ALTER TABLE upload_jobs ADD COLUMN first_byte_at INTEGER;
ALTER TABLE upload_jobs ADD COLUMN copy_finished_at INTEGER;
ALTER TABLE upload_jobs ADD COLUMN remote_confirmed_at INTEGER;

-- Existing rows only have their latest state-change time; preserve a conservative approximation.
UPDATE upload_jobs SET first_byte_at = updated_at
WHERE first_byte_at IS NULL AND state IN ('uploading', 'remote_confirmed');
UPDATE upload_jobs SET copy_finished_at = updated_at
WHERE copy_finished_at IS NULL AND state IN ('queued', 'uploading', 'remote_confirmed');
UPDATE upload_jobs SET remote_confirmed_at = updated_at
WHERE remote_confirmed_at IS NULL AND state = 'remote_confirmed';
