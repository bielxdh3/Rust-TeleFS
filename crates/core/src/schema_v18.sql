-- Pausing is independent from the upload lifecycle so an open file stays staged while paused.
ALTER TABLE upload_jobs ADD COLUMN paused INTEGER NOT NULL DEFAULT 0
    CHECK (paused IN (0, 1));
