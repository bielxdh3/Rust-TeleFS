//! Preferences that belong to the window only (theme, zoom, tray behaviour). Drive settings live
//! in the agent; start-with-Windows lives in the registry.
//!
//! Stored as JSON next to the agent's files (`%APPDATA%\TeleFS\ui-settings.json`), written to a
//! temporary file and renamed, with the previous version kept as `.bak` so a torn write or a
//! corrupted file never loses the preferences.

use crate::i18n::Lang;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use telefs_ipc::protocol::WriteMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

/// Interface zoom on top of the monitor's own scale factor.
pub const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 0.8..=2.0;
/// RAM available for the bounded SSD-saving write queue.
pub const WRITE_BUFFER_MB_RANGE: std::ops::RangeInclusive<u16> =
    telefs_ipc::protocol::MIN_WRITE_BUFFER_MB..=telefs_ipc::protocol::MAX_WRITE_BUFFER_MB;

/// The RAM buffer sizes offered in settings: the usual steps up to the PC's memory, which is
/// always the last choice.
pub fn write_buffer_choices(cap_mb: u16) -> Vec<u16> {
    const STEPS: [u16; 23] = [
        8, 16, 32, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096, 6144, 8192,
        12288, 16384, 24576, 32768, 49152,
    ];
    let mut choices: Vec<u16> = STEPS.into_iter().filter(|mb| *mb < cap_mb).collect();
    choices.push(cap_mb.max(*WRITE_BUFFER_MB_RANGE.start()));
    choices.dedup();
    choices
}

/// The colour of buttons, links and highlights; the same choices as on the phone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentChoice {
    #[default]
    Blue,
    Green,
    Purple,
    Orange,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    pub theme: ThemeChoice,
    pub accent: AccentChoice,
    pub zoom: f32,
    /// Closing the window keeps TeleFS in the notification area.
    pub close_to_tray: bool,
    /// The "still running in the notification area" note was shown once.
    pub tray_hint_shown: bool,
    /// Start the agent when the window cannot reach it.
    pub start_agent: bool,
    /// Interface language; `None` follows the Windows display language.
    #[serde(rename = "language")]
    pub lang: Option<Lang>,
    /// Start TeleFS with Windows (on by default). `false` is the person's opt-out, which nothing
    /// switches back on by itself; the installer reads it too.
    pub start_with_windows: bool,
    /// The first-run screen (language, start with Windows) was completed. Files written by
    /// earlier versions have no such field and count as done.
    pub setup_done: bool,
    /// The first drive has been found or created. Missing values belong to existing installs.
    pub first_drive_created: bool,
    /// How Explorer writes stay local until the agent confirms their upload.
    pub write_mode: WriteMode,
    /// RAM buffer for `SaveSsd` of each drive without its own value; at most the PC's memory.
    pub write_buffer_mb: u16,
    /// Part size for uploads started after the next drive mount.
    /// Time ranges of the log (as it writes times) that "Clear logs" removed from the screen.
    pub logs_cleared: Vec<(String, String)>,
    /// Show a Windows notification when an upload fails.
    pub notify_upload_failures: bool,
    /// Drives whose version list shows how many bytes each version gained or lost.
    pub versions_show_change: std::collections::BTreeSet<String>,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            accent: AccentChoice::Blue,
            zoom: 1.0,
            close_to_tray: true,
            tray_hint_shown: false,
            start_agent: true,
            lang: None,
            start_with_windows: true,
            setup_done: true,
            first_drive_created: true,
            write_mode: WriteMode::SaveSsd,
            write_buffer_mb: telefs_ipc::write_buffer::default_mb(
                telefs_ipc::write_buffer::machine_cap_mb(),
                1,
            ),
            logs_cleared: Vec::new(),
            notify_upload_failures: true,
            versions_show_change: std::collections::BTreeSet::new(),
        }
    }
}

impl UiPrefs {
    /// What a PC that never ran TeleFS starts with: the first-run screen comes first.
    pub fn first_run() -> Self {
        Self {
            setup_done: false,
            first_drive_created: false,
            ..Self::default()
        }
    }

    /// [`Self::first_run`] on a PC whose RAM buffer may be at most `cap_mb`.
    fn first_run_for(cap_mb: u16) -> Self {
        Self {
            write_buffer_mb: telefs_ipc::write_buffer::default_mb(cap_mb, 1),
            ..Self::first_run()
        }
        .sanitized_with_cap(cap_mb)
    }

