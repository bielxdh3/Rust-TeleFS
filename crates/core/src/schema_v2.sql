-- Per-block integrity: every part carries one blake3 hash per fixed-size block.
ALTER TABLE parts ADD COLUMN block_size INTEGER NOT NULL DEFAULT 1048576;
ALTER TABLE parts ADD COLUMN block_hashes BLOB NOT NULL DEFAULT x'';

-- The cache now tracks clean data per block (key = file offset of the block).
DELETE FROM cache_entries WHERE dirty = 0;
DROP TABLE cache_parts;
CREATE TABLE cache_blocks(
    node INTEGER NOT NULL REFERENCES nodes(id),
    off  INTEGER NOT NULL,
    PRIMARY KEY (node, off)
) WITHOUT ROWID;
