-- Dirty data written since the last fsync of its cache file. After a reboot such data may be
-- damaged whatever state its upload job is in.
ALTER TABLE cache_entries ADD COLUMN unsynced INTEGER NOT NULL DEFAULT 0;
UPDATE cache_entries SET unsynced = 1 WHERE dirty = 1;