    /// On a first run, what the installer stored (its language page, an unchecked start-with-
    /// Windows box) counts as the person's choice. Later runs ignore it: the settings file wins.
    pub fn seeded_from_installer(mut self, language: Option<&str>, opted_out: bool) -> Self {
        if self.setup_done {
            return self;
        }
        if self.lang.is_none() {
            self.lang = language.and_then(Lang::from_code);
        }
        if opted_out {
            self.start_with_windows = false;
        }
        self
    }

    /// Values a hand-edited file could put out of range are brought back into it. The RAM buffer
    /// never exceeds this PC's memory.
    pub fn sanitized(self) -> Self {
        self.sanitized_with_cap(telefs_ipc::write_buffer::machine_cap_mb())
    }

    /// [`UiPrefs::sanitized`] for a PC whose RAM buffer may be at most `cap_mb`.
    pub fn sanitized_with_cap(mut self, cap_mb: u16) -> Self {
        self.zoom = if self.zoom.is_finite() {
            self.zoom.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end())
        } else {
            1.0
        };
        self.write_buffer_mb = self
            .write_buffer_mb
            .clamp(*WRITE_BUFFER_MB_RANGE.start(), *WRITE_BUFFER_MB_RANGE.end())
            .min(cap_mb.max(*WRITE_BUFFER_MB_RANGE.start()));
        self
    }
}

/// Where the preferences live.
#[derive(Debug, Clone)]
pub struct PrefsFile {
    path: PathBuf,
}

