# Direct upload

A per-drive option, off by default (`DriveOptions.direct_upload`). With it, a new file copied into
the drive is done, for Windows, only once Telegram confirmed all of it.

## Which files

A new file larger than 1 MB whose writer declares its size and writes it from start to end.
Everything else takes the usual path: files already in the drive, small files, and writers that do
not declare a size. Writes may arrive slightly out of order (overlapped I/O), up to one part ahead.
A write that rewrites accepted bytes or jumps further takes the file out of direct mode: every byte
is kept, the file is sent in the background like any other, and a notice names it.

## How

It is the ordinary dirty file and the ordinary part uploader (`volume/spill.rs`, `upload()`), so
encryption, per-folder channels, the speed limit, the proxy and reuse of identical parts apply.

- Its blocks stay in RAM, also on a drive that stages edits on disk: four part slots per drive,
  shared in arrival order by all its direct copies.
- Its upload job is never queued: a task of its own sends the parts while the writer waits.
- `direct_copies` in the catalog lists the files still being copied. A row goes in the same
  transaction that publishes the file; any row found at open is a copy that did not finish.

## Calls of the file system layer

`direct_begin(h, len)`, the ordinary writes, then `direct_finish(h, token)` after every write and
size change. `direct_finish` returns only when the file is published, or with an error and no file.

## When it does not finish

| What happened | The file | The parts already sent |
|---|---|---|
| Cancelled (Windows or the app) | gone | deleted; a failed deletion is retried until it succeeds |
| Error, crash, power loss, exit, unmount, writer closed half way | gone | kept 24 hours, then deleted |

A new copy takes a kept part only when the part's content hash, position and size match.

## Waits

Five minutes without progress end the copy with an error that can be retried. A pause by the person
holds the writer with no limit. A drive that may not send (a file list saved by a newer TeleFS, a
login not yet confirmed, writes blocked) refuses the copy at once.

## Catalog additions

`direct_copies`, `parts.keep_until`, `upload_attempts.keep_until/hash/block_hashes/content_hash`.
All additive; the schema version is unchanged.
