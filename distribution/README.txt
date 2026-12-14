TeleFS Rust distribution artifacts

This build is unsigned. The CI job uses no code-signing secrets and does not
sign or publish a release.

WinFsp is required for filesystem mounts. It is a separate prerequisite and is
not bundled or installed by TeleFS. Get the official MSI from:
https://winfsp.dev/rel/
WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos.
Project: https://github.com/winfsp/winfsp
See LICENSE-winfsp.txt for its license and special exception terms.

The installer installs for the current Windows user under LocalAppData. Its
“Start TeleFS with Windows” option is checked only on a first install. An
existing choice is kept during upgrades, including an explicit opt-out. The
installer creates one autostart entry: the current user's TeleFS value under
HKCU\Software\Microsoft\Windows\CurrentVersion\Run. Uninstall removes it.
Uninstall keeps user data in %APPDATA%\TeleFS unless you select the separate
delete-data checkbox.

The portable ZIP contains the desktop UI, agent, and filesystem-host
executables. On first launch, the language selector is available on the first
screen and works without running the installer. It defaults to the Windows UI language.
The selected language and Windows sign-in choice are saved in
%APPDATA%\TeleFS\ui-settings.json as `language` (`pt-BR` or `en-US`) and
`start_with_windows` (`true` or `false`), alongside the other UI preferences.
When `TELEFS_DATA_DIR` is set, the UI uses `ui-settings.json` in that directory.
Run telefs-agent.exe with --data-dir to select a portable data directory.

Legacy backup is an explicit, copy-only operation. Preview sanitized settings:
  telefs-agent.exe --backup-legacy-from <legacy-data-dir> --backup-legacy-to <new-backup-dir>
Copy only after reviewing the preview:
  telefs-agent.exe --backup-legacy-from <legacy-data-dir> --backup-legacy-to <new-backup-dir> --confirm-copy
The confirmed run prints its current plan again and waits for `COPY` before writing.
The backup filters credentials, sessions, channels, indexes, caches, and remote
state. It never imports the backup or changes the legacy source.
