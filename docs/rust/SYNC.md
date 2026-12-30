# Design: one drive on two PCs (#15)

Status: design. Implementation follows the steps at the end.

## Today

The channel holds whole-catalog snapshots and one pinned *head*. A PC that finds a head it did not
publish keeps its catalog as a conflict copy and stops publishing. Nothing is merged.

## Goal

Both PCs mount the drive and see each other's changes. Changes to different files merge. Changes to
the same file keep both versions. No file data is ever lost. A file appears on the other PC only
after its upload is confirmed. Sync is opt-in per drive and needs every PC on a version with it.

## The change log

Each PC publishes small **change records** as documents in the drive's channel, sealed with the
volume key when encryption is on. Telegram numbers the messages of a channel in increasing order,
so **the message id is the one order every PC agrees on**. No PC clock takes part in merging.

A record names files by a **uid**, never by node id: node ids are local counters, and two PCs
would give the same id to different files.

| Record | Carries |
|---|---|
| put | uid, parent uid, name, kind, times, read-only, base revision, parts |
| move | uid, base revision, new parent uid, new name |
| delete | uid, base revision |
| ack | device id, last record applied |

A part entry holds what reading it needs: remote ref, offset, length, hash, block hashes, block
size, overhead and the `seal_node`/`seal_version` it was encrypted under. The last two are only
inputs to the block authentication, so another PC stores them as they are.

A **revision** is the id of the record that last changed the file. `base` is the revision the
change was made on top of; it is how a concurrent change is recognised.

What is left to publish is not logged as it happens. Each PC keeps, per uid, what it last published,
and the pending changes are the difference between that and the catalog. A crash cannot separate a
change from its record, repeated edits collapse into one, and a file is published only once its
upload is confirmed. A file that was both moved and rewritten publishes the move first and the
content on the next pass, so each record is based on the one before it.

## Applying records

Every PC applies records in message-id order. A record is *concurrent* when its base is not the
current revision.

| Case | Result (the earlier record wins the name) |
|---|---|
| two contents for one file | the later one becomes `name (conflict from PC-x).ext`, a new file |
| two new files with one name | the later one gets the conflict name |
| change against delete, either order | the file survives with the change |
| content change against a move into the recycle bin | the file is taken back out with the change |
| two moves of one item | the earlier move stays |
| move that would put a folder inside itself | skipped |
| delete of a folder that received a new item | the folder survives |

This PC's unpublished changes are later than anything already in the log. So when a remote record
collides with a local file that is dirty, uploading or open, the local **node is renamed** to the
conflict name and given a new uid, and the remote file takes the original name and uid. Local
bytes are never moved, overwritten or dropped.

Applying is idempotent: the applied position is saved in the same transaction as the effect.

A file may be stored in a folder channel this PC has never chosen. Before applying another PC's
record, the channels its parts are in are saved as readable (`synced-channels.json` in the drive's
folder), and backups made here carry them too.

## Deleting remote parts

Today a part is deleted once no local file and no retained snapshot refers to it. With two PCs that
is not enough: the other PC may still read it, or may have copied it inside the drive.

In sync mode a part obsoleted at local time *t* is deleted only when **every registered device has
acked a record published after *t***. A PC sends its ack only after it has nothing left to publish, so any
reference it made is already in the log before the ack. This reuses the existing snapshot floor:
the floor becomes the older of the two limits.

A device that stays off holds deletions back. That costs channel space, never data. The user can
remove a device from the drive; if it returns it must join again, and its unpublished files are
kept as conflict copies.

## Snapshots and joining

Snapshots remain, as the starting point for a new PC. Each records the last record it includes.
Joining restores the latest snapshot and then applies the records after it. A head published by
another PC stops being a conflict in sync mode: apply its records, then publish. Records that are
older than a retained snapshot and acked by every device can be deleted.

## Status on the drive card

*Up to date*, *Syncing* (changes to publish or records waiting) or *Conflicts to review* (count of
conflict copies not yet dismissed).

## Known risks

- A version without sync does not read the log and publishes its own head. Enabling sync must say
  that every PC has to be updated first, and a foreign head without a log position is still
  treated as a conflict.
- The log is read from the channel history, never from message search: search can show a later
  record before an earlier one, which would then be skipped for good.
- Two items that swapped names are published as two moves; applying them has to allow the
  intermediate clash.
- A record under a PC's own name is not applied by it, so every PC needs a name of its own.
- A lost answer to a send can post a record twice. Records carry a random id; repeats are ignored.

## Steps

Each step ships on its own with tests, and does nothing for drives without sync.

1. A uid for every node. Existing nodes derive it from `(id, ctime)`, so two PCs that already
   share a catalog through a snapshot agree on it.
2. Pending changes and their records.
3. Apply and merge rules, tested with two PCs over one in-memory channel. Done, except two folders
   moved into each other at the same time, which each PC keeps as it had them.
4. Channel log in the Telegram adapter: encode and seal records, send, read after a position.
   Done against the fake transport; reading history has not run against Telegram.
5. Acks and the deletion gate. Done: a PC records when it last had nothing to publish, and only
   parts unused since before the last such moment every other PC has acked are deleted.
6. Agent loop, joining a drive, device removal. Done. Turn sync on first on the PC that has the
   files, then on the other: a catalog restored from before that joins as a new drive, and files
   both have show up twice.
7. Drive card status and conflict review. Done: the switch, changes left to send, how many
   conflict copies there are, and removing a PC. The copies are reviewed in Explorer.
