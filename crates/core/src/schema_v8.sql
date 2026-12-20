-- Access time and the read-only attribute (stored; enforcement belongs to the file system adapter).
ALTER TABLE nodes ADD COLUMN atime INTEGER NOT NULL DEFAULT 0;
ALTER TABLE nodes ADD COLUMN readonly INTEGER NOT NULL DEFAULT 0;
UPDATE nodes SET atime = mtime;
