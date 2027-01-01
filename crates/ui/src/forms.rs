//! Form buffers and their validation. The agent re-checks everything (`RequestBody::validate`);
//! the UI checks first so that mistakes are explained next to the field instead of as an error
//! after a round trip.

use std::path::{Path, PathBuf};
use telefs_ipc::protocol::{
    AddDrive, DEFAULT_DRIVE_SIZE_BYTES, DriveOptions, MAX_DRIVE_SIZE_BYTES, MIN_DRIVE_SIZE_BYTES,
    volume_label,
};

pub const GB: u64 = 1_000_000_000;
/// Default staging cache of a new drive.
pub const DEFAULT_CACHE_GB: u32 = 1;
/// Allowed staging cache range, in GB.
pub const CACHE_GB_RANGE: std::ops::RangeInclusive<u32> = 1..=500;
/// Largest thumbnail and icon cache, in GB; 0 is off.
pub const MAX_PREVIEW_GB: u32 = (telefs_ipc::protocol::MAX_PREVIEW_BYTES / GB) as u32;
/// Shortest password accepted for a new encryption key.
/// Matches the minimum enforced by `telefs_core::crypto::create_key`.
pub const MIN_PASSWORD: usize = 6;
/// Longest accepted drive name and volume label (bytes), as the agent enforces.
pub const MAX_NAME: usize = 128;
pub const MAX_LABEL: usize = 32;
/// Longest login code the field takes.
pub const MAX_CODE: usize = 8;
/// Room in the code field for a whole pasted Telegram message; only the code is kept.
pub const MAX_CODE_PASTE: usize = 512;

/// Unit of the size Windows shows; binary, so Explorer displays the number typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeUnit {
    Gb,
    Tb,
    Pb,
}

impl SizeUnit {
    pub const ALL: [Self; 3] = [Self::Gb, Self::Tb, Self::Pb];

    pub fn label(self) -> &'static str {
        match self {
            Self::Gb => "GB",
            Self::Tb => "TB",
            Self::Pb => "PB",
        }
    }

    /// The largest number this unit can hold within the drive size limit.
    pub fn max_value(self) -> u64 {
        MAX_DRIVE_SIZE_BYTES / self.bytes()
    }

    fn bytes(self) -> u64 {
        1 << match self {
            Self::Gb => 30,
            Self::Tb => 40,
            Self::Pb => 50,
        }
    }
}

/// The drive size as typed: a number and a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriveSize {
    pub value: u64,
    pub unit: SizeUnit,
}

impl DriveSize {
    /// The largest unit that keeps the number whole.
    pub fn from_bytes(bytes: u64) -> Self {
        let unit = [SizeUnit::Pb, SizeUnit::Tb]
            .into_iter()
            .find(|u| bytes >= u.bytes() && bytes.is_multiple_of(u.bytes()))
            .unwrap_or(SizeUnit::Gb);
        Self {
            value: bytes / unit.bytes(),
            unit,
        }
    }

    pub fn bytes(&self) -> Result<u64, String> {
        self.value
            .checked_mul(self.unit.bytes())
            .filter(|b| (MIN_DRIVE_SIZE_BYTES..=MAX_DRIVE_SIZE_BYTES).contains(b))
            .ok_or_else(|| {
                crate::i18n::tr("The drive size must be between 1 GB and 8 PB.").into_owned()
            })
    }
}

/// Where a new drive appears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountTarget {
    Letter(char),
    /// An empty folder on an NTFS volume.
    Folder(String),
}

/// The "New drive" dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddDriveForm {
    pub name: String,
    pub label: String,
    pub target: MountTarget,
    pub(crate) mount_folder_to_create: Option<PathBuf>,
    pub cache_gb: u32,
    pub cache_unlimited: bool,
    pub cache_retention: telefs_ipc::protocol::CacheRetention,
    pub size: DriveSize,
    pub auto_mount: bool,
    /// Adopt an existing TeleFS channel instead of creating a new one (advanced).
    pub use_existing_channel: bool,
    pub channel_id: String,
    pub error: Option<String>,
}

