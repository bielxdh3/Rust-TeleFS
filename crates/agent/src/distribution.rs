//! Per-user packaging helpers and an opt-in legacy settings backup. The backup only copies
//! sanitized JSON settings; it never imports data or modifies the source tree.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const PRODUCT_NAME: &str = "TeleFS";
pub const INSTALL_DIR_COMPONENTS: [&str; 2] = ["Programs", PRODUCT_NAME];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInstallPaths {
    pub install_dir: PathBuf,
    pub data_dir: PathBuf,
}

pub fn user_install_dir(local_app_data: &Path) -> PathBuf {
    INSTALL_DIR_COMPONENTS
        .iter()
        .fold(local_app_data.to_path_buf(), |path, part| path.join(part))
}

pub fn user_data_dir(roaming_app_data: &Path) -> PathBuf {
    roaming_app_data.join(PRODUCT_NAME)
}

pub fn user_install_paths(local_app_data: &Path, roaming_app_data: &Path) -> UserInstallPaths {
    UserInstallPaths {
        install_dir: user_install_dir(local_app_data),
        data_dir: user_data_dir(roaming_app_data),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheck {
    NotConfigured { current_version: &'static str },
}

pub fn check_for_updates() -> UpdateCheck {
    UpdateCheck::NotConfigured {
        current_version: env!("CARGO_PKG_VERSION"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyBackupFile {
    pub relative_path: PathBuf,
    pub blake3: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyBackupPlan {
    pub files: Vec<LegacyBackupFile>,
    source: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyBackupReport {
    pub files: Vec<LegacyBackupFile>,
}

pub fn preview_legacy_backup(source: &Path) -> io::Result<LegacyBackupPlan> {
    let source = source.canonicalize()?;
    if !source.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "legacy backup source must be a directory",
        ));
    }
    let mut files = Vec::new();
    collect_legacy_settings(&source, &source, &mut files)?;
    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(LegacyBackupPlan { files, source })
}

pub fn copy_legacy_backup(
    plan: &LegacyBackupPlan,
    destination: &Path,
    opted_in: bool,
) -> io::Result<LegacyBackupReport> {
    if !opted_in {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "legacy backup requires explicit opt-in",
        ));
    }
    if plan.source.canonicalize()? != plan.source {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "legacy backup source changed after preview",
        ));
    }
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()?;
    let name = destination.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "backup needs a directory name")
    })?;
    let destination = parent.join(name);
    if destination.starts_with(&plan.source) || plan.source.starts_with(&destination) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "legacy backup destination must be outside the source tree",
        ));
    }
    let ensure_destination_absent = || match fs::symlink_metadata(&destination) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "legacy backup destination already exists",
        )),
    };
    ensure_destination_absent()?;

    static NEXT_STAGING_DIR: AtomicU64 = AtomicU64::new(0);
    let staging = loop {
        let sequence = NEXT_STAGING_DIR.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".telefs-backup-staging-{}-{sequence}",
            std::process::id()
        ));
        match fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };

    let result = (|| {
        let mut files = Vec::with_capacity(plan.files.len());
        for entry in &plan.files {
            if !safe_relative_json_path(&entry.relative_path) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "legacy backup plan contains an unsafe path",
                ));
            }
            let source = plan.source.join(&entry.relative_path);
            if !fs::symlink_metadata(&source)?.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "legacy settings changed after preview",
                ));
            }
            let raw = fs::read(&source)?;
            let Some(safe) = sanitized_settings(&raw) else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "legacy settings changed after preview",
                ));
            };
            let digest = blake3::hash(&safe).to_hex().to_string();
            if digest != entry.blake3 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "legacy settings changed after preview",
                ));
            }
            let target = staging.join(&entry.relative_path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            output.write_all(&safe)?;
            output.sync_all()?;
            let copied = fs::read(&target)?;
            if blake3::hash(&copied).to_hex().as_str() != entry.blake3 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "legacy backup verification failed",
                ));
            }
            files.push(entry.clone());
        }
        ensure_destination_absent()?;
        fs::rename(&staging, &destination)?;
        Ok(LegacyBackupReport { files })
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn collect_legacy_settings(
    source: &Path,
    directory: &Path,
    files: &mut Vec<LegacyBackupFile>,
) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(source).expect("walked below source");
        if relative
            .components()
            .any(|part| sensitive_path_component(part.as_os_str()))
        {
            continue;
        }
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_legacy_settings(source, &path, files)?;
        } else if file_type.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            && safe_relative_json_path(relative)
        {
            if let Some(bytes) = sanitized_settings(&fs::read(&path)?) {
                files.push(LegacyBackupFile {
                    relative_path: relative.to_path_buf(),
                    blake3: blake3::hash(&bytes).to_hex().to_string(),
                });
            }
        }
    }
    Ok(())
}

fn safe_relative_json_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.components().all(|part| match part {
            Component::Normal(name) => !sensitive_path_component(name),
            _ => false,
        })
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

fn sensitive_path_component(component: &std::ffi::OsStr) -> bool {
    let name = component.to_string_lossy().to_ascii_lowercase();
    let parts = name.split(|c: char| !c.is_ascii_alphanumeric());
    parts.into_iter().any(|part| {
        matches!(
            part,
            "api"
                | "auth"
                | "backup"
                | "cache"
                | "caches"
                | "canal"
                | "canais"
                | "channel"
                | "channels"
                | "cred"
                | "credential"
                | "credentials"
                | "credenciais"
                | "index"
                | "indices"
                | "indice"
                | "chat"
                | "chats"
                | "message"
                | "messages"
                | "remote"
                | "secret"
                | "secrets"
                | "segredo"
                | "segredos"
                | "session"
                | "sessions"
                | "sessao"
                | "sessoes"
                | "token"
                | "tokens"
                | "sync"
                | "telegram"
        )
    })
}

fn sensitive_setting_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.starts_with("api")
        || [
            "auth", "backup", "cache", "canal", "channel", "chat", "cifra", "cred", "index",
            "indice", "key", "message", "msg", "password", "remote", "secret", "session", "sessao",
            "sync", "telegram", "token",
        ]
        .iter()
        .any(|part| key.contains(part))
}

fn sanitized_settings(raw: &[u8]) -> Option<Vec<u8>> {
    let mut value: serde_json::Value = serde_json::from_slice(raw).ok()?;
    sanitize_json(&mut value);
    let object = value.as_object()?;
    if object.is_empty() {
        return None;
    }
    serde_json::to_vec(&value).ok()
}

fn sanitize_json(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            object.retain(|key, _| !sensitive_setting_key(key));
            for value in object.values_mut() {
                sanitize_json(value);
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                sanitize_json(value);
            }
        }
        _ => {}
    }
}
