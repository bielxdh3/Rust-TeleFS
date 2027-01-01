//! Where TeleFS keeps its data. The agent and the window must agree, so both ask here.
//!
//! In order: the `TELEFS_DATA_DIR` environment variable; a portable marker next to the exe
//! (a `portable` file or a `TeleFS-data` folder), which puts the data in `<exe dir>\TeleFS-data`;
//! then `%APPDATA%\TeleFS`. Only the portable ZIP carries the marker, never the installer.

use std::path::{Path, PathBuf};

/// Folder next to the exe that holds the data of a portable copy.
pub const PORTABLE_DATA_DIR: &str = "TeleFS-data";
/// File next to the exe that turns a copy portable (the folder itself works too).
pub const PORTABLE_MARKER: &str = "portable";

/// Present when the person switched the reading back of uploads off.
pub const SKIP_UPLOAD_CHECK_FILE: &str = "skip-upload-check";
/// The rule with its inputs given, so it can be tested. `exists` says whether a path exists.
/// A file in the data folder whose presence turns on the experimental grouping of small files
/// into one upload: the window writes it, the agent looks for it at every mount.
pub const GROUP_SMALL_FILES_FILE: &str = "group-small-files";

/// Present when the person keeps the recycle bin only in the app, not as a folder in the drive.
pub const HIDE_TRASH_FOLDER_FILE: &str = "hide-trash-folder";
/// The same for the earlier versions folder. The engine finds it beside the one above.
pub const HIDE_VERSIONS_FOLDER_FILE: &str = "hide-versions-folder";

pub fn resolve_from(
    env_data_dir: Option<PathBuf>,
    exe_dir: Option<PathBuf>,
    roaming_app_data: Option<PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(dir) = env_data_dir {
        return Some(dir);
    }
    if let Some(exe_dir) = exe_dir {
        let data = exe_dir.join(PORTABLE_DATA_DIR);
        if exists(&exe_dir.join(PORTABLE_MARKER)) || exists(&data) {
            return Some(data);
        }
    }
    roaming_app_data.map(|a| a.join("TeleFS"))
}

/// The data folder of this process, from the real environment.
pub fn resolve() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    resolve_from(
        std::env::var_os("TELEFS_DATA_DIR").map(PathBuf::from),
        exe_dir,
        std::env::var_os("APPDATA").map(PathBuf::from),
        Path::exists,
    )
}
