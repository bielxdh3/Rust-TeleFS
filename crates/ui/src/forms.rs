//! Form buffers and their validation. The agent re-checks everything (`RequestBody::validate`);
//! the UI checks first so that mistakes are explained next to the field instead of as an error
//! after a round trip.

use telefs_ipc::protocol::{AddDrive, DriveOptions};

pub const GB: u64 = 1_000_000_000;
/// Default staging cache of a new drive.
pub const DEFAULT_CACHE_GB: u32 = 10;
/// Allowed staging cache range, in GB.
pub const CACHE_GB_RANGE: std::ops::RangeInclusive<u32> = 1..=500;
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
    pub cache_gb: u32,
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
            label: "TeleFS".into(),
            target: suggest_letter(free).map_or_else(
                || {
                    MountTarget::Folder(suggest_folder(
                        std::env::var("USERPROFILE").ok().as_deref(),
                    ))
                },
                MountTarget::Letter,
            ),
            cache_gb: DEFAULT_CACHE_GB,
            auto_mount: true,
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
                label: label.to_owned(),
                cache_limit: u64::from(self.cache_gb) * GB,
                read_cache: true,
                cache_dir: None,
                auto_mount: self.auto_mount,
            },
        })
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
mod tests {
    use super::*;

    fn valid() -> AddDriveForm {
        let mut f = AddDriveForm::new(&['E', 'T', 'X']);
        f.target = MountTarget::Letter('T');
        f.name = "Photos".into();
        f
    }

    #[test]
    fn a_new_drive_defaults_to_t_and_falls_back_to_a_folder_only_without_free_letters() {
        assert_eq!(
            AddDriveForm::new(&['D', 'T', 'Z']).target,
            MountTarget::Letter('T')
        );
        assert!(
            matches!(AddDriveForm::new(&[]).target, MountTarget::Folder(_)),
            "no free letter at all: a folder"
        );
        assert_eq!(
            suggest_folder(Some(r"C:\Users\ana")),
            r"C:\Users\ana\TeleFS"
        );
        assert_eq!(suggest_folder(None), "");
        assert_eq!(suggest_folder(Some("")), "");
    }

    #[test]
    fn password_rule_matches_the_core_minimum_of_six() {
        assert_eq!(MIN_PASSWORD, 6);
        assert_eq!(password_hint(), "At least 6 characters");
        assert!(check_new_password("12345", "12345").is_err());
        assert!(check_new_password("123456", "123456").is_ok());
    }

    #[test]
    fn defaults_prefer_t_then_the_next_free_letter() {
        assert_eq!(suggest_letter(&['D', 'T', 'Z']), Some('T'));
        assert_eq!(suggest_letter(&['D', 'E', 'Y']), Some('Y'));
        assert_eq!(
            suggest_letter(&['D', 'U', 'Z']),
            Some('U'),
            "next free after T"
        );
        assert_eq!(
            suggest_letter(&['E', 'D']),
            Some('D'),
            "none after T: lowest free"
        );
        assert_eq!(suggest_letter(&[]), None);
        let f = AddDriveForm::new(&['D', 'T']);
        assert_eq!(f.cache_gb, DEFAULT_CACHE_GB);
        assert!(
            f.auto_mount,
            "new drives mount at start-up unless turned off"
        );
        assert_eq!(f.label, "TeleFS");
    }

    #[test]
    fn a_valid_form_becomes_the_request() {
        let r = valid().to_request().unwrap();
        assert_eq!(r.name, "Photos");
        assert_eq!(r.channel, None);
        assert_eq!(
            r.options,
            DriveOptions {
                mount_point: "T:".into(),
                label: "TeleFS".into(),
                cache_limit: 10 * GB,
                read_cache: true,
                cache_dir: None,
                auto_mount: true,
            }
        );
        let mut f = valid();
        f.target = MountTarget::Folder(r"  D:\Mounts\photos ".into());
        f.name = "  Photos  ".into();
        f.use_existing_channel = true;
        f.channel_id = " -1001234567890 ".into();
        let r = f.to_request().unwrap();
        assert_eq!(r.options.mount_point, r"D:\Mounts\photos");
        assert_eq!(r.name, "Photos");
        assert_eq!(r.channel, Some(-1001234567890));
    }

