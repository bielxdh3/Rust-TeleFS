//! Windows integration for the desktop window: tray, registry opt-ins, Explorer, and WinFsp
//! detection. Agent requests never pass through this module; those remain on `crates/ipc`.

use crate::model::{Effect, Environment, TrayCommand, TrayEntry, WinFsp};
use crate::settings::{PrefsFile, UiPrefs};
use egui::Context;
#[cfg(windows)]
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum PlatformOutput {
    Environment(Environment),
    MountFolder(String),
}

#[cfg(test)]
mod clipboard_writer_tests {
    use super::*;

    #[derive(Default)]
    struct RecordingClipboardWriter(Vec<String>);

    impl ClipboardWriter for RecordingClipboardWriter {
        fn write_text(&mut self, text: &str) -> Result<(), String> {
            self.0.push(text.to_owned());
            Ok(())
        }
    }

    #[test]
    fn copy_text_effect_reaches_the_clipboard_writer() {
        let mut writer = RecordingClipboardWriter::default();

        copy_text_effect(Effect::CopyText("one\ntwo".into()), &mut writer).unwrap();

        assert_eq!(writer.0, ["one\ntwo"]);
    }

    #[test]
    fn a_recovery_key_is_written_as_a_secret() {
        #[derive(Default)]
        struct Kinds(Vec<&'static str>);
        impl ClipboardWriter for Kinds {
            fn write_text(&mut self, _: &str) -> Result<(), String> {
                self.0.push("text");
                Ok(())
            }

            fn write_secret(&mut self, _: &str) -> Result<(), String> {
                self.0.push("secret");
                Ok(())
            }
        }
        let mut writer = Kinds::default();
        let secret = telefs_ipc::protocol::Secret::new("AAAA-BBBB");

        copy_text_effect(Effect::CopySecret(secret), &mut writer).unwrap();

        assert_eq!(writer.0, ["secret"]);
    }
}

#[cfg(all(test, windows))]
mod windows_clipboard_tests {
    use super::*;
    use windows_sys::Win32::System::DataExchange::{
        EmptyClipboard, EnumClipboardFormats, IsClipboardFormatAvailable, RegisterClipboardFormatW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetDesktopWindow;

    struct ClearClipboardOnDrop {
        owner: windows_sys::Win32::Foundation::HWND,
    }

    impl Drop for ClearClipboardOnDrop {
        fn drop(&mut self) {
            let Ok(_clipboard) = open_clipboard(self.owner) else {
                return;
            };
            // SAFETY: this test only installs data after confirming the clipboard was empty.
            unsafe { EmptyClipboard() };
        }
    }

    #[test]
    fn windows_clipboard_round_trips_unicode_text_when_available() {
        // A test process has no active window, so the desktop window stands in as clipboard owner.
        let owner = unsafe { GetDesktopWindow() };
        if owner.is_null() {
            eprintln!("skipping Windows clipboard test: no clipboard window is available");
            return;
        }
        let clipboard = match open_clipboard(owner) {
            Ok(clipboard) => clipboard,
            Err(_) => {
                eprintln!("skipping Windows clipboard test: no clipboard window is available");
                return;
            }
        };
        // SAFETY: the clipboard is open while its formats are checked.
        let is_empty = unsafe { EnumClipboardFormats(0) } == 0;
        drop(clipboard);
        if !is_empty {
            eprintln!("skipping Windows clipboard test: preserving existing clipboard contents");
            return;
        }

        let _clear_clipboard = ClearClipboardOnDrop { owner };
        let text = "TeleFS clipboard test — Português\nsecond line";
        let mut writer = WindowsClipboardWriter { owner };
        writer.write_text(text).unwrap();

        assert_eq!(read_clipboard_text(owner).unwrap(), text);

        // A secret is kept out of the clipboard's history and cloud, and taken back.
        writer.write_secret("AAAA-BBBB").unwrap();
        assert_eq!(read_clipboard_text(owner).unwrap(), "AAAA-BBBB");
        for name in [
            "ExcludeClipboardContentFromMonitorProcessing",
            "CanIncludeInClipboardHistory",
            "CanUploadToCloudClipboard",
        ] {
            let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            // SAFETY: the name is NUL-terminated, and both calls only read.
            let there =
                unsafe { IsClipboardFormatAvailable(RegisterClipboardFormatW(name.as_ptr())) };
            assert_ne!(there, 0);
        }
        writer.clear_secret().unwrap();
        assert!(read_clipboard_text(owner).is_err());
    }
}

trait ClipboardWriter {
    fn write_text(&mut self, text: &str) -> Result<(), String>;

    /// [`ClipboardWriter::write_text`] of a secret.
    fn write_secret(&mut self, text: &str) -> Result<(), String> {
        self.write_text(text)
    }

    /// Take back what [`ClipboardWriter::write_secret`] put there, if it is still there.
    fn clear_secret(&mut self) -> Result<(), String> {
        Ok(())
    }
}

fn copy_text_effect(effect: Effect, clipboard: &mut impl ClipboardWriter) -> Result<(), String> {
    match effect {
        Effect::CopyText(text) => clipboard.write_text(&text),
        Effect::CopySecret(secret) => clipboard.write_secret(secret.expose()),
        Effect::ClearSecretCopy => clipboard.clear_secret(),
        _ => Err("Only copy-text effects can be written to the clipboard.".into()),
    }
}

#[cfg(windows)]
fn clipboard_error(error: u32) -> String {
    crate::tf!("Windows clipboard operation failed (error {})", error)
}

#[cfg(windows)]
struct ClipboardOpenGuard;

#[cfg(windows)]
impl Drop for ClipboardOpenGuard {
    fn drop(&mut self) {
        // SAFETY: this guard is created only after OpenClipboard succeeds and closes it once.
        unsafe { windows_sys::Win32::System::DataExchange::CloseClipboard() };
    }
}

#[cfg(windows)]
fn open_clipboard(
    owner: windows_sys::Win32::Foundation::HWND,
) -> Result<ClipboardOpenGuard, String> {
    use std::{thread, time::Duration};
    use windows_sys::Win32::{Foundation::GetLastError, System::DataExchange::OpenClipboard};

    if owner.is_null() {
        return Err(
            crate::i18n::tr("There is no active window for the clipboard operation").into_owned(),
        );
    }

    let mut last_error = 0;
    for attempt in 0..5 {
        // SAFETY: the owner is a live TeleFS window on this UI thread while the effect runs.
        if unsafe { OpenClipboard(owner) } != 0 {
            return Ok(ClipboardOpenGuard);
        }
        // SAFETY: capture the thread-local Windows error immediately after OpenClipboard fails.
        last_error = unsafe { GetLastError() };
        if attempt < 4 {
            thread::sleep(Duration::from_millis(10));
        }
    }
    Err(clipboard_error(last_error))
}

#[cfg(all(test, windows))]
struct GlobalMemoryLock(windows_sys::Win32::Foundation::HGLOBAL);

#[cfg(all(test, windows))]
impl Drop for GlobalMemoryLock {
    fn drop(&mut self) {
        // SAFETY: this guard is created only after GlobalLock succeeds and unlocks once.
        unsafe { windows_sys::Win32::System::Memory::GlobalUnlock(self.0) };
    }
}

/// For text selected on screen; a clipboard held by another program just misses this copy.
pub fn copy_to_system_clipboard(text: &str) {
    #[cfg(windows)]
    {
        let mut clipboard = WindowsClipboardWriter {
            // SAFETY: called on the UI thread while its TeleFS window is active.
            owner: unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() },
        };
        let _ = clipboard.write_text(text);
    }
    #[cfg(not(windows))]
    let _ = text;
}

#[cfg(windows)]
struct WindowsClipboardWriter {
    owner: windows_sys::Win32::Foundation::HWND,
}

/// The clipboard's change counter after the last secret was put there; 0 for none.
#[cfg(windows)]
static SECRET_COPY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Beside a secret on the open clipboard: a zero under a format Windows reads as "keep this out of
/// the history and the cloud".
#[cfg(windows)]
fn keep_off_the_record(name: &str) -> Result<(), String> {
    use windows_sys::Win32::{
        Foundation::{GetLastError, GlobalFree},
        System::{
            DataExchange::{RegisterClipboardFormatW, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc},
        },
    };

    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the name is NUL-terminated and only read.
    let format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
    // SAFETY: four zeroed bytes; released below unless SetClipboardData takes them.
    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4) };
    if format == 0 || memory.is_null() {
        // SAFETY: read the thread-local error of whichever call failed last.
        let error = unsafe { GetLastError() };
        if !memory.is_null() {
            // SAFETY: never handed to the clipboard.
            unsafe { GlobalFree(memory) };
        }
        return Err(clipboard_error(error));
    }
    // SAFETY: the clipboard is open, and ownership transfers only if the call succeeds.
    if unsafe { SetClipboardData(format, memory) }.is_null() {
        let error = unsafe { GetLastError() };
        // SAFETY: the failed call did not transfer memory ownership.
        unsafe { GlobalFree(memory) };
        return Err(clipboard_error(error));
    }
    Ok(())
}

