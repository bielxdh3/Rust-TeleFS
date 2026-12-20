TeleFS Rust distribution artifacts

This build is unsigned. The CI job uses no code-signing secrets and does not
sign or publish a release.

WinFsp 2.1 or newer is required for filesystem mounts. The installer includes and installs WinFsp
when it is missing or too old. The portable ZIP does not install WinFsp; install the official MSI
before using it:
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
The portable ZIP also holds a `portable` file: with it, the agent and the window keep all
their data in the TeleFS-data folder next to the executables instead of %APPDATA%\TeleFS, so
the folder can be moved with the program. Delete the `portable` file (and the TeleFS-data
folder) to use %APPDATA%\TeleFS again. TELEFS_DATA_DIR and telefs-agent.exe --data-dir
still take precedence.