    #[test]
    fn each_field_is_checked_before_sending() {
        let err = |f: AddDriveForm| f.to_request().unwrap_err();
        let mut f = valid();
        f.name = "   ".into();
        assert!(err(f).contains("name"));
        let mut f = valid();
        f.name = "n".repeat(MAX_NAME + 1);
        assert!(err(f).contains("name"));
        let mut f = valid();
        f.label = "l".repeat(MAX_LABEL + 1);
        assert!(err(f).contains("label"));
        let mut f = valid();
        f.target = MountTarget::Folder("  ".into());
        assert!(err(f).contains("folder"));
        let mut f = valid();
        f.target = MountTarget::Folder("relative\\dir".into());
        assert!(err(f).contains("full path"));
        let mut f = valid();
        f.target = MountTarget::Letter('1');
        assert!(err(f).contains("letter"));
        let mut f = valid();
        f.cache_gb = 0;
        assert!(err(f).contains("cache"));
        let mut f = valid();
        f.cache_gb = 501;
        assert!(err(f).contains("cache"));
        let mut f = valid();
        f.use_existing_channel = true;
        f.channel_id = "abc".into();
        assert!(err(f).contains("channel"));
    }

    #[test]
    fn accented_names_report_the_utf8_byte_limit() {
        let mut f = valid();
        f.name = "é".repeat(65);
        assert_eq!(f.name.chars().count(), 65);

        let error = f.to_request().unwrap_err();
        assert!(error.contains("128 UTF-8 bytes"), "{error}");
    }

    #[test]
    fn new_passwords_need_length_and_a_matching_confirmation() {
        assert!(check_new_password("short", "short").is_err());
        assert!(check_new_password("long enough", "long enougH").is_err());
        assert!(check_new_password("long enough", "long enough").is_ok());
        assert!(check_new_password(&"x".repeat(257), &"x".repeat(257)).is_err());
    }

    #[test]
    fn login_codes_keep_digits_only_up_to_the_limit() {
        assert_eq!(clean_code(" 12-34 5"), "12345");
        assert_eq!(clean_code("123456789012"), "12345678");
        assert_eq!(clean_code("abc"), "");
    }

    #[test]
    fn a_pasted_telegram_message_leaves_only_its_code() {
        assert_eq!(
            clean_code("Login code: 52814. Do not give this code to anyone!"),
            "52814"
        );
        assert_eq!(clean_code("Código de login: 70413"), "70413");
    }

    #[test]
    fn a_taken_t_is_explained_when_another_letter_is_suggested() {
        assert_eq!(letter_note(&['D', 'T'], 'T'), None);
        assert_eq!(letter_note(&['D', 'T'], 'D'), None, "T is free: no note");
        let note = letter_note(&['D', 'U'], 'U').unwrap();
        assert!(note.starts_with("T: is already in use"), "{note}");
        assert!(note.contains("U: is suggested"), "{note}");
        assert_eq!(
            AddDriveForm::new(&['D', 'U']).target,
            MountTarget::Letter('U')
        );
        assert_eq!(AddDriveForm::new(&['T']).target, MountTarget::Letter('T'));
    }

    #[test]
    fn cache_folder_is_optional_and_custom_paths_must_be_absolute() {
        assert_eq!(cache_dir("  ").unwrap(), None);
        assert_eq!(
            cache_dir(r" D:\TeleFS Cache ").unwrap(),
            Some(r"D:\TeleFS Cache".into())
        );
        assert!(cache_dir("relative\\cache").is_err());
    }
}
