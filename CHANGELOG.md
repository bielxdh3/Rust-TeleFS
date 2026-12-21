# Changelog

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