impl AddDriveForm {
    /// A form with sensible defaults: drive letter `T:` (or the next free letter, see
    /// [`letter_note`]); a folder suggestion only when no letter is free at all.
    pub fn new(free: &[char]) -> Self {
        Self {
            name: String::new(),
            label: String::new(),
            target: suggest_letter(free).map_or_else(
                || {
                    MountTarget::Folder(suggest_folder(
                        std::env::var("USERPROFILE").ok().as_deref(),
                    ))
                },
                MountTarget::Letter,
            ),
            mount_folder_to_create: None,
            cache_gb: DEFAULT_CACHE_GB,
            cache_unlimited: false,
            cache_retention: Default::default(),
            auto_mount: true,
            size: DriveSize::from_bytes(DEFAULT_DRIVE_SIZE_BYTES),
            use_existing_channel: false,
            channel_id: String::new(),
            error: None,
        }
    }

    /// The request to send, or the first problem to show.
    pub fn to_request(&self) -> Result<AddDrive, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(crate::i18n::tr("Give the drive a name.").into_owned());
        }
        if name.len() > MAX_NAME {
            return Err(crate::tf!(
                "The name can use at most {} UTF-8 bytes.",
                MAX_NAME
            ));
        }
        // An empty label is the drive's name.
        let label = self.label.trim();
        if label.len() > MAX_LABEL {
            return Err(crate::tf!(
                "The volume label can have at most {} characters.",
                MAX_LABEL
            ));
        }
        let mount_point = match &self.target {
            MountTarget::Letter(c) if c.is_ascii_alphabetic() => {
                format!("{}:", c.to_ascii_uppercase())
            }
            MountTarget::Letter(_) => {
                return Err(crate::i18n::tr("Pick a drive letter.").into_owned());
            }
            MountTarget::Folder(p) => {
                let p = p.trim();
                if p.is_empty() {
                    return Err(
                        crate::i18n::tr("Pick an empty folder to show the drive in.").into_owned(),
                    );
                }
                if !std::path::Path::new(p).is_absolute() && !is_windows_absolute(p) {
                    return Err(
                        crate::i18n::tr("Use the folder's full path, like D:\\TeleFS.")
                            .into_owned(),
                    );
                }
                p.to_owned()
            }
        };
        if !CACHE_GB_RANGE.contains(&self.cache_gb) {
            return Err(crate::tf!(
                "The local cache must be between {} and {} GB.",
                CACHE_GB_RANGE.start(),
                CACHE_GB_RANGE.end()
            ));
        }
        let size_bytes = self.size.bytes()?;
        let channel = if self.use_existing_channel {
            Some(
                self.channel_id
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| "The channel id is a number, like -1001234567890.".to_string())?,
            )
        } else {
            None
        };
        Ok(AddDrive {
            name: name.to_owned(),
            channel,
            options: DriveOptions {
                mount_point,
                label: if label.is_empty() {
                    volume_label(name)
                } else {
                    label.to_owned()
                },
                cache_limit: u64::from(self.cache_gb) * GB,
                read_cache: true,
                cache_unlimited: self.cache_unlimited,
                cache_retention: self.cache_retention,
                cache_dir: None,
                auto_mount: self.auto_mount,
                size_bytes,
                preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
                write_buffer_mb: None,
                remember_password: false,
                direct_upload: false,
            },
        })
    }
}

pub(crate) struct PickedMountFolder {
    pub path: PathBuf,
    pub create_on_submit: bool,
}

