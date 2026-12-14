//! Windows integration for the desktop window: tray, registry opt-ins, Explorer, and WinFsp
//! detection. Agent requests never pass through this module; those remain on `crates/ipc`.

use crate::model::{Effect, Environment, TrayCommand, TrayEntry, WinFsp};
use crate::settings::{PrefsFile, UiPrefs};
use egui::Context;
#[cfg(windows)]
use std::path::{Path, PathBuf};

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
        unsafe {
            CloseHandle(event);
        }
        if signalled == 0 {
            // SAFETY: the mutex handle was opened successfully and remains valid.
            let code = unsafe { GetLastError() };
            // SAFETY: close the remaining opened handle.
            unsafe { CloseHandle(mutex) };
            return Err(format!(
                "Windows could not close the TeleFS desktop ({code})"
            ));
        }

        // SAFETY: the mutex handle is valid; wait at most ten seconds for the UI to exit.
        let result = unsafe { WaitForSingleObject(mutex, 10_000) };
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
    // SAFETY: the event name is NUL-terminated; it is owned through the native call.
    let shutdown_event =
        unsafe { CreateEventW(std::ptr::null(), 1, 0, shutdown_event_name.as_ptr()) };
    if shutdown_event.is_null() {
        // SAFETY: read the thread-local error immediately after CreateEventW.
        let code = unsafe { GetLastError() };
        return Err(format!(
            "Windows could not create the desktop shutdown signal ({code})"
        ));
    }
    // SAFETY: the mutex name is NUL-terminated and remains alive throughout the call.
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    if handle.is_null() {
        // Capture the thread-local Windows error before making another system call.
        let code = unsafe { GetLastError() };
        // SAFETY: the event handle was created successfully and is not retained elsewhere.
        unsafe { CloseHandle(shutdown_event) };
        return Err(format!(
            "Windows could not create the desktop instance lock ({code})"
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

pub struct PlatformRuntime {
    prefs_file: Option<PrefsFile>,
    ctx: Context,
    #[cfg(windows)]
    _instance: DesktopInstance,
    #[cfg(windows)]
    tray: tray_support::Tray,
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
        })
    }

    #[cfg(not(windows))]
    pub fn new(ctx: Context) -> Result<Self, String> {
        Ok(Self {
            prefs_file: PrefsFile::default_location(),
            ctx,
        })
    }

    pub fn load_prefs(&self) -> UiPrefs {
        self.prefs_file
            .as_ref()
            .map_or_else(UiPrefs::default, PrefsFile::load)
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

    /// Carry out a window/Windows effect. A fresh environment is returned for a check request.
    pub fn perform(&mut self, effect: Effect) -> Result<Option<Environment>, String> {
        match effect {
            Effect::OpenPath(path) => open_item(&path).map(|()| None),
            Effect::OpenUrl(url) => open_item(&url).map(|()| None),
            Effect::CopyText(text) => {
                self.ctx.copy_text(text);
                Ok(None)
            }
            Effect::SetAutostart(enabled) => {
                let mut prefs = self.load_prefs();
                prefs.start_with_windows = enabled;
                self.save_prefs(&prefs)?;
                set_autostart(enabled).map(|()| None)
            }
            Effect::SaveSettings(prefs) => self.save_prefs(&prefs).map(|()| None),
            Effect::StartAgent => start_agent().map(|()| None),
            Effect::Reconnect => Ok(None),
            Effect::CheckEnvironment => Ok(Some(detect_environment())),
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

    fn save_prefs(&self, prefs: &UiPrefs) -> Result<(), String> {
        match &self.prefs_file {
            Some(file) => file.save(prefs).map_err(|e| e.to_string()),
            None => Err("the per-user settings directory is unavailable".into()),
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
            autostart: autostart_enabled(exe.as_deref()),
            can_start_agent,
        }
    }
    #[cfg(not(windows))]
    {
        Environment::default()
    }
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
}

#[cfg(windows)]
fn start_agent() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let agent = exe
        .parent()
        .ok_or_else(|| "the application directory is unavailable".to_owned())?
        .join("telefs-agent.exe");
    if !agent.is_file() {
        return Err(format!(
            "agent executable was not found at {}",
            agent.display()
        ));
    }
    std::process::Command::new(agent)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn start_agent() -> Result<(), String> {
    Err("starting the agent is supported on Windows".into())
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
        Err(format!("Windows could not open {item}"))
    }
}

#[cfg(not(windows))]
fn open_item(item: &str) -> Result<(), String> {
    Err(format!("opening {item} is supported on Windows"))
}

#[cfg(windows)]
fn set_autostart(enabled: bool) -> Result<(), String> {
    use std::{mem, os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteValueW, RegSetValueExW,
    };
    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0";
    const VALUE: &str = "TeleFS\0";
    let command = if enabled {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        Some(format!("\"{}\"", exe.display()))
    } else {
        None
    };
    let key_path: Vec<u16> = RUN_KEY.encode_utf16().collect();
    let value_name: Vec<u16> = VALUE.encode_utf16().collect();
    let mut key: HKEY = ptr::null_mut();
    // SAFETY: registry buffers are nul-terminated and the output key is valid for the call.
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key_path.as_ptr(),
            0,
            ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            ptr::null(),
            &mut key,
            ptr::null_mut(),
        )
    };
    if status != 0 {
        return Err(format!("Windows registry error {status}"));
    }
    let result = if enabled {
        let wide: Vec<u16> = std::ffi::OsStr::new(command.as_deref().unwrap_or_default())
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: the key is open for value writes; wide is a nul-terminated UTF-16 string and
        // its byte length is correct for REG_SZ.
        let status = unsafe {
            RegSetValueExW(
                key,
                value_name.as_ptr(),
                0,
                REG_SZ,
                wide.as_ptr().cast(),
                (wide.len() * mem::size_of::<u16>()) as u32,
            )
        };
        registry_result(status)
    } else {
        // SAFETY: key is open and the value name is nul-terminated; deleting a missing value is
        // treated as a successful opt-out.
        let status = unsafe { RegDeleteValueW(key, value_name.as_ptr()) };
        if status == 0 || status == 2 {
            Ok(())
        } else {
            registry_result(status)
        }
    };
    // SAFETY: key was returned successfully by RegCreateKeyExW and is closed exactly once.
    unsafe { RegCloseKey(key) };
    result
}

