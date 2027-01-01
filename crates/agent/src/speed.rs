//! The speed limits: kept in a file of the agent's own, so that they hold after a restart and
//! without a window. One value is shared by the transfers of every drive.

use crate::drive::write_file_atomically;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use telefs_ipc::speed::SpeedSettings;
use telefs_telegram::limiter::SpeedLimits;

pub(crate) struct Speed {
    file: PathBuf,
    chosen: Mutex<SpeedSettings>,
    limits: Arc<SpeedLimits>,
}

impl Speed {
    /// No file means no limit; a file that cannot be used also does, and is logged.
    pub(crate) fn load(file: PathBuf) -> Self {
        let read = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice::<SpeedSettings>(&bytes)
                .map_err(|e| e.to_string())
                .and_then(|chosen| chosen.validate().map(|()| chosen)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SpeedSettings::default()),
            Err(e) => Err(e.to_string()),
        };
        let chosen = read.unwrap_or_else(|e| {
            tracing::warn!("the speed limits could not be read, so there are none: {e}");
            SpeedSettings::default()
        });
        let chosen = if chosen.upload.on {
            SpeedSettings::default()
        } else {
            chosen
        };
        let limits = Arc::new(SpeedLimits::default());
        apply(&limits, chosen);
        Self {
            file,
            chosen: Mutex::new(chosen),
            limits,
        }
    }

    /// What every drive's storage waits on.
    pub(crate) fn limits(&self) -> Arc<SpeedLimits> {
        Arc::clone(&self.limits)
    }

    pub(crate) fn get(&self) -> SpeedSettings {
        *self.chosen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Save, then apply: what is in force is always what a restart finds.
    pub(crate) fn set(&self, new: SpeedSettings) -> Result<(), String> {
        // held over the write, so two requests cannot leave the file and the limits apart
        let mut chosen = self.chosen.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = serde_json::to_vec(&new).map_err(|e| e.to_string())?;
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        write_file_atomically(&self.file, &bytes)?;
        apply(&self.limits, new);
        *chosen = new;
        Ok(())
    }
}

fn apply(limits: &SpeedLimits, chosen: SpeedSettings) {
    limits.upload.set_bytes_per_sec(chosen.upload.rate());
    limits.download.set_bytes_per_sec(chosen.download.rate());
}