/// Use an empty picked folder directly; if it already has content, suggest an unused child named
/// after the drive so mounting never overlays existing files. The caller creates the child only
/// after the user submits the add-drive form.
pub(crate) fn prepare_picked_mount_folder(
    picked: &Path,
    drive_name: &str,
) -> std::io::Result<PickedMountFolder> {
    let mut entries = std::fs::read_dir(picked)?;
    if entries.next().transpose()?.is_none() {
        return Ok(PickedMountFolder {
            path: picked.to_path_buf(),
            create_on_submit: false,
        });
    }

    let base: String = drive_name
        .trim()
        .chars()
        .map(|character| {
            if character.is_control() || r#"\/:*?\"<>|"#.contains(character) {
                '_'
            } else {
                character
            }
        })
        .collect();
    let base = base.trim_matches([' ', '.']);
    let base = if base.is_empty() || matches!(base, "." | "..") {
        "TeleFS"
    } else {
        base
    };

    let mut suffix = 1_u64;
    loop {
        let name = if suffix == 1 {
            base.to_owned()
        } else {
            format!("{base}-{suffix}")
        };
        let candidate = picked.join(name);
        if !candidate.exists() {
            return Ok(PickedMountFolder {
                path: candidate,
                create_on_submit: true,
            });
        }
        suffix = suffix
            .checked_add(1)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::AlreadyExists))?;
    }
}

/// `C:\x` or `\\server\share` regardless of the OS the tests run on.
fn is_windows_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || p.starts_with("\\\\")
}

/// The drive letter offered by default: `T`, the letter people know from the old app; when it is
/// taken, the next free letter after it (U to Z), then the lowest free one.
pub fn suggest_letter(free: &[char]) -> Option<char> {
    let mut free: Vec<char> = free.iter().map(char::to_ascii_uppercase).collect();
    free.sort_unstable();
    if free.contains(&'T') {
        return Some('T');
    }
    free.iter()
        .copied()
        .find(|c| *c > 'T')
        .or_else(|| free.first().copied())
}

/// Why the suggested letter is not `T`, or `None` when it is (or when there is nothing to say).
pub fn letter_note(free: &[char], chosen: char) -> Option<String> {
    let t_is_free = free.iter().any(|c| c.eq_ignore_ascii_case(&'T'));
    if chosen.eq_ignore_ascii_case(&'T') || t_is_free {
        return None;
    }
    Some(crate::tf!(
        "{}: is already in use by another drive or device, so {}: is suggested instead.",
        'T',
        chosen.to_ascii_uppercase()
    ))
}

/// Placeholder text for a new-password field.
pub fn password_hint() -> String {
    crate::tf!("At least {} characters", MIN_PASSWORD)
}

/// Folder offered when no drive letter is free: `TeleFS` inside the user's profile folder.
pub fn suggest_folder(profile: Option<&str>) -> String {
    match profile {
        Some(p) if !p.trim().is_empty() => format!(r"{}\TeleFS", p.trim_end_matches(['\\', '/'])),
        _ => String::new(),
    }
}

/// An empty field keeps the default per-drive cache folder; a custom location must be absolute.
pub fn cache_dir(value: &str) -> Result<Option<String>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if !std::path::Path::new(value).is_absolute() && !is_windows_absolute(value) {
        return Err(crate::i18n::tr("Use a full path for the cache folder.").into_owned());
    }
    Ok(Some(value.to_owned()))
}

/// A new password and its confirmation.
pub fn check_new_password(password: &str, confirm: &str) -> Result<(), String> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(crate::tf!(
            "Use at least {} characters for the password.",
            MIN_PASSWORD
        ));
    }
    if password.len() > telefs_ipc::protocol::MAX_SECRET {
        return Err(crate::i18n::tr("That password is too long.").into_owned());
    }
    if password != confirm {
        return Err(crate::i18n::tr("The two passwords do not match.").into_owned());
    }
    Ok(())
}

/// Keep only what a login code can contain.
pub fn clean_code(input: &str) -> String {
    input
        .chars()
        .filter(char::is_ascii_digit)
        .take(MAX_CODE)
        .collect()
}

#[cfg(test)]
mod tests;
