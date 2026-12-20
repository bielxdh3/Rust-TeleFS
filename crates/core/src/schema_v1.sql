-- Namespace. Node ids are never reused (AUTOINCREMENT); deleted nodes stay as tombstones.
CREATE TABLE nodes(
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    parent  INTEGER REFERENCES nodes(id),
    name    TEXT NOT NULL,
    name_key TEXT NOT NULL,
    kind    INTEGER NOT NULL CHECK (kind IN (0, 1)),   -- 0 dir, 1 file
    size    INTEGER NOT NULL DEFAULT 0,
    mtime   INTEGER NOT NULL,
    ctime   INTEGER NOT NULL,
    version INTEGER NOT NULL DEFAULT 0,                -- published content version
    deleted INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX nodes_live_name ON nodes(parent, name_key) WHERE deleted = 0;
CREATE INDEX nodes_children ON nodes(parent) WHERE deleted = 0;
INSERT INTO nodes(id, parent, name, name_key, kind, mtime, ctime) VALUES (1, NULL, '', '', 0, 0, 0);

-- Content parts. state: 'staged' (uploaded for the next version, not yet published),
-- 'live' (part of nodes.version), 'obsolete' (remote copy waits for deletion).
CREATE TABLE parts(
    id         INTEGER PRIMARY KEY,
    node       INTEGER NOT NULL REFERENCES nodes(id),
    version    INTEGER NOT NULL,
    idx        INTEGER NOT NULL,
    offset     INTEGER NOT NULL,
    len        INTEGER NOT NULL,
    hash       BLOB NOT NULL,
    remote_ref TEXT NOT NULL,
    state      TEXT NOT NULL CHECK (state IN ('staged', 'live', 'obsolete')),
    attempts   INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX parts_current ON parts(node, version, idx) WHERE state <> 'obsolete';
CREATE INDEX parts_obsolete ON parts(id) WHERE state = 'obsolete';

-- One upload job per node. state: staged, queued, uploading, remote_confirmed, failed.
CREATE TABLE upload_jobs(
    node            INTEGER PRIMARY KEY REFERENCES nodes(id),
    state           TEXT NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0,
    last_error      TEXT,
    updated_at      INTEGER NOT NULL
);

-- Local staging cache index. bytes: logical length when dirty, sum of cached parts when clean.
CREATE TABLE cache_entries(
    node        INTEGER PRIMARY KEY REFERENCES nodes(id),
    dirty       INTEGER NOT NULL,
    bytes       INTEGER NOT NULL,
    version     INTEGER NOT NULL,
    last_access INTEGER NOT NULL
);
CREATE TABLE cache_parts(
    node INTEGER NOT NULL REFERENCES nodes(id),
    idx  INTEGER NOT NULL,
    PRIMARY KEY (node, idx)
) WITHOUT ROWID;

CREATE TABLE meta(key TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;
