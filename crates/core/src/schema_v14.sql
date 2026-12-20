-- A journal row whose marker the remote could not give is searched again only at its deadline,
-- which moves back with each miss (F06, M4). A row journaled before this migration is due at once.
ALTER TABLE upload_attempts ADD COLUMN reconcile_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE upload_attempts ADD COLUMN reconcile_misses INTEGER NOT NULL DEFAULT 0;
