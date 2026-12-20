-- Dirty data is kept per block. A block is resident when the local cache file is the
-- authority for its content; every other byte of a dirty file lives remotely (a part of the
-- publication in progress, or the published version up to base_len) or is zero.
-- res_block = 0 marks an entry written by an older build, where the whole file is resident.
ALTER TABLE cache_entries ADD COLUMN base_len INTEGER NOT NULL DEFAULT 0;
ALTER TABLE cache_entries ADD COLUMN res_block INTEGER NOT NULL DEFAULT 0;
CREATE TABLE dirty_blocks(
    node INTEGER NOT NULL REFERENCES nodes(id),
    blk  INTEGER NOT NULL,
    PRIMARY KEY (node, blk)
) WITHOUT ROWID;

-- A part reused from an earlier version keeps the identity it was sealed under:
-- -1 means the version of its own row.
ALTER TABLE parts ADD COLUMN seal_version INTEGER NOT NULL DEFAULT -1;
