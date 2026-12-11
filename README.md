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
  <img src="https://img.shields.io/badge/status-in%20development-FF4D7D" height="36" alt="In development">
</p>

> [!IMPORTANT]
> Project in development. There is no released Rust version yet. Nothing here should be read as a finished feature: the description below shows what the app does and will do.

---

## What it is

**Rust TeleFS** mounts your Telegram as a drive in Windows. After logging in, the drive appears in File Explorer and you copy, open, rename and delete files as you would on any disk. Behind the scenes, the data is stored in a private channel in your Telegram account.

It is an independent rewrite, written entirely in Rust, including the native interface.

## Planned features

| Feature | What the app does |
|---|---|
| **Login** | Sign in with a QR Code or a phone number, with support for two-step verification. |
| **Drive in File Explorer** | Configurable drive letter, mounted automatically, with the common file operations. |
| **Private channel** | Data is kept in a private channel that you choose or create. Nothing is public. |
| **Large files** | Larger files are split into parts, respecting Telegram's limit. |
| **Local cache** | Configurable folder and maximum size, for faster access. |
| **Optional encryption** | Content is encrypted and authenticated before it is sent, with the key protected by Windows. |
| **Synchronization** | Brings only the chosen conversations into the drive and keeps the catalog the same across computers. |
| **Background agent** | Keeps transfers and the drive working even with the window closed. |

## Why Rust

- **Lightweight:** no embedded browser, no Electron, no JavaScript or Node.js runtime.
- **Native:** the program is compiled for Windows and the interface is drawn in Rust, without a WebView.
- **Safe:** the Rust compiler eliminates many memory errors. Code that uses `unsafe` is kept to the minimum necessary.
- **Responsive:** network operations do not run on the interface thread, so File Explorer does not freeze.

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
| Driver | [WinFsp](https://winfsp.dev/) installed |
| Account | A Telegram account |
| API key | Your own `api_id` and `api_hash`, created at [my.telegram.org](https://my.telegram.org) (*API development tools*) |

> [!NOTE]
> Each person uses their own API key and their own account. Do not use keys from official Telegram apps: this goes against the terms of service and may lead to the account being blocked.

## Storage and limits

> [!IMPORTANT]
> The space used is that of your Telegram account, subject to Telegram's limits and terms of use. Rust TeleFS is not a backup service and does not guarantee the preservation of your files. Keep a copy of anything irreplaceable somewhere else.

## Status

In development. There is no released Rust version yet.

## Credits

This project is an independent rewrite of **Xerife TeleDisco**, created by **Xerife Tech** ([youtube.com/@xerifetech](https://www.youtube.com/@xerifetech)). The original application is at [github.com/XerifeTech-code/xerife-teledisco](https://github.com/XerifeTech-code/xerife-teledisco).

Rust TeleFS is not affiliated with Telegram.

## License

- **Original code (Xerife TeleDisco):** keeps its own restricted license, described in [LICENCA.txt](LICENCA.txt). It is not MIT.
- **New Rust code:** MIT, see [LICENSE](LICENSE).