impl PrefsFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// `ui-settings.json` in the data folder the agent uses (see [`telefs_ipc::data_dir`]).
    pub fn default_location() -> Option<Self> {
        telefs_ipc::data_dir::resolve().map(|d| Self::new(d.join("ui-settings.json")))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the experimental grouping of small files is on (off unless chosen).
    pub fn group_small_files(&self) -> bool {
        self.group_small_files_file().is_file()
    }

    pub fn set_group_small_files(&self, on: bool) -> std::io::Result<()> {
        set_marker(&self.group_small_files_file(), on)
    }

    /// Whether uploads are read back to check them (on unless switched off).
    pub fn verify_uploads(&self) -> bool {
        !self
            .marker(telefs_ipc::data_dir::SKIP_UPLOAD_CHECK_FILE)
            .is_file()
    }

    pub fn set_verify_uploads(&self, on: bool) -> std::io::Result<()> {
        set_marker(
            &self.marker(telefs_ipc::data_dir::SKIP_UPLOAD_CHECK_FILE),
            !on,
        )
    }

    /// Whether the recycle bin is also a folder in the drive (on unless switched off).
    pub fn trash_folder(&self) -> bool {
        !self
            .marker(telefs_ipc::data_dir::HIDE_TRASH_FOLDER_FILE)
            .is_file()
    }

    pub fn set_trash_folder(&self, on: bool) -> std::io::Result<()> {
        set_marker(
            &self.marker(telefs_ipc::data_dir::HIDE_TRASH_FOLDER_FILE),
            !on,
        )
    }

    /// Whether the earlier versions are also a folder in the drive (on unless switched off).
    pub fn versions_folder(&self) -> bool {
        !self
            .marker(telefs_ipc::data_dir::HIDE_VERSIONS_FOLDER_FILE)
            .is_file()
    }

    pub fn set_versions_folder(&self, on: bool) -> std::io::Result<()> {
        set_marker(
            &self.marker(telefs_ipc::data_dir::HIDE_VERSIONS_FOLDER_FILE),
            !on,
        )
    }

    fn group_small_files_file(&self) -> PathBuf {
        self.marker(telefs_ipc::data_dir::GROUP_SMALL_FILES_FILE)
    }

    /// A setting the agent reads as the presence of a file.
    fn marker(&self, name: &str) -> PathBuf {
        self.path.with_file_name(name)
    }

    /// Store installer choices under the same keys as the UI while preserving other preferences.
    pub fn set_distribution_preferences(
        &self,
        language: Lang,
        start_with_windows: bool,
    ) -> std::io::Result<()> {
        let mut prefs = self.try_load()?;
        prefs.lang = Some(language);
        prefs.start_with_windows = start_with_windows;
        self.save(&prefs)
    }

    pub fn set_installer_preferences(
        &self,
        language: Lang,
        start_with_windows: bool,
        write_mode: WriteMode,
    ) -> std::io::Result<()> {
        let mut prefs = self.try_load()?;
        prefs.lang = Some(language);
        prefs.start_with_windows = start_with_windows;
        prefs.write_mode = write_mode;
        self.save(&prefs.sanitized())
    }

    fn backup(&self) -> PathBuf {
        self.path.with_extension("json.bak")
    }

    /// The saved preferences for a reader: ones that cannot be read show as the first-run state.
    pub fn load(&self) -> UiPrefs {
        self.load_for(telefs_ipc::write_buffer::machine_cap_mb())
    }

    /// [`PrefsFile::load`] for a PC whose RAM buffer may be at most `cap_mb`.
    pub fn load_for(&self, cap_mb: u16) -> UiPrefs {
        self.try_load_for(cap_mb)
            .unwrap_or_else(|_| UiPrefs::first_run_for(cap_mb))
    }

    /// [`PrefsFile::load`] for a caller that saves what it read back, or acts on the write mode.
    pub fn try_load(&self) -> std::io::Result<UiPrefs> {
        self.try_load_for(telefs_ipc::write_buffer::machine_cap_mb())
    }

    /// The saved preferences; the backup if the main file is missing or damaged; the first-run
    /// state if there is none. A failed read is an error: the backup holds the settings from
    /// before the last save. The old 256 MiB default moves up to the new one until a save leaves
    /// the migration marker.
    pub fn try_load_for(&self, cap_mb: u16) -> std::io::Result<UiPrefs> {
        let cannot_read = |file: &Path, e: std::io::Error| {
            std::io::Error::new(e.kind(), format!("cannot read {}: {e}", file.display()))
        };
        let read = |file: &Path| match std::fs::read(file) {
            Ok(bytes) => Ok(serde_json::from_slice::<UiPrefs>(&bytes).ok()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(cannot_read(file, e)),
        };
        let found = match read(&self.path)? {
            Some(prefs) => Some(prefs),
            None => read(&self.backup())?,
        };
        let Some(mut prefs) = found else {
            return Ok(UiPrefs::first_run_for(cap_mb));
        };
        let migrated = match self.path.parent() {
            Some(dir) => {
                let marker = dir.join(telefs_ipc::write_buffer::MIGRATION_MARKER);
                marker.try_exists().map_err(|e| cannot_read(&marker, e))?
            }
            None => false,
        };
        prefs.write_buffer_mb =
            telefs_ipc::write_buffer::effective_mb(prefs.write_buffer_mb, migrated, cap_mb);
        Ok(prefs.sanitized_with_cap(cap_mb))
    }

    /// Write atomically: temp file, flush, keep the current file as `.bak`, rename into place.
    pub fn save(&self, prefs: &UiPrefs) -> std::io::Result<()> {
        use std::io::Write;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&serde_json::to_vec_pretty(prefs).map_err(std::io::Error::other)?)?;
            f.sync_all()?;
        }
        if self.path.exists() {
            // Only a readable file is worth keeping as the fallback.
            if serde_json::from_slice::<UiPrefs>(&std::fs::read(&self.path)?).is_ok() {
                std::fs::copy(&self.path, self.backup())?;
            }
        }
        std::fs::rename(&tmp, &self.path)?;
        // From now on the stored buffer size is a choice, not the old default.
        if let Some(dir) = self.path.parent() {
            std::fs::write(dir.join(telefs_ipc::write_buffer::MIGRATION_MARKER), b"")?;
        }
        Ok(())
    }
}

