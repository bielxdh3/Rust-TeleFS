-- When a node was tombstoned; remote content is purged only after a grace period.
ALTER TABLE nodes ADD COLUMN deleted_at INTEGER NOT NULL DEFAULT 0;
