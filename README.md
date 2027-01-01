<p align="center">
  <img src="distribution/icons/telefs.svg" width="128" height="128" alt="TeleFS">
</p>

<h1 align="center">Rust TeleFS</h1>

<p align="center">
  <a href="README.pt-BR.md"><img src="https://img.shields.io/badge/Leia%20em-Portugu%C3%AAs-22E1FF?labelColor=555555" height="36" alt="Leia em Português"></a>
</p>

<p align="center">
  <b>A Windows drive stored in your Telegram.</b><br>
  Your files appear in File Explorer as a disk and live in a private channel in your own account.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/made%20in-Rust-000000?logo=rust&logoColor=white" height="36" alt="Rust">
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078D6?logo=windows&logoColor=white" height="36" alt="Windows 10 and 11 x64">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-22E1FF" height="36" alt="MIT License"></a>
  <img src="https://img.shields.io/badge/release-1.0-22E1FF" height="36" alt="Release 1.0">
</p>

---

## What it is

**Rust TeleFS** mounts your Telegram as a drive in Windows. After logging in, the drive appears in File Explorer and you copy, open, rename and delete files as you would on any disk. Behind the scenes, the data is stored in a private channel in your Telegram account.

It is an independent rewrite, written entirely in Rust, including the native interface.

## Features

| Feature | What the app does |
|---|---|
| **Login** | Sign in with a QR Code or a phone number, with support for two-step verification. |
| **Drive in File Explorer** | Configurable drive letter, mounted automatically, with the common file operations. |
| **Private channel** | Data is kept in a private channel that you choose or create. Nothing is public. |
| **Large files** | Larger files are split into parts, respecting Telegram's limit. They go in 32 MB parts: if the connection drops, only the parts in progress (up to 4) are sent again (in the mode that saves to the SSD, this also holds if the app closes). |
| **Local cache** | Configurable folder and maximum size, for faster access. |
| **Optional encryption** | Content is encrypted and authenticated before it is sent, with the key protected by Windows. |
| **Synchronization** | Brings only the chosen conversations into the drive and keeps the catalog the same across computers. |
| **Background agent** | Keeps transfers and the drive working even with the window closed. |

## Why Rust

- **Lightweight:** no embedded browser, no Electron, no JavaScript or Node.js runtime.
- **Native:** the program is compiled for Windows and the interface is drawn in Rust, without a WebView.
- **Safe:** the Rust compiler eliminates many memory errors. Code that uses `unsafe` is kept to the minimum necessary.
- **Responsive:** network operations do not run on the interface thread, so File Explorer does not freeze.

## Why TeleFS

**A real drive in File Explorer: light, ad-free, and easy on your SSD when uploading.**

| | **TeleFS** | [Tele2Drive](https://github.com/dimzfrantic/Tele2Drive) | [Telegram Drive](https://github.com/caamer20/Telegram-Drive) |
|---|---|---|---|
| **Ads** | **None** | None found | **Yes:** sponsor ads in the free version; a US$ 5 license removes them |
| Saves your SSD (TBW) while uploading | **Yes, by default:** the copy goes into RAM. It is fast while the file fits the buffer (1 GB, less on PCs with little RAM); beyond that it runs at upload speed. Until Telegram confirms, keep the PC on | Direct upload, no disk, but the copy is slower; the fast copy uses a disk cache | Uploads from the original files; no drive in File Explorer (WebDAV optional) |
| Installer download | **about 13 MB** | about 138 MB | about 35 MB |
| RAM at idle (Task Manager "Memory", before sign-in) | **about 14 MB** | about 32 MB | about 43 MB |
| Built with | Rust, native interface | JavaScript, Electron, rclone | Rust and Tauri (web interface) |
| Optional encryption | XChaCha20-Poly1305: a tampered file is detected | AES-256-CTR: file contents are not authenticated | XChaCha20-Poly1305 (beta, not audited) |
| Drive in File Explorer | **Yes** | Yes | No (own window; WebDAV optional) |
| Own Telegram API key | Not needed with the official installer | You create and enter one | You create and enter one |

Based on the public pages and source code of each project on 31 December 2026. Speed was not compared. RAM: median of 3 runs on a GitHub-hosted Windows machine, TeleFS 1.0.1, Tele2Drive 0.11.3, Telegram Drive 4.7.2. In the same test, committed private memory (Private Bytes), which is not the same as RAM in use, was higher for TeleFS: 302 MB, against 139 MB for Tele2Drive and 123 MB for Telegram Drive.

## How it works

```text
File Explorer
        |
      WinFsp
        |
  Rust agent ---- Local cache
        |
Telegram (private channel)
```

- **WinFsp** is the open-source driver that creates the virtual drive in Windows and forwards File Explorer operations to the agent.
- The **agent** keeps the catalog of folders and files, the cache and the send queue, and talks to Telegram through the official MTProto protocol.
- Each file is written as one or more parts in the private channel. The catalog is also saved in the channel, so the drive can be restored on another computer.
- The send is only confirmed after Telegram confirms the write. Until then, the file stays pending in the cache.

## Requirements

| Item | Details |
|---|---|
| System | Windows 10 or 11, 64-bit |
| Driver | [WinFsp](https://winfsp.dev/); install it before TeleFS (the 1.0.1 installer can hang without it) |
| Account | A Telegram account |
| API key | Included in the official installer. Building from source needs your own, from [my.telegram.org](https://my.telegram.org) |

> [!NOTE]
> Each person signs in with their own account. If you build from source, do not use keys from official Telegram apps: this goes against the terms of service and may lead to the account being blocked.

## Measured speed

| File | Size | Connection (upload) | Write buffer | Time to confirmed on Telegram | Average |
|---|---|---|---|---|---|
| Windows 11 x64 ISO | 8.7 GB | 120 Mbps | RAM, 1024 MB | 15 min 11 s | 9.6 MB/s (~77 Mbps) |
| Windows 10 x64 ISO | 4.7 GB | 143 Mbps | RAM, 1024 MB | 15 min 39 s | 5.0 MB/s (~40 Mbps) |

Time counts from the start of the copy until every part is confirmed on Telegram.

## Storage and limits

> [!IMPORTANT]
> The space used is that of your Telegram account, subject to Telegram's limits and terms of use. Rust TeleFS is not a backup service and does not guarantee the preservation of your files. Keep a copy of anything irreplaceable somewhere else.

## Status

Version 1.0.1.

Rust TeleFS is not affiliated with Telegram.

## License

- MIT ([LICENSE](LICENSE)).