#[cfg(windows)]
impl ClipboardWriter for WindowsClipboardWriter {
    fn write_text(&mut self, text: &str) -> Result<(), String> {
        self.write(text, false)
    }

    fn write_secret(&mut self, text: &str) -> Result<(), String> {
        self.write(text, true)?;
        // SAFETY: only reads a counter.
        let copied =
            unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
        SECRET_COPY.store(copied, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn clear_secret(&mut self) -> Result<(), String> {
        use windows_sys::Win32::{
            Foundation::GetLastError,
            System::DataExchange::{EmptyClipboard, GetClipboardSequenceNumber},
        };

        let copied = SECRET_COPY.swap(0, std::sync::atomic::Ordering::SeqCst);
        // Something else was copied since: it stays.
        // SAFETY: only reads a counter.
        if copied == 0 || unsafe { GetClipboardSequenceNumber() } != copied {
            return Ok(());
        }
        let _clipboard = open_clipboard(self.owner)?;
        // SAFETY: the clipboard is open with a non-null owner window on this UI thread.
        if unsafe { EmptyClipboard() } == 0 {
            // SAFETY: read the thread-local error immediately after the failure.
            return Err(clipboard_error(unsafe { GetLastError() }));
        }
        Ok(())
    }
}

#[cfg(windows)]
impl WindowsClipboardWriter {
    fn write(&mut self, text: &str, secret: bool) -> Result<(), String> {
        use windows_sys::Win32::{
            Foundation::{GetLastError, GlobalFree},
            System::{
                DataExchange::{EmptyClipboard, SetClipboardData},
                Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
                Ole::CF_UNICODETEXT,
            },
        };

        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = utf16
            .len()
            .checked_mul(std::mem::size_of::<u16>())
            .ok_or_else(|| crate::i18n::tr("Clipboard text is too large").into_owned())?;
        // SAFETY: GlobalAlloc takes only flags and a byte count; the resulting movable handle is
        // released below unless SetClipboardData transfers it to Windows.
        let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) };
        if memory.is_null() {
            // SAFETY: read the thread-local error immediately after GlobalAlloc fails.
            return Err(clipboard_error(unsafe { GetLastError() }));
        }
        // SAFETY: memory is a valid movable global allocation that has not been freed or transferred.
        let destination = unsafe { GlobalLock(memory) } as *mut u16;
        if destination.is_null() {
            // Capture the failure before freeing memory, which can change the thread error.
            let error = unsafe { GetLastError() };
            // SAFETY: memory is still owned by this function and was not locked or transferred.
            unsafe { GlobalFree(memory) };
            return Err(clipboard_error(error));
        }
        // SAFETY: both buffers hold `utf16.len()` writable/readable u16 values; the global block is
        // large enough because it was allocated from the checked byte count above.
        unsafe { std::ptr::copy_nonoverlapping(utf16.as_ptr(), destination, utf16.len()) };
        // SAFETY: GlobalLock succeeded for this handle and the copy is complete.
        unsafe { GlobalUnlock(memory) };

        let _clipboard = match open_clipboard(self.owner) {
            Ok(guard) => guard,
            Err(error) => {
                // SAFETY: memory is still owned by this function because SetClipboardData was not called.
                unsafe { GlobalFree(memory) };
                return Err(error);
            }
        };
        // SAFETY: the clipboard is open with a non-null owner window on this UI thread.
        if unsafe { EmptyClipboard() } == 0 {
            // Capture the API error before freeing the allocation.
            let error = unsafe { GetLastError() };
            // SAFETY: memory is still owned by this function because ownership was not transferred.
            unsafe { GlobalFree(memory) };
            return Err(clipboard_error(error));
        }
        // SAFETY: the clipboard is open, memory is movable, contains NUL-terminated UTF-16, and
        // ownership transfers to Windows only if SetClipboardData succeeds.
        if unsafe { SetClipboardData(CF_UNICODETEXT.into(), memory) }.is_null() {
            let error = unsafe { GetLastError() };
            // SAFETY: the failed call did not transfer memory ownership.
            unsafe { GlobalFree(memory) };
            return Err(clipboard_error(error));
        }
        if secret {
            for name in [
                "ExcludeClipboardContentFromMonitorProcessing",
                "CanIncludeInClipboardHistory",
                "CanUploadToCloudClipboard",
            ] {
                if let Err(error) = keep_off_the_record(name) {
                    // rather no copy than one that is kept
                    // SAFETY: the clipboard is still open.
                    unsafe { EmptyClipboard() };
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
fn read_clipboard_text(owner: windows_sys::Win32::Foundation::HWND) -> Result<String, String> {
    use std::{mem::size_of, slice};
    use windows_sys::Win32::{
        Foundation::{GetLastError, HGLOBAL},
        System::{
            DataExchange::{GetClipboardData, IsClipboardFormatAvailable},
            Memory::{GlobalLock, GlobalSize},
            Ole::CF_UNICODETEXT,
        },
    };

    let _clipboard = open_clipboard(owner)?;
    // SAFETY: the clipboard is open while its available formats are inspected.
    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT.into()) } == 0 {
        return Err(crate::i18n::tr("The clipboard does not contain Unicode text").into_owned());
    }
    // SAFETY: the clipboard is open and contains CF_UNICODETEXT.
    let data = unsafe { GetClipboardData(CF_UNICODETEXT.into()) };
    if data.is_null() {
        // SAFETY: capture the failure immediately after GetClipboardData returns null.
        return Err(clipboard_error(unsafe { GetLastError() }));
    }
    let memory = data as HGLOBAL;
    // SAFETY: `memory` is the CF_UNICODETEXT global block returned by the open clipboard.
    let source = unsafe { GlobalLock(memory) } as *const u16;
    if source.is_null() {
        // SAFETY: capture the failure immediately after GlobalLock returns null.
        return Err(clipboard_error(unsafe { GetLastError() }));
    }
    let _locked = GlobalMemoryLock(memory);
    // SAFETY: the clipboard owns this valid global block; GlobalSize reports its allocated bytes.
    let units_len = unsafe { GlobalSize(memory) } / size_of::<u16>();
    // SAFETY: the locked global block contains `units_len` u16 values, and the lock guard keeps it valid.
    let units = unsafe { slice::from_raw_parts(source, units_len) };
    let end = units
        .iter()
        .position(|unit| *unit == 0)
        .ok_or_else(|| crate::i18n::tr("Clipboard text is not NUL-terminated").into_owned())?;
    String::from_utf16(&units[..end])
        .map_err(|_| crate::i18n::tr("Clipboard text is not valid Unicode").into_owned())
}

#[cfg(not(windows))]
struct EguiClipboardWriter<'a> {
    ctx: &'a Context,
}

#[cfg(not(windows))]
impl ClipboardWriter for EguiClipboardWriter<'_> {
    fn write_text(&mut self, text: &str) -> Result<(), String> {
        self.ctx.copy_text(text.to_owned());
        Ok(())
    }
}

#[cfg(windows)]
pub struct DesktopInstance {
    handle: windows_sys::Win32::Foundation::HANDLE,
    shutdown_event: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl DesktopInstance {
    /// Claim the one window for this Windows user, or bring the existing one forward.
    pub fn claim() -> Result<Option<Self>, String> {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "current-user".into());
        let name = format!(r"Local\TeleFS.Desktop.{user}");
        let shutdown_event = format!(r"Local\TeleFS.DesktopShutdown.{user}");
        let instance = claim_named_instance(&name, &shutdown_event)?;
        if instance.is_none() {
            reveal_existing_desktop_window();
        }
        Ok(instance)
    }

