# Design note: bundling small files into one upload

Status: being implemented for issue #35.

## Why

Every file is its own Telegram message today. About 55,000 files totalling 5 GB means 55,000 sends.
Packed into 32 MiB documents it is about 160, so the send rate and FloodWait stop being the limit.

## What is bundled

- A file whose whole content is at most 1 MiB. Larger files keep their own parts.
- A bundle is one remote document: the stored bytes of each member, one after the other.
- A bundle takes the small files that are due when the uploader reaches the first of them, up to the
  part size, however many files that is; copies of published files send nothing and take no room.
  One whose new files take over 5 s to read is sent with what it has (time spent on copies does not
  count), and one gathering reads at most 10,000 copies. Files queued while a bundle is being
  sent form the next one. With a wait
  set (the app uses 2 s), a group still growing is held until no new small file is due for that
  long, at most five times.
- Members share one remote destination, which the adapter decides from the first-level folder's
  channel route. A lone small file goes the ordinary way.

## Catalog

One additive column: `parts.ref_offset INTEGER NOT NULL DEFAULT 0`, where the member starts inside
the remote document. Each member keeps its own `parts` row (`idx` 0, its own hashes) and the rows
share one `remote_ref`.

`upload_attempts` is keyed by upload identity, one row per part. A bundle needs one identity for
many parts, so it has its own journal, written durably before the send:

- `bundle_members(upload_id, node, version, publication_id, ref_offset, len, hash, block_size,
  block_hashes, overhead)`, one row per member. The hashes must be known before the send, or a
  bundle found after a crash could not be adopted.

After a crash, or a send without an answer, the identity is looked up on the remote before anything
is sent again. A member whose file still reads as journaled is published; one that changed gets an
obsolete row, so the document is collected when nothing else needs it. If the remote does not hold
the document the rows are dropped and the files are sent again. Dirty data is kept until the part
row is committed, as before.

The journal is local bookkeeping and is removed from exported snapshots. `parts(remote_ref)` has an
index, since deletion looks parts up by it and a bundle shares one reference among many rows. One
bundle is gathered or settled at a time; several are sent side by side, at most as many as the
volume sends parts at once, which bounds their memory. A journal whose send is still running is
not settled.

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

A bundle with one live file keeps the whole document. When nothing is waiting to upload, one bundle
of which less than a quarter is live is rewritten: the survivors are downloaded, verified, sent as a
new document and their rows repointed. A deleted file's row stays `live` while another file shares
its document, so compaction treats rows of files deleted longer than the purge grace as dead.

The old rows stay on the old document as obsolete ones, so the existing snapshot floor keeps it for
as long as a retained snapshot refers to it. The send is journaled as an upload attempt, so
reconciliation collects a document whose answer was lost. Schema 26 records each shared document's
size (`bundle_documents`), since it cannot be derived once dead rows are gone. Schema 28 fills it
in for documents bundled before that, from the parts they still have.

A drive that has synced with other PCs is never compacted: they refer to its documents, and
moving a file to a new one sends them no record.

## Encryption

Members are sealed one by one with the authenticated data used today (node, version, part, block),
then concatenated. Moving a member between bundles copies its ciphertext, so compaction needs no key.
The document name and size reveal how much was bundled, not the file names or boundaries.

## Migration

- Old rows have `ref_offset` 0 and read as before. Nothing is rewritten.
- It is schema version 25, so an older app refuses the catalog instead of reading a member from the
  start of its bundle. Versions 17 to 20 are taken and 21 to 24 belong to the sync branch.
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

## With other features

- A copy of a bundled file references the same member (`ref_offset` travels with the part), and a
  file identical to a published part is never put in a bundle.
- A paused file is left out of bundles, and pausing one that is on its way stops that send: the
  others are grouped again without it.
- A drive being unmounted sends what it has without waiting for more files.
- One worker gathers a bundle at a time; while it does, the others upload larger files. The next
  bundle is gathered while earlier ones are sent.
- The bundle buffer is charged to the RAM write budget. Writers leave a share of it free for that
  (one part per document on the way, at most an eighth of the buffer). A share smaller than a part
  is split between those documents, which caps their size.
- Sync records must carry `ref_offset` before the sync branch and bundling are combined.

## Setting

The app has an experimental setting, 'Group small files into one upload', on unless turned off.
A change reaches mounted drives, and the files waiting, at once.

## Not done yet

- Speed on a real account has not been measured.