fn set_marker(file: &Path, present: bool) -> std::io::Result<()> {
    if present {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        return std::fs::write(file, []);
    }
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod write_buffer_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> (tempfile::TempDir, PrefsFile) {
        let dir = tempfile::tempdir().unwrap();
        let f = PrefsFile::new(dir.path().join("sub").join("ui-settings.json"));
        (dir, f)
    }

    #[test]
    fn the_ram_buffer_is_the_default_write_mode() {
        assert_eq!(UiPrefs::default().write_mode, WriteMode::SaveSsd);
        assert_eq!(UiPrefs::first_run().write_mode, WriteMode::SaveSsd);
    }

    #[test]
    fn missing_file_gives_defaults_and_a_save_round_trips() {
        let (_d, f) = file();
        assert_eq!(f.load(), UiPrefs::first_run());
        assert!(!f.load().setup_done);
        let p = UiPrefs {
            accent: AccentChoice::Green,
            theme: ThemeChoice::Dark,
            zoom: 1.25,
            close_to_tray: false,
            tray_hint_shown: true,
            start_agent: false,
            lang: Some(Lang::PtBr),
            start_with_windows: false,
            setup_done: true,
            first_drive_created: true,
            write_mode: WriteMode::SaferPowerLoss,
            write_buffer_mb: telefs_ipc::protocol::DEFAULT_WRITE_BUFFER_MB,
            logs_cleared: Vec::new(),
            notify_upload_failures: false,
            versions_show_change: ["d1".to_owned()].into(),
        };
        f.save(&p).unwrap();
        assert_eq!(f.load(), p);
    }

    #[test]
    fn old_settings_with_the_removed_upload_notice_key_still_load() {
        let old: UiPrefs = serde_json::from_value(serde_json::json!({
            "upload_notice_dismissed": true,
            "close_to_tray": false
        }))
        .unwrap();
        assert!(!old.close_to_tray);
        assert!(
            serde_json::to_value(old)
                .unwrap()
                .get("upload_notice_dismissed")
                .is_none()
        );
    }

    #[test]
    fn a_corrupted_file_falls_back_to_the_previous_version() {
        let (_d, f) = file();
        let first = UiPrefs {
            theme: ThemeChoice::Light,
            ..UiPrefs::default()
        };
        f.save(&first).unwrap();
        let second = UiPrefs {
            theme: ThemeChoice::Dark,
            ..UiPrefs::default()
        };
        f.save(&second).unwrap();
        std::fs::write(f.path(), b"{ torn wri").unwrap();
        assert_eq!(
            f.load(),
            first,
            "the .bak holds the version before the last save"
        );
    }

    #[test]
    fn unknown_and_missing_fields_are_tolerated_and_values_clamped() {
        let (_d, f) = file();
        std::fs::create_dir_all(f.path().parent().unwrap()).unwrap();
        std::fs::write(f.path(), br#"{"theme":"dark","zoom":9.0,"future":1}"#).unwrap();
        let p = f.load();
        assert_eq!(p.theme, ThemeChoice::Dark);
        assert_eq!(p.zoom, *ZOOM_RANGE.end());
        assert!(p.close_to_tray, "missing fields take their defaults");
        let nan = UiPrefs {
            zoom: f32::NAN,
            ..UiPrefs::default()
        };
        assert_eq!(nan.sanitized().zoom, 1.0);
    }

    #[test]
    fn only_a_new_install_enters_first_drive_setup() {
        let first_run = serde_json::to_value(UiPrefs::first_run()).unwrap();
        assert_eq!(first_run["first_drive_created"], false);

        let mut legacy = serde_json::to_value(UiPrefs::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("first_drive_created");
        let loaded =
            serde_json::to_value(serde_json::from_value::<UiPrefs>(legacy).unwrap()).unwrap();
        assert_eq!(loaded["first_drive_created"], true);
    }

    #[test]
    fn files_from_earlier_versions_skip_the_first_run_screen() {
        let (_d, f) = file();
        std::fs::create_dir_all(f.path().parent().unwrap()).unwrap();
        std::fs::write(f.path(), br#"{"theme":"light"}"#).unwrap();
        let p = f.load();
        assert!(p.setup_done);
        assert_eq!(p.lang, None);
        assert!(p.start_with_windows);
    }

    #[test]
    fn language_and_opt_out_are_stored_with_stable_names() {
        let json = serde_json::to_string(&UiPrefs {
            lang: Some(Lang::PtBr),
            start_with_windows: false,
            ..UiPrefs::default()
        })
        .unwrap();
        assert!(json.contains(r#""language":"pt-BR""#), "{json}");
        assert!(json.contains(r#""start_with_windows":false"#), "{json}");
    }

    #[test]
    fn installer_preferences_use_ui_json_keys_and_preserve_other_settings() {
        let (_d, f) = file();
        f.save(&UiPrefs {
            theme: ThemeChoice::Dark,
            zoom: 1.25,
            lang: Some(Lang::PtBr),
            start_with_windows: false,
            setup_done: false,
            ..UiPrefs::first_run()
        })
        .unwrap();

        f.set_distribution_preferences(Lang::EnUs, true).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(f.path()).unwrap()).unwrap();
        assert_eq!(saved["language"], "en-US");
        assert_eq!(saved["start_with_windows"], true);
        assert_eq!(saved["theme"], "dark");
        assert_eq!(saved["zoom"], 1.25);
        assert_eq!(saved["setup_done"], false);
        assert!(saved.get("lang").is_none());
    }

    #[test]
    fn installer_write_choice_keeps_the_ram_limit_the_user_set() {
        let (_d, f) = file();
        f.save(&UiPrefs {
            theme: ThemeChoice::Dark,
            write_buffer_mb: 96,
            ..UiPrefs::default()
        })
        .unwrap();

        f.set_installer_preferences(Lang::PtBr, false, WriteMode::SaveSsd)
            .unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(f.path()).unwrap()).unwrap();
        assert_eq!(saved["language"], "pt-BR");
        assert_eq!(saved["write_mode"], "save_ssd");
        assert_eq!(saved["write_buffer_mb"], 96);
        assert_eq!(saved["theme"], "dark");
        assert!(!saved["start_with_windows"].as_bool().unwrap());
    }

    #[test]
    fn installer_choices_on_a_fresh_install_leave_the_apps_default_ram_limit() {
        let (_d, f) = file();

        f.set_installer_preferences(Lang::PtBr, false, WriteMode::SaveSsd)
            .unwrap();

        let cap_mb = telefs_ipc::write_buffer::machine_cap_mb();
        assert_eq!(
            f.load().write_buffer_mb,
            telefs_ipc::write_buffer::default_mb(cap_mb, 1)
        );
    }

    #[test]
    fn selected_write_mode_and_buffer_limit_survive_a_settings_save() {
        let (_d, f) = file();
        std::fs::create_dir_all(f.path().parent().unwrap()).unwrap();
        std::fs::write(
            f.path(),
            br#"{"theme":"dark","write_mode":"save_ssd","write_buffer_mb":64}"#,
        )
        .unwrap();

        f.save(&f.load()).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(f.path()).unwrap()).unwrap();
        assert_eq!(saved["write_mode"], "save_ssd");
        assert_eq!(saved["write_buffer_mb"], 64);
        assert_eq!(saved["theme"], "dark");
    }

    #[test]
    fn the_installers_choices_seed_only_the_first_run() {
        let first = UiPrefs::first_run().seeded_from_installer(Some("pt-BR"), true);
        assert_eq!(first.lang, Some(Lang::PtBr));
        assert!(!first.start_with_windows);
        let junk = UiPrefs::first_run().seeded_from_installer(Some("xx"), false);
        assert_eq!(junk.lang, None);
        assert!(junk.start_with_windows);
        let later = UiPrefs::default().seeded_from_installer(Some("pt-BR"), true);
        assert_eq!(
            later.lang, None,
            "an existing settings file is never overridden"
        );
        assert!(later.start_with_windows);
    }

    #[test]
    fn checking_uploads_is_on_until_switched_off_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = PrefsFile::new(dir.path().join("sub").join("ui-settings.json"));
        assert!(file.verify_uploads());
        file.set_verify_uploads(true).unwrap();

        file.set_verify_uploads(false).unwrap();
        file.save(&UiPrefs::default()).unwrap();

        assert!(!PrefsFile::new(file.path()).verify_uploads());
        assert!(file.path().with_file_name("skip-upload-check").is_file());
        file.set_verify_uploads(true).unwrap();
        assert!(file.verify_uploads());
    }

    #[test]
    fn the_versions_folder_is_shown_until_switched_off() {
        let dir = tempfile::tempdir().unwrap();
        let file = PrefsFile::new(dir.path().join("sub").join("ui-settings.json"));
        assert!(file.versions_folder(), "shown by default");
        file.set_versions_folder(false).unwrap();
        assert!(!PrefsFile::new(file.path()).versions_folder());
        assert!(file.path().with_file_name("hide-versions-folder").is_file());
        assert!(file.trash_folder(), "the recycle bin keeps its own choice");
        file.set_versions_folder(true).unwrap();
        assert!(file.versions_folder());
    }

    #[test]
    fn grouping_small_files_is_off_until_chosen_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = PrefsFile::new(dir.path().join("sub").join("ui-settings.json"));
        assert!(file.trash_folder(), "shown by default");
        file.set_trash_folder(false).unwrap();
        assert!(!PrefsFile::new(file.path()).trash_folder());
        file.set_trash_folder(true).unwrap();
        assert!(file.trash_folder());
        assert!(!file.group_small_files());
        file.set_group_small_files(false).unwrap();

        file.set_group_small_files(true).unwrap();
        file.save(&UiPrefs::default()).unwrap();

        assert!(PrefsFile::new(file.path()).group_small_files());
        file.set_group_small_files(false).unwrap();
        assert!(!file.group_small_files());
    }
}
