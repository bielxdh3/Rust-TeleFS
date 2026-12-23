-- What this PC last told the others about each node (docs/rust/SYNC.md). Pending changes are the
-- difference from `nodes`; a drive without sync leaves the table empty.
CREATE TABLE sync_nodes(
    uid      TEXT PRIMARY KEY,
    parent   TEXT NOT NULL,
    name     TEXT NOT NULL,
    dir      INTEGER NOT NULL,
    version  INTEGER NOT NULL,
    mtime    INTEGER NOT NULL,
    readonly INTEGER NOT NULL,
    revision INTEGER NOT NULL
) WITHOUT ROWID;