    /// Ask the running desktop to close for an update, then wait for it to release its instance lock.
    pub fn request_shutdown() -> Result<(), String> {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, GetLastError, WAIT_OBJECT_0},
            System::Threading::{
                EVENT_MODIFY_STATE, OpenEventW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
                WaitForSingleObject,
            },
        };

        let user = std::env::var("USERNAME").unwrap_or_else(|_| "current-user".into());
        let mutex_name = format!(r"Local\TeleFS.Desktop.{user}");
        let event_name = format!(r"Local\TeleFS.DesktopShutdown.{user}");
        let mutex_name: Vec<u16> = mutex_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let event_name: Vec<u16> = event_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: the object name is NUL-terminated and remains valid for the call.
        let mutex = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, mutex_name.as_ptr()) };
        if mutex.is_null() {
            // SAFETY: read the thread-local error immediately after OpenMutexW.
            let code = unsafe { GetLastError() };
            return if code == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(format!(
                    "Windows could not inspect the TeleFS desktop lock ({code})"
                ))
            };
        }

        // SAFETY: the event name is NUL-terminated and remains valid for the call.
        let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, event_name.as_ptr()) };
        if event.is_null() {
            // SAFETY: the mutex handle is valid; this zero-timeout wait handles an app that exited
            // between opening its lock and opening its shutdown event.
            let result = unsafe { WaitForSingleObject(mutex, 0) };
            // SAFETY: the mutex handle was opened successfully and has not been closed yet.
            unsafe { CloseHandle(mutex) };
            if result == WAIT_OBJECT_0 {
                return Ok(());
            }
            return Err(
                "The running TeleFS desktop must be closed manually before updating.".into(),
            );
        }

        // SAFETY: the event handle is open with EVENT_MODIFY_STATE access.
        let signalled = unsafe { SetEvent(event) };
        // SAFETY: both handles were opened successfully and are closed exactly once.
        unsafe { CloseHandle(event) };
        if signalled == 0 {
            // SAFETY: the mutex handle was opened successfully and remains valid.
            let code = unsafe { GetLastError() };
            // SAFETY: close the remaining opened handle.
            unsafe { CloseHandle(mutex) };
            return Err(format!(
                "Windows could not close the TeleFS desktop ({code})"
            ));
        }

        // SAFETY: the mutex handle is valid; wait at most sixty seconds for the UI to exit.
        let result = unsafe { WaitForSingleObject(mutex, 60_000) };
        // SAFETY: the mutex handle was opened successfully and is closed exactly once.
        unsafe { CloseHandle(mutex) };
        if result == WAIT_OBJECT_0 {
            Ok(())
        } else {
            Err("The TeleFS desktop did not close in time; close it and retry.".into())
        }
    }

    pub fn shutdown_requested(&self) -> bool {
        use windows_sys::Win32::{
            Foundation::WAIT_OBJECT_0, System::Threading::WaitForSingleObject,
        };
        // SAFETY: the event handle is owned by this instance and a zero timeout only polls it.
        unsafe { WaitForSingleObject(self.shutdown_event, 0) == WAIT_OBJECT_0 }
    }
}

#[cfg(windows)]
fn claim_named_instance(
    name: &str,
    shutdown_event_name: &str,
) -> Result<Option<DesktopInstance>, String> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::{CreateEventW, CreateMutexW},
    };

    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let shutdown_event_name: Vec<u16> = shutdown_event_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: the event name is NUL-terminated and owned through the native call.
    let shutdown_event =
        unsafe { CreateEventW(std::ptr::null(), 1, 0, shutdown_event_name.as_ptr()) };
    if shutdown_event.is_null() {
        // SAFETY: read the thread-local error immediately after CreateEventW.
        let code = unsafe { GetLastError() };
        return Err(crate::tf!(
            "Windows could not create the desktop shutdown signal ({})",
            code
        ));
    }
    // SAFETY: the mutex name is NUL-terminated and remains alive throughout the call.
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    if handle.is_null() {
        // Capture the thread-local Windows error before making another system call.
        let code = unsafe { GetLastError() };
        // SAFETY: the event handle was created successfully and is not retained elsewhere.
        unsafe { CloseHandle(shutdown_event) };
        return Err(crate::tf!(
            "Windows could not create the desktop instance lock ({})",
            code
        ));
    }
    // SAFETY: GetLastError is read immediately after CreateMutexW to distinguish an existing
    // named mutex. The returned handle is valid and is closed below in the duplicate case.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // SAFETY: both handles are valid and are not retained in another object.
        unsafe {
            CloseHandle(handle);
            CloseHandle(shutdown_event);
        }
        return Ok(None);
    }
    Ok(Some(DesktopInstance {
        handle,
        shutdown_event,
    }))
}

