-- When a file entered the trash folder (0: not in it, or not seen there yet).
ALTER TABLE nodes ADD COLUMN trashed_at INTEGER NOT NULL DEFAULT 0;
