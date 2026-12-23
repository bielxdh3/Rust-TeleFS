# Design note: bundling small files into one upload

Status: being implemented for issue #35.

## Why

Every file is its own Telegram message today. About 55,000 files totalling 5 GB means 55,000 sends.
Packed into 32 MiB documents it is about 160, so the send rate and FloodWait stop being the limit.

## What is bundled

- A file whose whole content is at most 1 MiB. Larger files keep their own parts.
- A bundle is one remote document: the stored bytes of each member, one after the other.
- All members of a bundle share one upload namespace (the first-level folder), because that is what
  picks the remote channel. Files of different first-level folders go in different bundles.
- A bundle is sent when it reaches the part size, or when no new small file has arrived for 2 s, or
  on unmount.

## Catalog

One additive column: `parts.ref_offset INTEGER NOT NULL DEFAULT 0`, where the member starts inside
the remote document. Each member keeps its own `parts` row (`idx` 0, its own hashes) and the rows
share one `remote_ref`.

`upload_attempts` is keyed by upload identity, one row per part. A bundle needs one identity for
many parts, so it gets two new tables written before the send:

- `bundles(upload_id PRIMARY KEY, len, dispatched)`
- `bundle_members(upload_id, node, version, publication_id, ref_offset, len, hash, block_size,
  block_hashes, overhead)`: the hashes must be known before the send, or a bundle found after a
  crash could not be adopted.

Both are local bookkeeping and are removed from exported snapshots. `parts(remote_ref)` gets an
index, since deletion looks parts up by it and a bundle shares one reference among many rows.
One bundle is sent (or settled) at a time, which bounds its memory to one part.

After a crash the identity is looked up on the remote, exactly as for a part today. If it is there,
the members that are still current get their rows; if not, the bundle is dropped and the files stay
queued. Dirty data is kept until the row is committed, as now.

## Reads

A read of `[x, x+n)` of a member becomes `get_range(remote_ref, ref_offset + x, n)`. Block hashes are
checked per member, so nothing else changes. The adapter already serves ranges.

## Rename, overwrite, delete

- Rename and move change only the catalog.
- Overwrite and truncate publish a new part for that file only; the old row becomes obsolete.
- Delete of a queued file removes it from the queue. If its bundle is already being sent, its row is
  born obsolete.
- The remote document is deleted when no live or snapshot-protected row refers to it. Deletion
  already counts references by `remote_ref`, so this needs no new rule.

## Compaction

A bundle with one live file keeps the whole document. When less than a quarter of a bundle is live
and no retained snapshot needs it, the idle uploader downloads the survivors, sends them in a new
bundle and points their rows at it. This can ship after the first version: without it only remote
space is wasted.

## Encryption

Members are sealed one by one with the authenticated data used today (node, version, part, block),
then concatenated. Moving a member between bundles copies its ciphertext, so compaction needs no key.
The document name and size reveal how much was bundled, not the file names or boundaries.

## Migration

- Old rows have `ref_offset` 0 and read as before. Nothing is rewritten.
- It is schema version 21, so an older app refuses the catalog instead of reading a member from the
  start of its bundle. Versions 17 (network), 18 (pause), 19 (copy) and 20 (node identity) are taken.
- Migrations carry explicit versions, as in `rust/v1.2`, and a build applies the ones it has not
  applied, so the gap is filled when the branches meet.
- Snapshots must carry `ref_offset`, including their fingerprint when it is not zero.

## Interactions to settle before implementing

- Copy reuse (1.2) matches a published part by content. It must also carry `ref_offset`.
- Pause and cancel (1.2) act on one file; a paused file is left out of the next bundle.
- Progress is per file, so a bundle reports each member as sending until the document is confirmed.

## Steps

1. Schema and reads with `ref_offset`, tested with hand-built bundles.
2. Bundling uploader with crash recovery.
3. Encryption and snapshot tests.
4. Compaction.