#[cfg(windows)]
fn reveal_existing_desktop_window() {
    use std::{thread, time::Duration};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };

    let title: Vec<u16> = "TeleFS".encode_utf16().chain(std::iter::once(0)).collect();
    // The first process takes the mutex before eframe creates its window, so allow that window
    // a short time to appear before giving up on bringing it forward.
    for _ in 0..30 {
        // SAFETY: the title is NUL-terminated and valid for the duration of the lookup.
        let window = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        if !window.is_null() {
            // SAFETY: FindWindowW returned a live top-level window handle.
            unsafe {
                ShowWindow(window, SW_RESTORE);
                SetForegroundWindow(window);
            }
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(windows)]
impl Drop for DesktopInstance {
    fn drop(&mut self) {
        // SAFETY: this instance owns the mutex handle and acquired its ownership on the UI thread.
        unsafe {
            windows_sys::Win32::System::Threading::ReleaseMutex(self.handle);
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
            windows_sys::Win32::Foundation::CloseHandle(self.shutdown_event);
        }
    }
}

/// Make `window` refuse a shutdown or sign-out, giving Windows `reason`; `None` allows it.
#[cfg(windows)]
fn set_shutdown_block(window: windows_sys::Win32::Foundation::HWND, reason: Option<&str>) {
    use windows_sys::Win32::System::Shutdown::{
        ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy,
    };
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;

    // SAFETY: the window belongs to this thread; the text is NUL-terminated and copied by Windows.
    unsafe {
        // Setting the same subclass again only replaces its data: whether to refuse.
        SetWindowSubclass(
            window,
            Some(refuse_shutdown),
            1,
            usize::from(reason.is_some()),
        );
        match reason {
            Some(reason) => {
                let text: Vec<u16> = reason.encode_utf16().chain(std::iter::once(0)).collect();
                ShutdownBlockReasonDestroy(window);
                ShutdownBlockReasonCreate(window, text.as_ptr());
            }
            None => {
                ShutdownBlockReasonDestroy(window);
            }
        }
    }
}

/// Set when the TeleFS window should come up: a refused shutdown, or the block window opened.
#[cfg(windows)]
static SHOW_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
unsafe extern "system" fn refuse_shutdown(
    window: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    refuse: usize,
) -> isize {
    use windows_sys::Win32::UI::Shell::DefSubclassProc;
    use windows_sys::Win32::UI::WindowsAndMessaging::{WM_CLOSE, WM_QUERYENDSESSION, WM_QUERYOPEN};

    // The window stays minimized and alive; restoring or closing it shows TeleFS instead.
    if refuse != 0 && matches!(message, WM_QUERYENDSESSION | WM_QUERYOPEN | WM_CLOSE) {
        SHOW_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
        return 0;
    }
    // SAFETY: the arguments are the ones Windows handed this procedure.
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

/// Windows ignores a refusal from an app with no visible window, so while there is a reason to
/// wait TeleFS keeps a minimized one, titled with the reason; `window` is null without one.
#[cfg(windows)]
fn sync_block_window(
    window: &mut windows_sys::Win32::Foundation::HWND,
    reason: Option<&str>,
) -> Result<(), String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::UI::Shell::RemoveWindowSubclass;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CW_USEDEFAULT, CreateWindowExW, DestroyWindow, SW_SHOWMINNOACTIVE, SetWindowTextW,
        ShowWindow, WS_OVERLAPPEDWINDOW,
    };

    let Some(reason) = reason else {
        if !window.is_null() {
            set_shutdown_block(*window, None);
            // SAFETY: the window made below, on this thread.
            unsafe {
                RemoveWindowSubclass(*window, Some(refuse_shutdown), 1);
                DestroyWindow(*window);
            }
            *window = std::ptr::null_mut();
        }
        return Ok(());
    };
    let title: Vec<u16> = reason.encode_utf16().chain(std::iter::once(0)).collect();
    if !window.is_null() {
        // SAFETY: a live window of this thread; the title is NUL-terminated.
        unsafe { SetWindowTextW(*window, title.as_ptr()) };
        set_shutdown_block(*window, Some(reason));
        return Ok(());
    }
    let class: Vec<u16> = "STATIC".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a predefined class and NUL-terminated strings; no parent, so it is top-level.
    *window = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if window.is_null() {
        // SAFETY: read the thread-local error immediately after CreateWindowExW.
        let code = unsafe { GetLastError() };
        return Err(format!("Windows could not create a window ({code})"));
    }
    set_shutdown_block(*window, Some(reason));
    // SAFETY: the window just made.
    unsafe { ShowWindow(*window, SW_SHOWMINNOACTIVE) };
    Ok(())
}

pub struct PlatformRuntime {
    prefs_file: Option<PrefsFile>,
    ctx: Context,
    #[cfg(windows)]
    _instance: DesktopInstance,
    #[cfg(windows)]
    tray: tray_support::Tray,
    /// See [`sync_block_window`].
    #[cfg(windows)]
    block_window: windows_sys::Win32::Foundation::HWND,
}

impl PlatformRuntime {
    #[cfg(windows)]
    pub fn new(ctx: Context, instance: DesktopInstance) -> Result<Self, String> {
        let tray = tray_support::Tray::new(ctx.clone())?;
        Ok(Self {
            prefs_file: PrefsFile::default_location(),
            ctx,
            _instance: instance,
            tray,
            block_window: std::ptr::null_mut(),
        })
    }

    #[cfg(not(windows))]
    pub fn new(ctx: Context) -> Result<Self, String> {
        Ok(Self {
            prefs_file: PrefsFile::default_location(),
            ctx,
        })
    }

    /// An error stops the window: started with other settings, its next save would replace the
    /// person's own.
    pub fn load_prefs(&self) -> std::io::Result<UiPrefs> {
        let prefs = match &self.prefs_file {
            Some(file) => file.try_load()?,
            None => UiPrefs::default(),
        };
        #[cfg(windows)]
        let prefs = {
            let startup = startup();
            prefs.seeded_from_installer(startup.stored_language().as_deref(), startup.opted_out())
        };
        Ok(prefs)
    }

    pub fn group_small_files(&self) -> bool {
        self.prefs_file
            .as_ref()
            .is_some_and(PrefsFile::group_small_files)
    }

    pub fn verify_uploads(&self) -> bool {
        self.prefs_file
            .as_ref()
            .is_none_or(PrefsFile::verify_uploads)
    }

    pub fn trash_folder(&self) -> bool {
        self.prefs_file.as_ref().is_none_or(PrefsFile::trash_folder)
    }

