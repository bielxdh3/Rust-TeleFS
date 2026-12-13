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
sign-in autostart option is unchecked by default. Uninstall keeps user data in
%APPDATA%\TeleFS unless you select the separate delete-data checkbox.

The portable ZIP contains the current agent and filesystem-host executables.
It does not include a desktop UI, WinFsp, credentials, sessions, or user data.
Run telefs-agent.exe with --data-dir to select a portable data directory.

Legacy backup is an explicit, copy-only operation. Preview sanitized settings:
  telefs-agent.exe --backup-legacy-from <legacy-data-dir> --backup-legacy-to <new-backup-dir>
Copy only after reviewing the preview:
  telefs-agent.exe --backup-legacy-from <legacy-data-dir> --backup-legacy-to <new-backup-dir> --confirm-copy
The confirmed run prints its current plan again and waits for `COPY` before writing.
The backup filters credentials, sessions, channels, indexes, caches, and remote
state. It never imports the backup or changes the legacy source.
