-- A copy inside the drive points at the original's remote part instead of uploading it again.
-- content_hash is over the plaintext (`hash` is over the stored, possibly encrypted, bytes).
ALTER TABLE parts ADD COLUMN content_hash BLOB;
-- Node the blocks were sealed under; -1 means the node of its own row.
ALTER TABLE parts ADD COLUMN seal_node INTEGER NOT NULL DEFAULT -1;
CREATE INDEX parts_reusable ON parts(len, idx) WHERE state = 'live';