    pub fn versions_folder(&self) -> bool {
        self.prefs_file
            .as_ref()
            .is_none_or(PrefsFile::versions_folder)
    }

    pub fn environment(&self) -> Environment {
        detect_environment()
    }

    pub fn shutdown_requested(&self) -> bool {
        #[cfg(windows)]
        {
            self._instance.shutdown_requested()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub fn tray_commands(&self) -> Vec<TrayCommand> {
        #[cfg(windows)]
        {
            self.tray.drain()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    /// Whether the window should come up since the last call, see [`SHOW_REQUESTED`].
    pub fn show_requested(&self) -> bool {
        #[cfg(windows)]
        {
            SHOW_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub fn sync_tray(&mut self, entries: &[TrayEntry]) -> Result<(), String> {
        #[cfg(windows)]
        {
            self.tray.sync(entries)
        }
        #[cfg(not(windows))]
        {
            let _ = entries;
            Ok(())
        }
    }

    /// Ask Windows to wait at shutdown or sign-out, giving it `reason`; `None` stops asking.
    pub fn sync_shutdown_block(&mut self, reason: Option<&str>) -> Result<(), String> {
        #[cfg(windows)]
        {
            sync_block_window(&mut self.block_window, reason)?;
        }
        #[cfg(not(windows))]
        let _ = reason;
        Ok(())
    }

    /// Carry out a window/Windows effect. A fresh environment is returned for a check request.
    pub fn perform(&mut self, effect: Effect) -> Result<Option<PlatformOutput>, String> {
        match effect {
            Effect::OpenPath(path) => open_item(&path).map(|()| None),
            Effect::OpenUrl(url) => open_item(&url).map(|()| None),
            Effect::PickMountFolder => {
                pick_mount_folder().map(|path| path.map(PlatformOutput::MountFolder))
            }
            effect @ (Effect::CopyText(_) | Effect::CopySecret(_) | Effect::ClearSecretCopy) => {
                #[cfg(windows)]
                let mut clipboard = WindowsClipboardWriter {
                    // SAFETY: perform runs on the UI thread while its TeleFS window is active.
                    owner: unsafe {
                        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow()
                    },
                };
                #[cfg(not(windows))]
                let mut clipboard = EguiClipboardWriter { ctx: &self.ctx };

                copy_text_effect(effect, &mut clipboard).map(|()| None)
            }
            Effect::SetAutostart(enabled) => self
                .autostart_effect(enabled)
                .map(|env| env.map(PlatformOutput::Environment)),
            Effect::DisableAutostart => self
                .autostart_effect(false)
                .map(|env| env.map(PlatformOutput::Environment)),
            Effect::EnableAutostartByDefault => self
                .autostart_by_default()
                .map(|env| env.map(PlatformOutput::Environment)),
            Effect::SaveVerifyUploads(on) => self
                .prefs_file
                .as_ref()
                .ok_or_else(|| {
                    crate::i18n::tr("The per-user settings directory is unavailable").into_owned()
                })?
                .set_verify_uploads(on)
                .map(|()| None)
                .map_err(|e| e.to_string()),
            Effect::SaveVersionsFolder(on) => self
                .prefs_file
                .as_ref()
                .ok_or_else(|| {
                    crate::i18n::tr("The per-user settings directory is unavailable").into_owned()
                })?
                .set_versions_folder(on)
                .map(|()| None)
                .map_err(|e| e.to_string()),
            Effect::SaveTrashFolder(on) => self
                .prefs_file
                .as_ref()
                .ok_or_else(|| {
                    crate::i18n::tr("The per-user settings directory is unavailable").into_owned()
                })?
                .set_trash_folder(on)
                .map(|()| None)
                .map_err(|e| e.to_string()),
            Effect::SaveGroupSmallFiles(on) => self
                .prefs_file
                .as_ref()
                .ok_or_else(|| {
                    crate::i18n::tr("The per-user settings directory is unavailable").into_owned()
                })?
                .set_group_small_files(on)
                .map(|()| None)
                .map_err(|e| e.to_string()),
            Effect::NotifyUploadFailed(count) => {
                #[cfg(windows)]
                self.tray
                    .notify("TeleFS", &crate::tf!("Uploads that failed: {}", count));
                #[cfg(not(windows))]
                let _ = count;
                Ok(None)
            }
            Effect::SaveSettings(prefs) => {
                #[cfg(windows)]
                if let Some(lang) = prefs.lang {
                    // The installer reads it to pre-select the language on updates.
                    let _ = startup().store_language(lang.code());
                }
                self.save_prefs(&prefs).map(|()| None)
            }
            Effect::StartAgent => start_agent().map(|()| None),
            Effect::Reconnect => Ok(None),
            Effect::CheckEnvironment => Ok(Some(PlatformOutput::Environment(detect_environment()))),
            Effect::HideWindow => {
                self.ctx
                    .send_viewport_cmd(egui::ViewportCommand::Visible(false));
                Ok(None)
            }
            Effect::ShowWindow => {
                self.ctx
                    .send_viewport_cmd(egui::ViewportCommand::Visible(true));
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                Ok(None)
            }
            Effect::Quit => {
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                Ok(None)
            }
        }
    }

    /// Turn start-with-Windows on or off, then read Windows again so the window shows the truth.
    fn autostart_effect(&mut self, enabled: bool) -> Result<Option<Environment>, String> {
        #[cfg(windows)]
        {
            let mut startup = startup();
            let result = if enabled {
                autostart_command().and_then(|command| startup.enable(&command))
            } else {
                startup.disable().map(|_| ())
            };
            result.map(|()| Some(detect_environment()))
        }
        #[cfg(not(windows))]
        {
            let _ = enabled;
            Err(crate::tf!(
                "Windows sign-in startup is supported on Windows"
            ))
        }
    }

    fn autostart_by_default(&mut self) -> Result<Option<Environment>, String> {
        #[cfg(windows)]
        {
            autostart_command()
                .and_then(|command| startup().enable_unless_opted_out(&command))
                .map(|_| Some(detect_environment()))
        }
        #[cfg(not(windows))]
        {
            Err(crate::tf!(
                "Windows sign-in startup is supported on Windows"
            ))
        }
    }

    fn save_prefs(&self, prefs: &UiPrefs) -> Result<(), String> {
        match &self.prefs_file {
            Some(file) => file.save(prefs).map_err(|e| e.to_string()),
            None => {
                Err(crate::i18n::tr("The per-user settings directory is unavailable").into_owned())
            }
        }
    }
}

fn detect_environment() -> Environment {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().ok();
        let can_start_agent = exe
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.join("telefs-agent.exe").is_file())
            .unwrap_or(false);
        Environment {
            winfsp: winfsp_location().map_or(WinFsp::Missing, |dir| WinFsp::Installed {
                dir: dir.display().to_string(),
            }),
            free_letters: unused_drive_letters(),
            autostart: startup().is_enabled(),
            system_lang: system_language(),
            can_start_agent,
            pc_memory_bytes: telefs_ipc::write_buffer::physical_ram_bytes(),
        }
    }
    #[cfg(not(windows))]
    {
        Environment::default()
    }
}

#[cfg(windows)]
fn pick_mount_folder() -> Result<Option<String>, String> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::{
            Input::KeyboardAndMouse::GetActiveWindow,
            Shell::{
                BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
                SHGetPathFromIDListEx,
            },
        },
    };

    let title: Vec<u16> = crate::i18n::tr("Choose a folder to mount the drive in.")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut display_name = [0_u16; 260];
    let dialog = BROWSEINFOW {
        hwndOwner: unsafe { GetActiveWindow() },
        pszDisplayName: display_name.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_NEWDIALOGSTYLE | BIF_RETURNONLYFSDIRS,
        ..Default::default()
    };
    // SAFETY: the dialog points to live, writable/terminated buffers for this call; Windows
    // returns an owned item id list that is released below.
    let selected = unsafe { SHBrowseForFolderW(&dialog) };
    if selected.is_null() {
        return Ok(None);
    }

    let mut path = vec![0_u16; 32_768];
    // SAFETY: `selected` is the item id list returned above, and `path` has writable capacity.
    let found = unsafe { SHGetPathFromIDListEx(selected, path.as_mut_ptr(), path.len() as u32, 0) };
    // SAFETY: `selected` is the shell-allocated item id list returned by SHBrowseForFolderW.
    unsafe { CoTaskMemFree(selected.cast()) };
    if found == 0 {
        return Err(crate::i18n::tr("Windows could not read the selected folder.").into_owned());
    }
    let end = path
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(path.len());
    Ok(Some(
        std::ffi::OsString::from_wide(&path[..end])
            .to_string_lossy()
            .into_owned(),
    ))
}

#[cfg(not(windows))]
fn pick_mount_folder() -> Result<Option<String>, String> {
    Err(crate::i18n::tr("Choosing a mount folder is supported on Windows only.").into_owned())
}

#[cfg(all(test, windows))]
mod instance_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn winfsp_detection_follows_a_custom_registered_install_dir() {
        let install = tempfile::tempdir().unwrap();
        let binary = install.path().join("bin").join("winfsp-x64.dll");
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, b"test dll marker").unwrap();

        assert_eq!(
            winfsp_location_at(install.path()),
            Some(install.path().to_path_buf())
        );
    }

