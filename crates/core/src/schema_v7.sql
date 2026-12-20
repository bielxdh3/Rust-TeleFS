-- When a live part became obsolete. A part may be deleted remotely only if it became obsolete
-- before the oldest retained remote catalog snapshot was taken (see Volume::set_snapshot_floor).
ALTER TABLE parts ADD COLUMN obsolete_at INTEGER NOT NULL DEFAULT 0;
