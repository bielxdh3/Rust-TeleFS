-- Deleting a remote part waits for every other PC (docs/rust/SYNC.md).
-- The newest change each of them said it had applied.
CREATE TABLE sync_devices(device TEXT PRIMARY KEY, acked INTEGER NOT NULL) WITHOUT ROWID;
-- At time `at` this PC had nothing left to publish: every change until then is in the log by
-- message `revision`.
CREATE TABLE sync_checkpoints(revision INTEGER PRIMARY KEY, at INTEGER NOT NULL);
