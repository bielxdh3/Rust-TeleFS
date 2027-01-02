-- A small file may be one member of a bundle: a remote document holding many files back to
-- back. Its part starts `ref_offset` bytes into that document.
ALTER TABLE parts ADD COLUMN ref_offset INTEGER NOT NULL DEFAULT 0;
CREATE INDEX parts_remote_ref ON parts(remote_ref);
-- The members of a bundle that may be on the remote but have no part row yet. Local only.
CREATE TABLE bundle_members(
    upload_id BLOB NOT NULL,
    node INTEGER NOT NULL,
    version INTEGER NOT NULL,
    publication_id BLOB NOT NULL,
    ref_offset INTEGER NOT NULL,
    len INTEGER NOT NULL,
    hash BLOB NOT NULL,
    block_size INTEGER NOT NULL,
    block_hashes BLOB NOT NULL,
    overhead INTEGER NOT NULL,
    content_hash BLOB NOT NULL,
    PRIMARY KEY (upload_id, node));