    #[test]
    fn desktop_mutex_allows_one_owner_until_the_window_closes() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!(r"Local\TeleFS.Test.{}.{}", std::process::id(), nonce);
        let shutdown_event = format!("{name}.Shutdown");
        let first = claim_named_instance(&name, &shutdown_event)
            .unwrap()
            .unwrap();
        assert!(
            claim_named_instance(&name, &shutdown_event)
                .unwrap()
                .is_none()
        );
        drop(first);
        assert!(
            claim_named_instance(&name, &shutdown_event)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn desktop_shutdown_waits_for_the_window_to_exit_after_ten_seconds() {
        const CHILD_MARKER: &str = "TELEFS_TEST_DESKTOP_SHUTDOWN_CHILD";
        if std::env::var_os(CHILD_MARKER).is_some() {
            DesktopInstance::request_shutdown().expect("desktop shutdown should wait for exit");
            return;
        }

        use std::process::Command;
        use std::thread;
        use std::time::Duration;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let user = format!("telefs-test-{}-{nonce}", std::process::id());
        let mutex_name = format!(r"Local\TeleFS.Desktop.{user}");
        let event_name = format!(r"Local\TeleFS.DesktopShutdown.{user}");
        let instance = claim_named_instance(&mutex_name, &event_name)
            .unwrap()
            .unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "platform::instance_tests::desktop_shutdown_waits_for_the_window_to_exit_after_ten_seconds",
                "--nocapture",
            ])
            .env("USERNAME", &user)
            .env(CHILD_MARKER, "1")
            .spawn()
            .unwrap();

        // The child has requested shutdown and is waiting on the same mutex the window owns.
        // Keep that lock for longer than the old 10-second cutoff, then close the fake window.
        // SAFETY: the event handle belongs to `instance` and remains open during the wait.
        let signalled = unsafe { WaitForSingleObject(instance.shutdown_event, 5_000) };
        if signalled != WAIT_OBJECT_0 {
            drop(instance);
            let status = child.wait().unwrap();
            panic!("shutdown child did not signal its event (exit: {status})");
        }
        thread::sleep(Duration::from_secs(11));
        let returned_before_window_exit = child.try_wait().unwrap().is_some();
        drop(instance);
        let status = child.wait().unwrap();

        assert!(
            !returned_before_window_exit,
            "--shutdown must wait for the desktop lock to be released"
        );
        assert!(status.success(), "shutdown child failed with {status}");
    }
}

#[cfg(windows)]
fn start_agent() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let agent = exe
        .parent()
        .ok_or_else(|| crate::i18n::tr("The application directory is unavailable").into_owned())?
        .join("telefs-agent.exe");
    if !agent.is_file() {
        return Err(crate::tf!(
            "Agent executable was not found at {}",
            agent.display()
        ));
    }
    agent_command(&agent)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Process creation flags for the background agent. `telefs-agent.exe` is a console program
/// (it also serves `--set-creds`), so without `CREATE_NO_WINDOW` Windows opens a black console
/// window every time the desktop app starts it.
#[cfg(windows)]
const AGENT_CREATION_FLAGS: u32 = 0x0800_0000; // CREATE_NO_WINDOW

#[cfg(windows)]
fn agent_command(agent: &std::path::Path) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut command = std::process::Command::new(agent);
    command.creation_flags(AGENT_CREATION_FLAGS);
    command
}

#[cfg(all(windows, test))]
mod agent_spawn_tests {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[test]
    fn the_agent_starts_without_a_console_window() {
        assert_eq!(
            super::AGENT_CREATION_FLAGS & CREATE_NO_WINDOW,
            CREATE_NO_WINDOW
        );
    }
}

#[cfg(not(windows))]
fn start_agent() -> Result<(), String> {
    Err(crate::i18n::tr("Starting the agent is supported on Windows").into_owned())
}

#[cfg(windows)]
fn open_item(item: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = std::ffi::OsStr::new(item)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: both strings are nul-terminated UTF-16 buffers alive for the call; no pointer is
    // retained by ShellExecuteW. A null parent/parameter/directory requests the shell default.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize > 32 {
        Ok(())
    } else {
        Err(crate::tf!("Windows could not open {}", item))
    }
}

#[cfg(not(windows))]
fn open_item(item: &str) -> Result<(), String> {
    Err(crate::tf!("Opening {} is supported on Windows", item))
}

#[cfg(windows)]
fn startup() -> crate::startup::Startup<crate::startup::WindowsStore> {
    crate::startup::Startup::new(
        crate::startup::WindowsStore,
        crate::startup::Paths::default(),
    )
}