#[cfg(not(windows))]
fn set_autostart(_enabled: bool) -> Result<(), String> {
    Err("Windows sign-in startup is supported on Windows".into())
}

#[cfg(windows)]
fn registry_result(status: u32) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("Windows registry error {status}"))
    }
}

#[cfg(windows)]
fn autostart_enabled(exe: Option<&std::path::Path>) -> bool {
    use std::ptr;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_SZ, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };
    let Some(exe) = exe else { return false };
    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0";
    const VALUE: &str = "TeleFS\0";
    let path: Vec<u16> = RUN_KEY.encode_utf16().collect();
    let name: Vec<u16> = VALUE.encode_utf16().collect();
    let mut key: HKEY = ptr::null_mut();
    // SAFETY: input path is nul-terminated UTF-16; the output handle is written on success.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    } != 0
    {
        return false;
    }
    let mut kind = 0;
    let mut len = 0;
    // SAFETY: null data asks Windows for the required buffer length.
    let first = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            ptr::null(),
            &mut kind,
            ptr::null_mut(),
            &mut len,
        )
    };
    let mut data = vec![0_u16; len as usize / 2 + 1];
    // SAFETY: the allocated buffer is large enough for the byte length reported above.
    let second = if first == 0 && kind == REG_SZ && len >= 2 {
        unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                ptr::null(),
                &mut kind,
                data.as_mut_ptr().cast(),
                &mut len,
            )
        }
    } else {
        1
    };
    // SAFETY: key is open and is closed once here.
    unsafe { RegCloseKey(key) };
    if second != 0 || kind != REG_SZ {
        return false;
    }
    let value = String::from_utf16_lossy(&data[..len as usize / 2]);
    let stored = value.trim_end_matches('\0').trim_matches('"');
    stored.eq_ignore_ascii_case(&exe.to_string_lossy())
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
                let show = matches!(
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
                if show {
                    let _ = click_tx.send(TrayCommand::Show);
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
        const SIDE: usize = 32;
        let mut rgba = vec![0_u8; SIDE * SIDE * 4];
        for y in 0..SIDE {
            for x in 0..SIDE {
                let edge = (4..28).contains(&x) && (4..28).contains(&y);
                let cloud = ((x as i32 - 15).pow(2) + (y as i32 - 15).pow(2) <= 62)
                    || ((x as i32 - 10).pow(2) + (y as i32 - 17).pow(2) <= 24)
                    || ((x as i32 - 21).pow(2) + (y as i32 - 18).pow(2) <= 30);
                let index = (y * SIDE + x) * 4;
                if edge {
                    rgba[index..index + 4].copy_from_slice(&[52, 84, 209, 255]);
                }
                if cloud && (11..22).contains(&y) && (7..25).contains(&x) {
                    rgba[index..index + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
        Icon::from_rgba(rgba, SIDE as u32, SIDE as u32).map_err(|e| e.to_string())
    }
}
