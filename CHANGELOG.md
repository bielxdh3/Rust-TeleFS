# Changelog

## 1.2.1

- "Confirmed today" no longer goes down when sent files are deleted or edited.
- The installer's last page has a checkbox to add a desktop icon.
- "Cancel all" during a copy in Explorer no longer ends in an "invalid handle" error; the copy ends as an aborted operation.
- Hovering a bar of the speed chart shows its speed at once, even if the mouse is not perfectly still.
- Packs of small files now fill up to the 32 MB part size: no more limit of 1000 files, reused copies take no room, and the RAM write buffer no longer cuts a pack to a quarter of that.
- The open window reserves about 240 MiB less memory.
- In the light theme the titles of the first-run and sign-in screens are readable again.

## 1.2.0

- Uploads no longer lists or counts unsent files of a drive that was unmounted.
- Choosing Quit in the tray while the window is hidden now shows the window with its confirmation.
- With every upload paused, Uploads says it is paused instead of idle, and "Resume all" resumes them.
- The drive size number is limited to what the chosen unit allows (8192 TB, 8 PB), so changing the unit can no longer produce a size error.
- Pressing X a second time, or after choosing to stop the agent, now closes or hides the window at once even if the agent does not answer.
- With small files grouped, Uploads shows one row per package of up to 1000 files, with what Windows has handed over and what has been sent; opening a package shows its files.
- Going back to 1.0.1 works with no manual step: each drive's previous catalog is kept as it was (one copy at most). Files added after the upgrade do not show in the older version, and it can no longer save its file list to Telegram over a newer one.
- Removing a drive is refused while the folder of another version holds files that exist only there, and restoring a drive waits until it has been upgraded.
- Screens and dialogs show much less fixed text, and the technical settings (cache cleanup and folder, thumbnails, memory buffer) sit in a closed Advanced section.
- Each drive now has its own RAM write buffer (1 GB by default, scaled down so the defaults together stay within 20% of the PC's memory). You can set it per drive, above 4 GB if you want, up to the physical memory; above 20% TeleFS warns but does not block. The installer does not ask for this size.
- The folder of imported chats is named /Canais in Portuguese and /Channels in English. A drive keeps the name it already has when the language changes.
- An encrypted drive can remember its password on this PC, so it opens after a restart without asking. It is off by default and anyone using that Windows account can then open the drive; turning it off, removing the drive or signing out deletes it.
- An encrypted drive with a remembered password and automatic mounting now mounts by itself after a restart, so its pending uploads go on.
- A file still being created, copied or discarded is no longer synced to other PCs as empty, and another program closing it mid-copy no longer starts its upload.
- Cancelling an upload now asks first, because it removes the file from the drive.
- More screens and error messages are translated into Portuguese, with decimal commas, and the window holds up better at its smallest size.
- A file still being copied when TeleFS closed or the drive was force-unmounted is not uploaded as complete: what is saved on disk is held for your decision, and what was only in the memory buffer is lost and must be copied again.
- Sync-log batches are serialized per volume, and read cursors never move backwards.
- A refused unmount no longer stops a mounted drive from syncing.
- A drive left partly unmounted says that syncing and backups are stopped, and offers to unmount it again.
- While a drive is partly unmounted, the window keeps its upload counts current and says when everything has been uploaded.
- Sync keeps running while small files are sent in groups, without saving false conflict copies.
- Disabling sync stops queued passes before they read and active passes before they publish.
- Turning sync off, unmounting or signing out now prevents later sync messages from being sent.
- Snapshot heads are accepted on synced drives only when their catalog is tied to a validated sync-log position.
- Pause and resume one upload or all of them; a paused upload stays paused after a restart, keeps the parts already confirmed and lets a large part that is already being sent finish.
- Cancelling an upload remains available while a large in-flight part finishes pausing.
- Upload pause and resume controls return to the correct state after reconnecting.
- Back up the file list once a day at a set time.
- The automatic file list backup now runs every 24 hours by default, instead of every 15 minutes, and 1 hour is the shortest choice. A saved interval under 1 hour becomes 24 hours, so a restore on another PC can be up to a day behind.
- Choosing another unit for the backup frequency converts the number shown and keeps the frequency.
- Importing a chat with "Photos" also brings ordinary (compressed) photos, not only the ones sent as files.
- Limit the read cache by age as well as size, or set no size limit.
- Files copied inside a drive reuse the parts already on Telegram instead of uploading them again.
- Check for updates from the app; the downloaded installer is verified before it is offered.
- Keep a drive in step between your PCs: off by default, switched on per drive.
- Sync reports when remote changes could not be checked instead of showing the drive as up to date.
- Live sync recovers a published record after a crash; long chat listings resume where they stopped.
- Uploads continue while drive sync reads remote history.
- Group small files into one upload (experimental, on by default). The switch takes effect at once on mounted drives, also for files already waiting.
- Cancelling a copy returns sooner: large files start uploading before the write buffer fills.
- The upload speed chart has a text description for screen readers.
- Signing out and shutting down cancel stalled authentication requests.
- Concurrent upload writers recheck stale plans before sending parts, so completed parts are not resent.
- A damaged preview cache is read again from Telegram instead of being served.
- Sync conflict copies of very long names stay openable.
- Unmounting stops a grouped upload in progress; it is reconciled on the next run.
- Drive sync no longer confirms changes it has not read yet.
- Truncating a file while it is being written no longer risks a crash.
- Very long conflict names no longer stall sync, changing the write buffer size cannot crash a write, and the thumbnail index no longer grows with old versions.
- A file imported or created on a new PC before its first sync is kept.
- Concurrent thumbnail loading stays within the cache limit.
- Shutting down during a new PC's first sync no longer puts its local files at risk.
- A thumbnail that fails to save leaves no temporary file behind.
- A file renamed on another PC after you deleted it comes back readable, or stays deleted if its content is gone.
- A change from another PC that cannot be applied no longer stops sync.

## 1.1.0

- Imported Telegram chats and mapped folder channels appear as read-only folders that stay up to date.
- Choose the size a drive reports to Windows; used space now reflects the files stored.
- Thumbnails and program icons can be cached in the background, with a size limit per drive; off until you turn it on.
- Clearer backup screen: friendly frequency choices, the time of the last backup and the folder destinations.
- Listings and lookups no longer wait behind a large upload queue.
- Uploads wait as long as Telegram asks after a FloodWait, and downloads copy less data in memory.
- Copying a file into a folder with its own channel forwards it there instead of uploading it again.

## 1.0.2

- Startup no longer hangs when Telegram does not answer: the app connects to the agent right away and shows the connection state.
- The upload screen now shows queued and in-flight parts.
- Many small files upload in parallel instead of two at a time.

## 1.0.1

- Slow upload connections no longer hold back a file: stuck parts are re-sent on another connection.
- Failed connections are always marked and rebuilt; real errors are never hidden behind FLOOD_WAIT.
- Faster small files, configurable upload part size and lighter downloads.
- Refined upload screen and "Add drive" dialog.
- Stronger default Argon2id cost for encrypted drives.

## 1.0.0

First stable release of Rust TeleFS, a Windows drive backed by Telegram, written 100% in Rust.

- A drive in Windows Explorer whose files are stored in your own private Telegram channel.
- Two write modes: **Save my SSD** and **Safer on power loss**, with a RAM write buffer of up to 1 GB.
- Optional encryption of your data.
- Windows installer (NSIS) available in Brazilian Portuguese and English.
- System tray icon with quick access to the app.
- Option to start with Windows.
