<p align="center">
  <img src="distribution/icons/telefs.svg" width="104" height="104" alt="Rust TeleFS logo">
</p>

<h1 align="center">Rust TeleFS</h1>

<p align="center">
  <a href="README.pt-BR.md"><img src="https://img.shields.io/badge/Leia%20em-Portugu%C3%AAs-22E1FF?labelColor=555555" height="32" alt="Leia em Português"></a>
</p>

<p align="center">
  <strong>Your Telegram storage, available as a Windows drive.</strong><br>
  Browse, copy, and manage files in File Explorer. Each drive uses a private channel in your own Telegram account.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/made%20with-Rust-000000?logo=rust&logoColor=white" height="32" alt="Made with Rust">
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078D6?logo=windows&logoColor=white" height="32" alt="Windows 10 and 11 x64">
  <img src="https://img.shields.io/badge/version-1.2.0-22E1FF" height="32" alt="Version 1.2.0">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-22E1FF" height="32" alt="MIT License"></a>
</p>

---

## Overview

**Rust TeleFS** puts a Telegram-backed drive in Windows File Explorer. Sign in, choose or create a drive, and use familiar file operations while TeleFS uploads and retrieves data in the background.

## Highlights in 1.2.0

### Keep a drive in step between your PCs

- Turn on sync for a drive and both PCs see each other's changes. It is off by default and switched on per drive. Turn it on first on the PC that has the files, then on the other one; both need version 1.2.0 or later.
- A new or changed file reaches the other PC after Telegram confirms its upload.
- When both PCs change the same file, both versions are kept, and the conflicting copy carries the name of the PC it came from. A change also wins over a deletion, so the edited file stays.
- The drive card shows changes left to send, conflicting copies to review, and when changes from other PCs could not be checked.

### Follow and control uploads

- See queued, uploading, retrying, confirmed, and failed items in the Transfers view.
- Pause or resume one upload or all uploads. Paused state survives an app restart, confirmed parts are kept, and the local file remains readable while its upload is paused.
- Upload many small files in parallel. File listings, lookups, and deletes stay responsive while a large upload queue is active.

### Organize files around Telegram

- Each drive stores its data in a private channel in your account.
- Route uploads from a top-level drive folder to one of your existing Telegram channels. Browse that channel's existing files in a read-only Telegram subfolder.
- Explicitly import selected Telegram chats as read-only folders. Files are grouped by type and streamed on demand without copying the entire conversation into the drive.

### Manage cache, copies, and recovery

- Set both age and size limits for the read cache, or choose no size limit while reserving free disk space.
- Copy files inside a drive without uploading the same remote parts again. Later edits to each copy remain independent.
- Optionally group small files into one upload. This is experimental, off by default, and applies from the next drive mount.
- Schedule a daily catalog backup and restore the latest saved catalog when needed.

### Check updates and keep working

- Check for updates when you choose; the check sends no telemetry and verifies the installer with its published SHA-256 hash.
- See Telegram connection status during startup, so a slow connection does not leave the window unavailable.

## How files move

```mermaid
flowchart LR
    Explorer["File Explorer"] --> TeleFS["Rust TeleFS"]
    TeleFS --> Pending["Local cache and upload queue"]
    Pending -->|"Telegram confirms the upload"| Channel["Your private Telegram channel"]
    Channel -->|"Read or restore"| TeleFS
```

An upload remains pending until Telegram confirms it. The background agent can keep transfers running while the window is closed; check Transfers for the confirmed status. Local staging is not a remote backup.

## Get started

1. Install [WinFsp](https://winfsp.dev/), which provides the Windows virtual drive.
2. Create your own `api_id` and `api_hash` at [my.telegram.org](https://my.telegram.org) under **API development tools**.
3. Open TeleFS, sign in with a QR code or phone number, and complete two-step verification if Telegram asks for it.
4. Create a drive, choose its storage and encryption settings, then copy files through File Explorer.

> Use your own Telegram API credentials. Do not use credentials that belong to an official Telegram application.

## Requirements

| Item | Details |
|---|---|
| System | Windows 10 or 11, 64-bit |
| Virtual drive | [WinFsp](https://winfsp.dev/) installed |
| Account | A Telegram account |
| API credentials | Your own `api_id` and `api_hash` from [my.telegram.org](https://my.telegram.org) |

## Data safety and privacy

- Optional client-side encryption protects file content before it is uploaded.
- Imported Telegram chats are selected by you and are read-only in TeleFS.
- Catalog backups can restore a drive on another PC. They are point-in-time snapshots; to keep two PCs in step, turn on sync for the drive.
- Telegram storage remains subject to Telegram's account limits and terms. TeleFS is not a backup service; keep another copy of irreplaceable files.

## License and affiliation

Rust TeleFS is available under the [MIT License](LICENSE) and is not affiliated with Telegram.
