//! Preferences that belong to the window only (theme, zoom, tray behaviour). Drive settings live
//! in the agent; start-with-Windows lives in the registry.
//!
//! Stored as JSON next to the agent's files (`%APPDATA%\TeleFS\ui-settings.json`), written to a
//! temporary file and renamed, with the previous version kept as `.bak` so a torn write or a
//! corrupted file never loses the preferences.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    pub theme: ThemeChoice,
    pub zoom: f32,
    /// Closing the window keeps TeleFS in the notification area.
    pub close_to_tray: bool,
    /// The "still running in the notification area" note was shown once.
    pub tray_hint_shown: bool,
    /// Start the agent when the window cannot reach it.
    pub start_agent: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            zoom: 1.0,
            close_to_tray: true,
            tray_hint_shown: false,
            start_agent: true,
        }
    }
}

impl UiPrefs {
    /// Values a hand-edited file could put out of range are brought back into it.
    pub fn sanitized(mut self) -> Self {
        self.zoom = if self.zoom.is_finite() {
            self.zoom.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end())
        } else {
            1.0
        };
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

    /// `%APPDATA%\TeleFS\ui-settings.json`, or `TELEFS_DATA_DIR` like the agent.
    pub fn default_location() -> Option<Self> {
        std::env::var_os("TELEFS_DATA_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("TeleFS")))
            .map(|d| Self::new(d.join("ui-settings.json")))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn backup(&self) -> PathBuf {
        self.path.with_extension("json.bak")
    }

    /// The saved preferences; the backup if the main file is unreadable; defaults otherwise.
    pub fn load(&self) -> UiPrefs {
        [self.path.clone(), self.backup()]
            .iter()
            .find_map(|p| {
                let bytes = std::fs::read(p).ok()?;
                serde_json::from_slice::<UiPrefs>(&bytes).ok()
            })
            .unwrap_or_default()
            .sanitized()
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
        std::fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> (tempfile::TempDir, PrefsFile) {
        let dir = tempfile::tempdir().unwrap();
        let f = PrefsFile::new(dir.path().join("sub").join("ui-settings.json"));
        (dir, f)
    }

    #[test]
    fn missing_file_gives_defaults_and_a_save_round_trips() {
        let (_d, f) = file();
        assert_eq!(f.load(), UiPrefs::default());
        let p = UiPrefs {
            theme: ThemeChoice::Dark,
            zoom: 1.25,
            close_to_tray: false,
            tray_hint_shown: true,
            start_agent: false,
        };
        f.save(&p).unwrap();
        assert_eq!(f.load(), p);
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
}
