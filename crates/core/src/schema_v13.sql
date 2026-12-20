-- A dirty entry whose bytes live only in the volatile RAM staging buffer must be
-- rolled back to the published version after a process or power failure.
ALTER TABLE cache_entries ADD COLUMN volatile INTEGER NOT NULL DEFAULT 0 CHECK(volatile IN (0, 1));
ALTER TABLE cache_entries ADD COLUMN base_mtime INTEGER NOT NULL DEFAULT 0;
