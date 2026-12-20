//! Starting TeleFS with Windows.
//!
//! Every way TeleFS can start by itself is known here, so turning it off can remove all of them
//! and report what Windows really says afterwards:
//!
//! - the per-user `Run` registry value `TeleFS` (written by this window and by the installer);
//! - a shortcut with that name in the user's Startup folder;
//! - a scheduled task named `TeleFS` (TeleFS creates none today; one made by hand or by an older
//!   build is removed too).
//!
//! The opt-out is stored in two places that must agree: the window's settings file and the
//! registry value `HKCU\Software\TeleFS\AutostartOptOut` that the installer reads, so an update or
//! a re-run of the installer never switches it back on.
//!
//! All Windows access goes through [`StartupStore`], so the logic is tested with a fake.

/// Registry locations, overridable so the real-registry test can use a private key.
#[derive(Debug, Clone)]
pub struct Paths {
    pub run_key: String,
    pub approved_key: String,
    pub app_key: String,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            run_key: r"Software\Microsoft\Windows\CurrentVersion\Run".into(),
            approved_key: r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"
                .into(),
            app_key: r"Software\TeleFS".into(),
        }
    }
}

/// Run value written by TeleFS.
pub const RUN_NAME: &str = "TeleFS";

/// Passed by Windows at sign-in: start hidden, with only the tray icon.
pub const BACKGROUND_ARG: &str = "--background";

/// The command Windows runs at sign-in.
pub fn background_command(exe: &std::path::Path) -> String {
    format!("\"{}\" {BACKGROUND_ARG}", exe.display())
}

/// The executable a start command runs: the quoted path, or the first word when it is unquoted.
/// Windows paths ignore letter case, so callers compare the result case-insensitively.
fn started_executable(command: &str) -> &str {
    let command = command.trim_start();
    match command.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => command.split_whitespace().next().unwrap_or_default(),
    }
}

/// Whether a Run value starts the executable that `command` starts.
fn starts_same_executable(entry: &str, command: &str) -> bool {
    started_executable(entry).eq_ignore_ascii_case(started_executable(command))
}

pub const OPT_OUT_VALUE: &str = "AutostartOptOut";
pub const LANGUAGE_VALUE: &str = "Language";

const TASK_NOT_FOUND_HRESULT: u32 = 0x8007_0002;

fn task_query_result(code: Option<i32>, name: &str) -> Result<bool, String> {
    match code {
        Some(0) => Ok(true),
        Some(code) if code as u32 == TASK_NOT_FOUND_HRESULT => Ok(false),
        Some(_) | None => Err(crate::tf!("Could not query the scheduled task {}", name)),
    }
}

/// One way TeleFS would start with Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mechanism {
    RunValue(String),
    StartupShortcut(String),
    ScheduledTask(String),
}

impl std::fmt::Display for Mechanism {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Mechanism::RunValue(n) => f.write_str(&crate::tf!("Run entry {}", n)),
            Mechanism::StartupShortcut(n) => f.write_str(&crate::tf!("Startup shortcut {}", n)),
            Mechanism::ScheduledTask(n) => f.write_str(&crate::tf!("scheduled task {}", n)),
        }
    }
}

/// What the logic needs from Windows.
pub trait StartupStore {
    fn reg_get(&self, key: &str, name: &str) -> Result<Option<String>, String>;
    fn reg_set(&mut self, key: &str, name: &str, value: &str) -> Result<(), String>;
    /// Deleting something that is not there is not an error.
    fn reg_delete(&mut self, key: &str, name: &str) -> Result<(), String>;
    fn startup_shortcut_exists(&self, file: &str) -> Result<bool, String>;
    fn startup_shortcut_remove(&mut self, file: &str) -> Result<(), String>;
    fn task_exists(&self, name: &str) -> Result<bool, String>;
    fn task_delete(&mut self, name: &str) -> Result<(), String>;
}

