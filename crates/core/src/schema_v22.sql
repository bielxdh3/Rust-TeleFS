-- The revisions at which each synced item's content (kind 0) and place (kind 1) changed: a record
-- is concurrent with those the sender had not seen.
CREATE TABLE sync_history(
    uid      TEXT NOT NULL,
    kind     INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    PRIMARY KEY (uid, kind, revision)
) WITHOUT ROWID;
INSERT INTO sync_history SELECT uid, 0, revision FROM sync_nodes;
INSERT INTO sync_history SELECT uid, 1, revision FROM sync_nodes;
-- Records that lost a collision, and the conflict copy later records built on them belong to.
CREATE TABLE sync_branches(revision INTEGER PRIMARY KEY, uid TEXT NOT NULL);
