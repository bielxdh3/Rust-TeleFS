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
        let prefs = self
            .prefs_file
            .as_ref()
            .map_or_else(UiPrefs::default, PrefsFile::load);
        #[cfg(windows)]
        let prefs = {
            let startup = startup();
            prefs.seeded_from_installer(startup.stored_language().as_deref(), startup.opted_out())
        };
        prefs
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
            Effect::SetAutostart(enabled) => self.autostart_effect(enabled),
            Effect::DisableAutostart => self.autostart_effect(false),
            Effect::EnableAutostartByDefault => self.autostart_by_default(),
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
