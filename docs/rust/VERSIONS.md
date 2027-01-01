# Design: earlier versions of files

Off by default. When on, an edit or a replacement keeps the content it replaced. Nothing is
uploaded again.

## What a version is

An ordinary file in the folder `/.Versions`, the way a deleted file is an ordinary file in
`/.Trash`.

| Field | Holds |
|---|---|
| parts | copies of the replaced part rows: same remote message, offset and seal, state `live` |
| name | the file's name with a random tag, so two PCs never collide |
| uid | `version:<tag>:<path it had, upper case>:<path it had>:<uid of the file>` |
| mtime | when its content was last replaced (sync carries it) |
| read-only | set |

A node is a version only while it sits in `/.Versions` under such a uid. One the person moves out
is an ordinary file again and no limit touches it.

The folder itself is told by its uid (`versions:...`) and its name: `.Versions`, or that followed by
` (...)` when the name was taken. A folder the person made never counts, and renaming ours to
anything else makes it an ordinary folder.

On the PC a switch keeps that folder out of the mounted drive, as the recycle bin's does (shown unless
switched off). The versions window still lists everything, and a folder the person made stays.

There is no new column and no second table of content; indexes answer each lookup. This is what keeps
the content safe: every place that asks "is this message still used?" already counts the rows of
files, and so does every older release, sync, the catalog backup and the rewriting of bundles.

The one added table, `versions_due`, is what the periodic pass has left to look at: the ids of nodes
written since the last one, 0 standing for "anything may have been". It refers to no content.
Triggers in the catalog fill it once the settings were saved: a new node; a move, rename, delete or
new uid; a new size of a version; and saving the settings (0). A folder moved, renamed or deleted
puts 0 too, and so does creating the triggers, for what was there before. The pass empties it. An
older release never reads it, but the triggers go with the catalog, so its writes are noted too and
the next pass of a newer one takes them up.

**Which file it belongs to:** the one with its uid, while that is a file outside the recycle bin.
Otherwise the file that now has its path. So history follows a rename, and it stays with the name
when a program saves by replacing the file.

## When one is made

| Change | Kept |
|---|---|
| an upload or import publishes new content over old | the old content |
| a file is renamed over another | the replaced file's content |
| a file is renamed, with "count renames" on | the same content under the old name |
| a version is restored | today's content, whatever the settings say |

No version is made for content Telegram never confirmed (versions are copies of published parts
only), for identical content, for an ignored type (`log`, `tmp`, `temp`), outside the chosen
folders (the whole drive once none of them exists), for an empty file, for files anywhere inside
`/.Versions`, or within the minimum time since the last one. That last rule keeps the older content and skips those in between. An upload that finishes
after its file went to the recycle bin still keeps what it replaced, under the path the file had.

When the newest version already holds the replaced content, no second one is made: that version
counts from now.

Identical means the same length and the same hashes, part by part. Content sent with a different
part size counts as different.

## Limits

Days kept, versions per file and total size; the oldest go first. Zero days or zero per file means
no limit. The size limit counts the length of each version, even when two share a message. A version
larger than the whole limit is not kept, and removes no other.

Limits apply when a version is made (the limit per file to that file only) and on the periodic pass
(age to every version, the others after what `versions_due` names), and only on a PC where the
settings were saved at least once. A PC that never set them removes nothing. The settings travel with the
catalog backup, as the recycle bin's days do.

## Restore, delete, turning off

- **Restore** puts the version's content in the file and keeps today's content as a version. A file
  that no longer exists is made again at its old path. Refused while the file has changes that are
  not confirmed on Telegram.
- **Deleting a file** into the recycle bin leaves its versions; restoring it brings them back.
- **Gone for good from the recycle bin** (emptied, expired or deleted there), a file takes its
  versions with it, unless another file has its name by then.
- **With the recycle bin off**, a delete leaves the versions until they expire. Programs that save
  by deleting and renaming would lose the history otherwise.
- **Turning the option off** makes no new ones. Those that exist stay until they expire or are
  deleted.

## When a message is deleted

Never while a file or a version refers to it. A removed version is an ordinary deleted file: after
the usual grace its rows turn obsolete, and the message goes only when no retained catalog backup
and no PC behind in sync can still need it.

## With sync on

Versions travel as new files, before the content change that made them, so the other PC holds the
reference first. A PC that receives a change keeps nothing: the PC that made it does, by its own
settings. A version removed on one PC is removed on all, including by the limits of any PC where
settings were saved.

## An older release on the other PC

It sees `/.Versions` as a folder of read-only files, keeps their messages because they are files,
and makes no versions of its own edits. Deleting one there puts it in that PC's recycle bin.

## After restoring a catalog backup

The catalog holds the versions it had then. Their messages are still there: a message that became
unused after the oldest retained backup is never deleted.
