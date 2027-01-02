-- Sizes of the shared documents made before schema 26 recorded them: without one a document is
-- never rewritten. The furthest end among its parts can only be short of the real size, which
-- makes rewriting it less likely, never wrong. Only bundles have parts past offset 0.
INSERT OR IGNORE INTO bundle_documents(remote_ref, len)
SELECT remote_ref, MAX(ref_offset + len + (len + block_size - 1) / block_size * overhead)
FROM parts GROUP BY remote_ref HAVING MAX(ref_offset) > 0;
