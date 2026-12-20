//! What the desktop app does when it cannot start: write the error to a log file and tell the
//! user in a message box, instead of closing without a word (the app has no console).

use std::io::Write;
use std::path::{Path, PathBuf};

/// `<data dir>\logs\ui-error.log`, next to the agent logs.
pub fn log_path() -> Option<PathBuf> {
    telefs_ipc::data_dir::resolve().map(|d| d.join("logs").join("ui-error.log"))
}

#[cfg(test)]
fn log_path_in(data_dir: Option<PathBuf>, appdata: Option<PathBuf>) -> Option<PathBuf> {
    data_dir_in(data_dir, appdata).map(|d| d.join("logs").join("ui-error.log"))
}

#[cfg(test)]
fn data_dir_in(data_dir: Option<PathBuf>, appdata: Option<PathBuf>) -> Option<PathBuf> {
    telefs_ipc::data_dir::resolve_from(data_dir, None, appdata, |_| false)
}

/// Set when the window could not draw with Direct3D 12 / Vulkan (e.g. an old integrated GPU
/// with no driver for them); later starts draw with OpenGL instead.
pub fn opengl_marker() -> Option<PathBuf> {
    telefs_ipc::data_dir::resolve().map(|d| d.join("use-opengl"))
}

#[cfg(test)]
fn opengl_marker_in(data_dir: Option<PathBuf>, appdata: Option<PathBuf>) -> Option<PathBuf> {
    data_dir_in(data_dir, appdata).map(|d| d.join("use-opengl"))
}

/// Whether this PC should draw with OpenGL.
pub fn use_opengl() -> bool {
    opengl_marker().is_some_and(|marker| marker.exists())
}

pub fn remember_opengl(marker: &Path) -> std::io::Result<()> {
    if let Some(dir) = marker.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(marker, b"wgpu failed on this PC\n")
}

/// A failure of the Direct3D 12 / Vulkan path, while not on OpenGL yet.
pub fn should_fall_back_to_opengl(error: &str, on_opengl: bool) -> bool {
    !on_opengl && error.to_ascii_lowercase().contains("wgpu")
}

/// Remembers OpenGL and starts a new copy of the app, which waits for this one to exit.
/// Returns false when that was not possible (the caller then reports the error).
pub fn restart_with_opengl() -> bool {
    let Some(marker) = opengl_marker() else {
        return false;
    };
    if remember_opengl(&marker).is_err() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    std::process::Command::new(exe)
        .env(RESTARTED_ENV, "1")
        .spawn()
        .is_ok()
}

/// Set on the copy started by [`restart_with_opengl`].
pub const RESTARTED_ENV: &str = "TELEFS_UI_RESTARTED";

/// Appends one line: Unix time, then the error.
pub fn write_report(log: &Path, unix_time: i64, error: &str) -> std::io::Result<()> {
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    writeln!(file, "{unix_time} {error}")
}

/// The text of the message box.
pub fn message(portuguese: bool, error: &str, log: Option<&Path>) -> String {
    let (intro, saved) = if portuguese {
        ("O TeleFS não conseguiu abrir.", "O erro foi salvo em")
    } else {
        ("TeleFS could not open.", "The error was saved to")
    };
    match log {
        Some(log) => format!("{intro}\n\n{error}\n\n{saved}:\n{}", log.display()),
        None => format!("{intro}\n\n{error}"),
    }
}

/// Logs the error and shows it in a message box.
pub fn report(error: &str) {
    let unix_time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let log = log_path().filter(|log| write_report(log, unix_time, error).is_ok());
    let portuguese = crate::settings::PrefsFile::default_location()
        .map(|prefs| prefs.load())
        .and_then(|prefs| prefs.lang)
        .map_or_else(system_is_portuguese, |lang| lang == crate::i18n::Lang::PtBr);
    show(&message(portuguese, error, log.as_deref()));
}

#[cfg(windows)]
fn system_is_portuguese() -> bool {
    // SAFETY: plain query of the user's UI language.
    let lang = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    lang & 0x3ff == 0x16
}

#[cfg(not(windows))]
fn system_is_portuguese() -> bool {
    false
}

#[cfg(windows)]
fn show(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (text, title) = (wide(text), wide("TeleFS"));
    // SAFETY: both strings are NUL-terminated UTF-16 buffers alive for the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

#[cfg(not(windows))]
fn show(text: &str) {
    eprintln!("{text}");
}

#[cfg(test)]
mod tests;