/// Command Windows runs at sign-in: this window, started in the background tray.
#[cfg(windows)]
fn autostart_command() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(crate::startup::background_command(&exe))
}

/// An entry written before the start command gained `--background` is brought up to date, so
/// sign-in keeps opening TeleFS hidden in the tray. Never switches start-with-Windows on.
#[cfg(windows)]
pub fn refresh_autostart_command() {
    if let Ok(command) = autostart_command() {
        let _ = startup().refresh_command(&command);
    }
}

/// Whether `folder` is on a spinning disk. Only a drive-letter path is looked at, and a disk
/// Windows cannot answer for counts as not.
// shortcut: a volume mounted inside a folder answers for its drive letter
#[cfg(windows)]
pub fn on_hard_disk(folder: &str) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
        STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
    };

    let &[letter, b':', ..] = folder.as_bytes() else {
        return false;
    };
    if !letter.is_ascii_alphabetic() {
        return false;
    }
    let volume: Vec<u16> = format!(r"\\.\{}:", char::from(letter))
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: a NUL-terminated name; no access is asked, so no elevation is needed.
    let handle = unsafe {
        CreateFileW(
            volume.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return false;
    }
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut answer = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned = 0;
    // SAFETY: both buffers are live for the call and passed with their own sizes, and the
    // handle is closed once.
    let ok = unsafe {
        let ok = DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            std::ptr::from_ref(&query).cast(),
            size_of_val(&query) as u32,
            std::ptr::from_mut(&mut answer).cast(),
            size_of_val(&answer) as u32,
            &mut returned,
            std::ptr::null_mut(),
        );
        CloseHandle(handle);
        ok
    };
    ok != 0 && answer.IncursSeekPenalty != 0
}

#[cfg(windows)]
fn system_language() -> crate::i18n::Lang {
    use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
    // SAFETY: no arguments; reads the current user's display language.
    crate::i18n::Lang::for_windows_langid(unsafe { GetUserDefaultUILanguage() })
}

#[cfg(windows)]
fn unused_drive_letters() -> Vec<char> {
    use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;
    // SAFETY: GetLogicalDrives has no pointer arguments or side effects beyond reading the
    // process-visible drive-letter bitmap.
    let used = unsafe { GetLogicalDrives() };
    ('D'..='Z')
        .filter(|letter| used & (1 << (*letter as u8 - b'A')) == 0)
        .collect()
}

#[cfg(windows)]
fn winfsp_location() -> Option<PathBuf> {
    let install_dir = PathBuf::from(winfsp_sys::install_dir()?);
    winfsp_location_at(&install_dir)
}

#[cfg(windows)]
fn winfsp_location_at(install_dir: &Path) -> Option<PathBuf> {
    install_dir
        .join("bin")
        .join("winfsp-x64.dll")
        .is_file()
        .then(|| install_dir.to_path_buf())
}

#[cfg(not(windows))]
fn winfsp_location() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
mod tray_support {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, mpsc};
    use tray_icon::{
        Icon, TrayIcon, TrayIconBuilder, TrayIconEvent,
        menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    };

    /// Only a left click or a double-click opens the window. A right click belongs to the tray
    /// menu, which the icon shows by itself.
    fn window_command_for_tray_event(event: &TrayIconEvent) -> Option<TrayCommand> {
        let opens_window = matches!(
            event,
            TrayIconEvent::DoubleClick {
                button: tray_icon::MouseButton::Left,
                ..
            } | TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                button_state: tray_icon::MouseButtonState::Up,
                ..
            }
        );
        opens_window.then_some(TrayCommand::Show)
    }

    pub struct Tray {
        icon: TrayIcon,
        rx: mpsc::Receiver<TrayCommand>,
        actions: Arc<Mutex<HashMap<String, TrayCommand>>>,
        current: Vec<TrayEntry>,
    }

    impl Tray {
        pub fn new(ctx: Context) -> Result<Self, String> {
            let (tx, rx) = mpsc::channel();
            let actions = Arc::new(Mutex::new(HashMap::new()));
            let icon = TrayIconBuilder::new()
                .with_tooltip("TeleFS")
                .with_icon(brand_icon()?)
                .with_menu(Box::new(Menu::new()))
                .build()
                .map_err(|e| e.to_string())?;

            let menu_tx = tx.clone();
            let menu_ctx = ctx.clone();
            let menu_actions = actions.clone();
            let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event| {
                let command = menu_actions
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(event.id.as_ref())
                    .cloned();
                if let Some(command) = command {
                    let _ = menu_tx.send(command);
                    menu_ctx.request_repaint();
                }
            })));

            let click_tx = tx.clone();
            let click_ctx = ctx;
            TrayIconEvent::set_event_handler(Some(move |event| {
                if let Some(command) = window_command_for_tray_event(&event) {
                    let _ = click_tx.send(command);
                    click_ctx.request_repaint();
                }
            }));

            Ok(Self {
                icon,
                rx,
                actions,
                current: Vec::new(),
            })
        }

        /// A Windows notification from the tray icon. Windows may hold it back (focus assist);
        /// there is nothing to do about a refusal, the Uploads screen shows the same failure.
        pub fn notify(&self, title: &str, body: &str) {
            use windows_sys::Win32::UI::Shell::{
                NIF_INFO, NIIF_WARNING, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
            };
            fn put(into: &mut [u16], text: &str) {
                let room = into.len() - 1;
                for (slot, unit) in into[..room].iter_mut().zip(text.encode_utf16()) {
                    *slot = unit;
                }
            }
            // SAFETY: a plain C struct for which all zeros is valid.
            let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
            data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = self.icon.window_handle();
            // shortcut: tray-icon keeps its id private and numbers icons from 1; this is the
            // only one. A second tray icon would need the id from the library.
            data.uID = 1;
            data.uFlags = NIF_INFO;
            data.dwInfoFlags = NIIF_WARNING;
            put(&mut data.szInfoTitle, title);
            put(&mut data.szInfo, body);
            // SAFETY: `data` is initialised, sized, and names the live icon's window.
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
        }

        pub fn drain(&self) -> Vec<TrayCommand> {
            self.rx.try_iter().collect()
        }

        pub fn sync(&mut self, entries: &[TrayEntry]) -> Result<(), String> {
            if self.current == entries {
                return Ok(());
            }
            let menu = Menu::new();
            let mut actions = HashMap::new();
            for (index, entry) in entries.iter().enumerate() {
                if index == entries.len().saturating_sub(1) && entries.len() > 1 {
                    menu.append(&PredefinedMenuItem::separator())
                        .map_err(|e| e.to_string())?;
                }
                let id = format!("telefs-tray-{index}");
                let item = MenuItem::with_id(&id, &entry.label, true, None);
                menu.append(&item).map_err(|e| e.to_string())?;
                actions.insert(id, entry.command.clone());
            }
            *self
                .actions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = actions;
            self.icon.set_menu(Some(Box::new(menu)));
            self.current = entries.to_vec();
            Ok(())
        }
    }

    fn brand_icon() -> Result<Icon, String> {
        let icon = crate::window::tray_icon_data();
        Icon::from_rgba(icon.rgba, icon.width, icon.height).map_err(|e| e.to_string())
    }

    #[cfg(test)]
    mod tests {
        use super::window_command_for_tray_event;
        use crate::model::TrayCommand;
        use tray_icon::{
            MouseButton, MouseButtonState, Rect, TrayIconEvent, TrayIconId,
            dpi::{PhysicalPosition, PhysicalSize},
        };

        fn click(button: MouseButton, button_state: MouseButtonState) -> TrayIconEvent {
            TrayIconEvent::Click {
                id: TrayIconId::from("telefs-test-tray"),
                position: PhysicalPosition::new(0.0, 0.0),
                rect: Rect {
                    size: PhysicalSize::new(0, 0),
                    position: PhysicalPosition::new(0.0, 0.0),
                },
                button,
                button_state,
            }
        }

        fn double_click(button: MouseButton) -> TrayIconEvent {
            TrayIconEvent::DoubleClick {
                id: TrayIconId::from("telefs-test-tray"),
                position: PhysicalPosition::new(0.0, 0.0),
                rect: Rect::default(),
                button,
            }
        }

        #[test]
        fn left_click_release_opens_the_window() {
            let event = click(MouseButton::Left, MouseButtonState::Up);
            assert_eq!(
                window_command_for_tray_event(&event),
                Some(TrayCommand::Show)
            );
        }

        #[test]
        fn left_double_click_opens_the_window() {
            let event = double_click(MouseButton::Left);
            assert_eq!(
                window_command_for_tray_event(&event),
                Some(TrayCommand::Show)
            );
        }

        #[test]
        fn right_click_only_belongs_to_the_menu() {
            for state in [MouseButtonState::Down, MouseButtonState::Up] {
                let event = click(MouseButton::Right, state);
                assert_eq!(window_command_for_tray_event(&event), None);
            }
            let event = double_click(MouseButton::Right);
            assert_eq!(window_command_for_tray_event(&event), None);
        }

        #[test]
        fn middle_click_does_not_open_the_window() {
            let event = click(MouseButton::Middle, MouseButtonState::Up);
            assert_eq!(window_command_for_tray_event(&event), None);
        }
    }
}