pub struct Startup<S> {
    pub store: S,
    pub paths: Paths,
}

impl<S: StartupStore> Startup<S> {
    pub fn new(store: S, paths: Paths) -> Self {
        Self { store, paths }
    }

    fn names() -> impl Iterator<Item = &'static str> {
        std::iter::once(RUN_NAME)
    }

    /// Everything that would start TeleFS at sign-in right now (read from Windows, not cached).
    pub fn active(&self) -> Result<Vec<Mechanism>, String> {
        let mut found = Vec::new();
        for name in Self::names() {
            if self.store.reg_get(&self.paths.run_key, name)?.is_some() {
                found.push(Mechanism::RunValue(name.to_owned()));
            }
            let shortcut = format!("{name}.lnk");
            if self.store.startup_shortcut_exists(&shortcut)? {
                found.push(Mechanism::StartupShortcut(shortcut));
            }
            if self.store.task_exists(name)? {
                found.push(Mechanism::ScheduledTask(name.to_owned()));
            }
        }
        Ok(found)
    }

    pub fn is_enabled(&self) -> bool {
        self.active().map(|a| !a.is_empty()).unwrap_or(false)
    }

    /// The person said no; nothing may switch it on again until they say yes.
    pub fn opted_out(&self) -> bool {
        matches!(
            self.store.reg_get(&self.paths.app_key, OPT_OUT_VALUE),
            Ok(Some(v)) if v == "1"
        )
    }

    /// The person asked for it: write the Run value and forget any earlier opt-out.
    pub fn enable(&mut self, command: &str) -> Result<(), String> {
        self.store.reg_set(&self.paths.run_key, RUN_NAME, command)?;
        self.store.reg_delete(&self.paths.app_key, OPT_OUT_VALUE)?;
        // An earlier opt-out may have left Explorer's own "disabled" flag on the entry.
        self.store.reg_delete(&self.paths.approved_key, RUN_NAME)
    }

    /// Keep an existing Run value pointing at `command` (e.g. after the start command gained
    /// `--background`). Only an entry that starts the same executable as `command` is moved: an
    /// entry that starts another install's executable belongs to that install. Never switches it
    /// on: returns whether the value was rewritten.
    pub fn refresh_command(&mut self, command: &str) -> Result<bool, String> {
        match self.store.reg_get(&self.paths.run_key, RUN_NAME)? {
            Some(current) if current != command && starts_same_executable(&current, command) => {
                self.store.reg_set(&self.paths.run_key, RUN_NAME, command)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Switch on by default (first run). Does nothing, and says so, after an opt-out. An entry
    /// that starts another executable belongs to another install, so it is left as it is.
    pub fn enable_unless_opted_out(&mut self, command: &str) -> Result<bool, String> {
        if self.opted_out() {
            return Ok(false);
        }
        match self.store.reg_get(&self.paths.run_key, RUN_NAME)? {
            Some(current) if !starts_same_executable(&current, command) => Ok(false),
            _ => {
                self.store.reg_set(&self.paths.run_key, RUN_NAME, command)?;
                Ok(true)
            }
        }
    }

    /// Remove every mechanism, remember the opt-out, then read Windows again. `Ok` carries what
    /// was removed; `Err` names whatever is still there.
    pub fn disable(&mut self) -> Result<Vec<Mechanism>, String> {
        // The opt-out comes first: even if a removal fails, nothing will re-enable it.
        self.store
            .reg_set(&self.paths.app_key, OPT_OUT_VALUE, "1")?;
        let before = self.active()?;
        for item in &before {
            match item {
                Mechanism::RunValue(name) => {
                    self.store.reg_delete(&self.paths.run_key, name)?;
                    self.store.reg_delete(&self.paths.approved_key, name)?;
                }
                Mechanism::StartupShortcut(file) => self.store.startup_shortcut_remove(file)?,
                Mechanism::ScheduledTask(name) => self.store.task_delete(name)?,
            }
        }
        let left = self.active()?;
        if left.is_empty() {
            Ok(before)
        } else {
            Err(left
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "))
        }
    }

    /// Language the installer (or an earlier run) stored, if any.
    pub fn stored_language(&self) -> Option<String> {
        self.store
            .reg_get(&self.paths.app_key, LANGUAGE_VALUE)
            .ok()
            .flatten()
    }

    pub fn store_language(&mut self, code: &str) -> Result<(), String> {
        self.store
            .reg_set(&self.paths.app_key, LANGUAGE_VALUE, code)
    }
}

#[cfg(windows)]
pub use real::WindowsStore;

#[cfg(windows)]
mod real {
    use super::StartupStore;
    use std::os::windows::ffi::OsStrExt;
    use std::{ptr, str};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
        RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };

    const NOT_FOUND: u32 = 2;

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn check(status: u32) -> Result<(), String> {
        if status == 0 {
            Ok(())
        } else {
            Err(crate::tf!("Windows registry error {}", status))
        }
    }

    /// The real current-user registry, Startup folder and Task Scheduler.
    #[derive(Debug, Default)]
    pub struct WindowsStore;

    impl WindowsStore {
        fn startup_dir() -> Option<std::path::PathBuf> {
            std::env::var_os("APPDATA").map(|a| {
                std::path::PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\Startup")
            })
        }

        fn schtasks(args: &[&str]) -> Option<std::process::ExitStatus> {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("schtasks")
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .ok()
        }

        /// Remove a whole test key (the real-registry test cleans up with this).
        pub fn delete_key(key: &str) -> Result<(), String> {
            let key = wide(key);
            // SAFETY: nul-terminated UTF-16 path under HKCU.
            let status = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, key.as_ptr()) };
            if status == 0 || status == NOT_FOUND {
                Ok(())
            } else {
                check(status)
            }
        }
    }

    impl StartupStore for WindowsStore {
        fn reg_get(&self, key: &str, name: &str) -> Result<Option<String>, String> {
            let key = wide(key);
            let name = wide(name);
            let mut handle: HKEY = ptr::null_mut();
            // SAFETY: nul-terminated inputs; the handle is written on success and closed below.
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    0,
                    KEY_QUERY_VALUE,
                    &mut handle,
                )
            };
            if status == NOT_FOUND {
                return Ok(None);
            }
            check(status)?;
            let mut kind = 0;
            let mut len = 0;
            // SAFETY: a null buffer asks for the required length.
            let first = unsafe {
                RegQueryValueExW(
                    handle,
                    name.as_ptr(),
                    ptr::null(),
                    &mut kind,
                    ptr::null_mut(),
                    &mut len,
                )
            };
            let result = if first == NOT_FOUND {
                Ok(None)
            } else if first != 0 || kind != REG_SZ {
                check(first).map(|()| None)
            } else {
                let mut buf = vec![0u16; (len as usize).div_ceil(2) + 1];
                let mut size = (buf.len() * 2) as u32;
                // SAFETY: buf is writable for `size` bytes.
                let second = unsafe {
                    RegQueryValueExW(
                        handle,
                        name.as_ptr(),
                        ptr::null(),
                        &mut kind,
                        buf.as_mut_ptr().cast(),
                        &mut size,
                    )
                };
                check(second).map(|()| {
                    let units = (size as usize / 2).min(buf.len());
                    let text = String::from_utf16_lossy(&buf[..units]);
                    Some(text.trim_end_matches('\0').to_owned())
                })
            };
            // SAFETY: opened above, closed once.
            unsafe { RegCloseKey(handle) };
            result
        }

        fn reg_set(&mut self, key: &str, name: &str, value: &str) -> Result<(), String> {
            let key = wide(key);
            let name = wide(name);
            let data = wide(value);
            let mut handle: HKEY = ptr::null_mut();
            // SAFETY: nul-terminated inputs; the handle is written on success.
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    0,
                    ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    ptr::null(),
                    &mut handle,
                    ptr::null_mut(),
                )
            };
            check(status)?;
            // SAFETY: `data` is a nul-terminated UTF-16 string and the byte length is right.
            let status = unsafe {
                RegSetValueExW(
                    handle,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32,
                )
            };
            // SAFETY: opened above, closed once.
            unsafe { RegCloseKey(handle) };
            check(status)
        }

        fn reg_delete(&mut self, key: &str, name: &str) -> Result<(), String> {
            let key = wide(key);
            let name = wide(name);
            let mut handle: HKEY = ptr::null_mut();
            // SAFETY: nul-terminated inputs.
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &mut handle,
                )
            };
            if status == NOT_FOUND {
                return Ok(());
            }
            check(status)?;
            // SAFETY: the key is open for value writes.
            let status = unsafe { RegDeleteValueW(handle, name.as_ptr()) };
            // SAFETY: opened above, closed once.
            unsafe { RegCloseKey(handle) };
            if status == 0 || status == NOT_FOUND {
                Ok(())
            } else {
                check(status)
            }
        }

        fn startup_shortcut_exists(&self, file: &str) -> Result<bool, String> {
            let dir = Self::startup_dir().ok_or_else(|| {
                crate::i18n::tr("The Windows Startup folder is unavailable.").into_owned()
            })?;
            match std::fs::metadata(dir.join(file)) {
                Ok(metadata) => Ok(metadata.is_file()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e.to_string()),
            }
        }

        fn startup_shortcut_remove(&mut self, file: &str) -> Result<(), String> {
            let dir = Self::startup_dir().ok_or_else(|| {
                crate::i18n::tr("The Windows Startup folder is unavailable.").into_owned()
            })?;
            match std::fs::remove_file(dir.join(file)) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }

        fn task_exists(&self, name: &str) -> Result<bool, String> {
            let status = Self::schtasks(&["/Query", "/TN", name, "/HRESULT"])
                .ok_or_else(|| crate::tf!("Could not query the scheduled task {}", name))?;
            super::task_query_result(status.code(), name)
        }

        fn task_delete(&mut self, name: &str) -> Result<(), String> {
            match Self::schtasks(&["/Delete", "/TN", name, "/F"]) {
                Some(s) if s.success() => Ok(()),
                _ => Err(crate::tf!("could not delete the scheduled task {}", name)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// In-memory Windows. `stubborn` registry values refuse to be deleted, to prove the failure
    /// is reported instead of claimed as success.
    #[derive(Default)]
    struct Fake {
        reg: BTreeMap<(String, String), String>,
        shortcuts: BTreeSet<String>,
        tasks: BTreeSet<String>,
        stubborn: BTreeSet<String>,
        stuck_task: bool,
        task_query_fails: bool,
        shortcut_query_fails: bool,
    }

    impl StartupStore for Fake {
        fn reg_get(&self, key: &str, name: &str) -> Result<Option<String>, String> {
            Ok(self.reg.get(&(key.into(), name.into())).cloned())
        }
        fn reg_set(&mut self, key: &str, name: &str, value: &str) -> Result<(), String> {
            self.reg.insert((key.into(), name.into()), value.into());
            Ok(())
        }
        fn reg_delete(&mut self, key: &str, name: &str) -> Result<(), String> {
            if self.stubborn.contains(name) && key.ends_with("Run") {
                return Ok(()); // "succeeds" but the value stays: the re-read must catch it
            }
            self.reg.remove(&(key.into(), name.into()));
            Ok(())
        }
        fn startup_shortcut_exists(&self, file: &str) -> Result<bool, String> {
            if self.shortcut_query_fails {
                Err("Could not read the Windows Startup folder.".into())
            } else {
                Ok(self.shortcuts.contains(file))
            }
        }
        fn startup_shortcut_remove(&mut self, file: &str) -> Result<(), String> {
            self.shortcuts.remove(file);
            Ok(())
        }
        fn task_exists(&self, name: &str) -> Result<bool, String> {
            if self.task_query_fails {
                Err(format!("Could not query the scheduled task {name}"))
            } else {
                Ok(self.tasks.contains(name))
            }
        }
        fn task_delete(&mut self, name: &str) -> Result<(), String> {
            if !self.stuck_task {
                self.tasks.remove(name);
            }
            Ok(())
        }
    }

    fn logic(fake: Fake) -> Startup<Fake> {
        Startup::new(fake, Paths::default())
    }

    #[test]
    fn start_with_windows_opens_hidden_in_the_tray() {
        assert_eq!(
            background_command(std::path::Path::new(r"C:\TeleFS\telefs.exe")),
            r#""C:\TeleFS\telefs.exe" --background"#
        );
    }

    #[test]
    fn an_older_start_with_windows_entry_is_updated_to_open_hidden() {
        let run = Paths::default().run_key;
        let new = r#""C:\TeleFS\telefs.exe" --background"#;
        let mut fake = Fake::default();
        fake.reg.insert(
            (run.clone(), "TeleFS".into()),
            r#""C:\TeleFS\telefs.exe""#.into(),
        );
        let mut startup = logic(fake);
        assert!(startup.refresh_command(new).unwrap());
        assert_eq!(
            startup
                .store
                .reg
                .get(&(run.clone(), "TeleFS".into()))
                .map(String::as_str),
            Some(new)
        );
        assert!(!startup.refresh_command(new).unwrap(), "already up to date");

        let mut off = logic(Fake::default());
        assert!(!off.refresh_command(new).unwrap(), "off stays off");
        assert!(off.store.reg.is_empty());
    }

    #[test]
    fn an_entry_for_another_install_is_left_alone() {
        // a portable copy must not repoint the Run value of an installed copy at itself
        let run = Paths::default().run_key;
        let installed = r#""C:\Program Files\TeleFS\telefs.exe" --background"#;
        let mut fake = Fake::default();
        fake.reg
            .insert((run.clone(), "TeleFS".into()), installed.into());
        let mut portable = logic(fake);
        let command = background_command(std::path::Path::new(r"D:\Portable\telefs.exe"));

        assert!(
            !portable.refresh_command(&command).unwrap(),
            "another install's entry is not ours to move"
        );
        assert_eq!(
            portable
                .store
                .reg
                .get(&(run, "TeleFS".into()))
                .map(String::as_str),
            Some(installed)
        );
    }

    #[test]
    fn an_entry_for_the_same_executable_moves_whatever_the_letter_case() {
        // Windows paths ignore case, so the same copy spelled differently is still ours to move
        let run = Paths::default().run_key;
        let mut fake = Fake::default();
        fake.reg.insert(
            (run.clone(), "TeleFS".into()),
            r#""c:\telefs\TELEFS.exe""#.into(),
        );
        let mut startup = logic(fake);
        let command = background_command(std::path::Path::new(r"C:\TeleFS\telefs.exe"));

        assert!(startup.refresh_command(&command).unwrap());
        assert_eq!(
            startup
                .store
                .reg
                .get(&(run, "TeleFS".into()))
                .map(String::as_str),
            Some(command.as_str())
        );
    }

    #[test]
    fn switching_on_by_default_never_replaces_another_executables_entry() {
        // a portable copy on its first run must not take over the Run value of an installed copy
        let run = Paths::default().run_key;
        let installed = r#""C:\Program Files\TeleFS\telefs.exe" --background"#;
        let mut fake = Fake::default();
        fake.reg
            .insert((run.clone(), "TeleFS".into()), installed.into());
        let mut portable = logic(fake);
        let command = background_command(std::path::Path::new(r"D:\Portable\telefs.exe"));

        assert!(
            !portable.enable_unless_opted_out(&command).unwrap(),
            "another install's entry is not ours to replace"
        );
        assert_eq!(
            portable
                .store
                .reg
                .get(&(run, "TeleFS".into()))
                .map(String::as_str),
            Some(installed)
        );
    }

    #[test]
    fn switching_on_by_default_rewrites_an_entry_for_the_same_executable() {
        let run = Paths::default().run_key;
        let mut fake = Fake::default();
        fake.reg.insert(
            (run.clone(), "TeleFS".into()),
            r#""c:\telefs\TELEFS.exe""#.into(),
        );
        let mut startup = logic(fake);
        let command = background_command(std::path::Path::new(r"C:\TeleFS\telefs.exe"));

        assert!(startup.enable_unless_opted_out(&command).unwrap());
        assert_eq!(
            startup
                .store
                .reg
                .get(&(run, "TeleFS".into()))
                .map(String::as_str),
            Some(command.as_str())
        );
    }

    #[test]
    fn startup_names_are_unique_under_windows_case_folding() {
        let names = Startup::<Fake>::names()
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>();
        let unique = names.iter().collect::<BTreeSet<_>>();
        assert_eq!(
            unique.len(),
            names.len(),
            "Windows treats startup mechanism names without case distinctions"
        );
    }

    #[test]
    fn turning_off_removes_every_mechanism_and_reads_windows_again() {
        let mut fake = Fake::default();
        let run = Paths::default().run_key;
        fake.reg.insert(
            (run.clone(), "TeleFS".into()),
            r#""C:\TeleFS\telefs.exe""#.into(),
        );
        fake.shortcuts.insert("TeleFS.lnk".into());
        fake.tasks.insert("TeleFS".into());
        let mut startup = logic(fake);
        assert_eq!(startup.active().unwrap().len(), 3);

        let removed = startup.disable().unwrap();
        assert_eq!(removed.len(), 3);
        assert!(startup.active().unwrap().is_empty());
        assert!(!startup.is_enabled());
        assert!(startup.opted_out());
    }

    #[test]
    fn a_mechanism_that_survives_is_reported_not_hidden() {
        let mut fake = Fake::default();
        let run = Paths::default().run_key;
        fake.reg.insert((run, "TeleFS".into()), "x".into());
        fake.stubborn.insert("TeleFS".into());
        let mut startup = logic(fake);
        let err = startup.disable().unwrap_err();
        assert!(err.contains("Run entry TeleFS"), "{err}");
        assert!(startup.is_enabled());
        assert!(
            startup.opted_out(),
            "the choice is kept even when removal failed"
        );

        let mut fake = Fake::default();
        fake.tasks.insert("TeleFS".into());
        fake.stuck_task = true;
        let err = logic(fake).disable().unwrap_err();
        assert!(err.contains("scheduled task TeleFS"), "{err}");
    }

    #[test]
    fn a_failed_startup_scan_never_confirms_the_opt_out() {
        let mut fake = Fake {
            task_query_fails: true,
            ..Fake::default()
        };
        fake.tasks.insert("TeleFS".into());
        let err = logic(fake).disable().unwrap_err();
        assert!(err.to_lowercase().contains("scheduled task"), "{err}");

        let mut fake = Fake {
            shortcut_query_fails: true,
            ..Fake::default()
        };
        fake.shortcuts.insert("TeleFS.lnk".into());
        let err = logic(fake).disable().unwrap_err();
        assert!(err.to_lowercase().contains("startup folder"), "{err}");
    }

    #[test]
    fn unknown_scheduled_task_query_errors_are_not_treated_as_absence() {
        assert!(task_query_result(Some(0), "TeleFS").unwrap());
        assert!(!task_query_result(Some(0x8007_0002_u32 as i32), "TeleFS").unwrap());
        assert!(task_query_result(Some(0x8007_0005_u32 as i32), "TeleFS").is_err());
        assert!(task_query_result(Some(1), "TeleFS").is_err());
        assert!(task_query_result(None, "TeleFS").is_err());
    }

    #[test]
    fn after_an_opt_out_nothing_switches_it_back_on_by_default() {
        let mut startup = logic(Fake::default());
        assert!(startup.enable_unless_opted_out("cmd").unwrap());
        assert!(startup.is_enabled());
        startup.disable().unwrap();
        assert!(!startup.enable_unless_opted_out("cmd").unwrap());
        assert!(!startup.is_enabled(), "an update must not undo the choice");
        // Only an explicit yes clears the opt-out.
        startup.enable("cmd").unwrap();
        assert!(startup.is_enabled());
        assert!(!startup.opted_out());
    }

    #[test]
    fn the_language_chosen_in_the_installer_is_read_back() {
        let mut startup = logic(Fake::default());
        assert_eq!(startup.stored_language(), None);
        startup.store_language("pt-BR").unwrap();
        assert_eq!(startup.stored_language().as_deref(), Some("pt-BR"));
    }

    /// The same logic against the real registry, in a private HKCU key that is always removed.
    /// Startup folder and Task Scheduler are not touched (they use the fake's empty answers).
    #[cfg(windows)]
    #[test]
    fn real_registry_round_trip_in_a_private_key() {
        struct RealRegistryOnly(WindowsStore, Fake);
        impl StartupStore for RealRegistryOnly {
            fn reg_get(&self, k: &str, n: &str) -> Result<Option<String>, String> {
                self.0.reg_get(k, n)
            }
            fn reg_set(&mut self, k: &str, n: &str, v: &str) -> Result<(), String> {
                self.0.reg_set(k, n, v)
            }
            fn reg_delete(&mut self, k: &str, n: &str) -> Result<(), String> {
                self.0.reg_delete(k, n)
            }
            fn startup_shortcut_exists(&self, f: &str) -> Result<bool, String> {
                self.1.startup_shortcut_exists(f)
            }
            fn startup_shortcut_remove(&mut self, f: &str) -> Result<(), String> {
                self.1.startup_shortcut_remove(f)
            }
            fn task_exists(&self, n: &str) -> Result<bool, String> {
                self.1.task_exists(n)
            }
            fn task_delete(&mut self, n: &str) -> Result<(), String> {
                self.1.task_delete(n)
            }
        }
        let unique = format!(
            "TeleFS-UiTest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let root = format!(r"Software\{unique}");
        let paths = Paths {
            run_key: format!(r"{root}\Run"),
            approved_key: format!(r"{root}\Approved"),
            app_key: format!(r"{root}\App"),
        };
        let mut startup = Startup::new(RealRegistryOnly(WindowsStore, Fake::default()), paths);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert!(
                startup
                    .enable_unless_opted_out(r#""C:\x\telefs.exe""#)
                    .unwrap()
            );
            assert!(startup.is_enabled());
            assert_eq!(
                startup
                    .store
                    .reg_get(&startup.paths.run_key, "TeleFS")
                    .unwrap()
                    .as_deref(),
                Some(r#""C:\x\telefs.exe""#)
            );
            startup.store_language("pt-BR").unwrap();
            assert_eq!(startup.stored_language().as_deref(), Some("pt-BR"));
            assert_eq!(startup.disable().unwrap().len(), 1);
            assert!(!startup.is_enabled());
            assert!(startup.opted_out());
            assert!(!startup.enable_unless_opted_out("x").unwrap());
        }));
        WindowsStore::delete_key(&format!(r"{root}\Run")).unwrap();
        WindowsStore::delete_key(&format!(r"{root}\Approved")).unwrap();
        WindowsStore::delete_key(&format!(r"{root}\App")).unwrap();
        WindowsStore::delete_key(&root).unwrap();
        assert_eq!(
            WindowsStore.reg_get(&root, "anything").unwrap(),
            None,
            "the test key is gone"
        );
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
    }
}
