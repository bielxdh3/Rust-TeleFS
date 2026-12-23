-- Identity shared by every PC that syncs the drive; node ids are local counters.
ALTER TABLE nodes ADD COLUMN uid TEXT NOT NULL DEFAULT '';
-- Derived, not random: PCs that share a catalog through a snapshot must agree on it.
UPDATE nodes SET uid = printf('%016x%016x', id, ctime);
CREATE UNIQUE INDEX nodes_uid ON nodes(uid) WHERE uid <> '';
CREATE TRIGGER nodes_new_uid AFTER INSERT ON nodes WHEN NEW.uid = ''
BEGIN UPDATE nodes SET uid = lower(hex(randomblob(16))) WHERE id = NEW.id; END;