#[cfg(all(test, windows))]
mod shutdown_block_tests {
    use crate::model::{Connection, Effect, Model};
    use crate::view::DesktopApp;
    use crate::worker::WorkerBackend;
    use eframe::App as _;
    use std::sync::Arc;
    use telefs_ipc::protocol::{AuthInfo, TransferInfo};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, EnumThreadWindows, IsWindow, IsWindowVisible, SendMessageW,
        WM_CLOSE, WM_QUERYENDSESSION, WM_QUERYOPEN, WS_OVERLAPPED,
    };
    use windows_sys::core::BOOL;

    #[test]
    fn a_shutdown_is_refused_only_while_files_are_only_in_memory() {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: a predefined class, NUL-terminated; the window is destroyed below.
        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!window.is_null());
        // SAFETY: a live window of this thread, so the call runs its procedure here.
        let allows = || unsafe { SendMessageW(window, WM_QUERYENDSESSION, 0, 0) } != 0;
        super::set_shutdown_block(window, Some("3 files are only in memory"));
        assert!(
            !allows(),
            "files only in memory: Windows must be told to wait"
        );
        super::set_shutdown_block(window, None);
        assert!(allows(), "nothing left in memory: the shutdown goes on");
        // SAFETY: the window made above.
        unsafe { DestroyWindow(window) };
    }

    /// Never answers, so no message from the agent changes the model under test.
    struct NoAgent;

    impl crate::worker::Connector for NoAgent {
        type Stream = tokio::io::DuplexStream;

        fn connect(&self) -> impl Future<Output = std::io::Result<Self::Stream>> + Send {
            std::future::pending()
        }
    }

    /// This thread's windows that Windows would let cancel a shutdown: visible ones that refuse.
    fn blockers() -> Vec<HWND> {
        unsafe extern "system" fn collect(window: HWND, found: isize) -> BOOL {
            // SAFETY: `found` is the vector below, borrowed only for the enumeration.
            unsafe {
                if IsWindowVisible(window) != 0
                    && SendMessageW(window, WM_QUERYENDSESSION, 0, 0) == 0
                {
                    (*(found as *mut Vec<HWND>)).push(window);
                }
            }
            1
        }
        let mut found: Vec<HWND> = Vec::new();
        // SAFETY: the callback and the vector outlive this synchronous call.
        unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(collect), &raw mut found as isize) };
        found
    }

    // Windows ignores a refusal from an app with no visible window, and eframe runs only
    // `App::logic` for a minimized window.
    #[test]
    fn pending_files_are_guarded_by_a_visible_window_while_telefs_is_in_the_tray() {
        let nonce = format!("telefs-block-test-{}", std::process::id());
        let instance = super::claim_named_instance(
            &format!(r"Local\{nonce}"),
            &format!(r"Local\{nonce}.stop"),
        )
        .unwrap()
        .unwrap();
        let ctx = egui::Context::default();
        let platform = super::PlatformRuntime::new(ctx.clone(), instance).unwrap();
        let mut model = Model::new(
            crate::settings::UiPrefs::default(),
            Default::default(),
            std::time::Instant::now(),
            1_800_000_000,
        );
        model.connection = Connection::Online;
        model.auth = Some(AuthInfo::LoggedIn);
        model.set_window_visible(false);
        let backend = WorkerBackend::spawn(NoAgent, Arc::new(|| {})).unwrap();
        let mut app = DesktopApp::new(model, backend, platform, false);
        let mut frame = eframe::Frame::_new_kittest();

        app.logic(&ctx, &mut frame);
        assert!(blockers().is_empty(), "nothing pending: nothing is shown");

        app.controller.model.transfers.insert(
            "drive-1".into(),
            TransferInfo {
                ram_only_files: 3,
                ..TransferInfo::default()
            },
        );
        app.logic(&ctx, &mut frame);
        let shown = blockers();
        assert_eq!(shown.len(), 1, "files only in memory need a visible window");

        // Closing it must not drop the block; opening it opens TeleFS instead.
        // SAFETY: a live window of this thread.
        unsafe { SendMessageW(shown[0], WM_CLOSE, 0, 0) };
        app.controller.model.take_effects();
        // SAFETY: as above.
        assert_eq!(unsafe { SendMessageW(shown[0], WM_QUERYOPEN, 0, 0) }, 0);
        app.logic(&ctx, &mut frame);
        assert!(
            app.controller
                .model
                .take_effects()
                .contains(&Effect::ShowWindow),
            "opening it shows the TeleFS window"
        );
        assert_eq!(blockers(), shown);

        app.controller.model.transfers.clear();
        app.logic(&ctx, &mut frame);
        // SAFETY: asking about a handle is allowed after the window is gone.
        assert_eq!(unsafe { IsWindow(shown[0]) }, 0, "the window goes away");
    }
}
