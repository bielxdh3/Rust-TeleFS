//! Per-user packaging helpers.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use ureq::tls::{RootCerts, TlsConfig};

pub const PRODUCT_NAME: &str = "TeleFS";
pub const INSTALL_DIR_COMPONENTS: [&str; 2] = ["Programs", PRODUCT_NAME];
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASE_API: &str = "https://api.github.com/repos/bielxdh3/Rust-TeleFS/releases/latest";
const RELEASE_DOWNLOAD_BASE: &str = "https://github.com/bielxdh3/Rust-TeleFS/releases/download";
const MAX_RELEASE_JSON: usize = 1024 * 1024;
const MAX_CHECKSUMS: usize = 64 * 1024;
const MAX_INSTALLER: usize = 64 * 1024 * 1024;
const MAX_RELEASE_NOTES: usize = 8 * 1024;
const MAX_REDIRECTS: usize = 5;
const UPDATES_DIR: &str = "TeleFS-updates";
/// The longest a single request may take.
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);
static NEXT_UPDATE_FILE: AtomicU64 = AtomicU64::new(1);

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
    UpToDate {
        current_version: String,
    },
    Available {
        current_version: String,
        latest_version: String,
        release_notes: String,
    },
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    body: Option<String>,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

pub trait ReleaseHttp: Send + Sync {
    fn get(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String>;
}

/// Ureq is blocking, so callers in the agent move these requests to a blocking worker.
pub struct GithubReleaseHttp {
    agent: ureq::Agent,
    /// When the whole operation must be over, redirects included.
    deadline: Instant,
}

impl GithubReleaseHttp {
    fn until(deadline: Instant) -> Self {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(HTTP_TIMEOUT))
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .unversioned_rustls_crypto_provider(Arc::new(
                        rustls::crypto::aws_lc_rs::default_provider(),
                    ))
                    .build(),
            )
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
            deadline,
        }
    }
}

impl ReleaseHttp for GithubReleaseHttp {
    fn get(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        follow_redirects(url, self.deadline, |current, timeout| {
            let response = self
                .agent
                .get(current)
                .config()
                .timeout_global(Some(timeout))
                .build()
                .header("User-Agent", "TeleFS")
                .header("Accept", "application/vnd.github+json")
                .call()
                .map_err(|error| format!("GitHub request failed: {error}"))?;
            let status = response.status().as_u16();
            if (300..400).contains(&status) {
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| "GitHub sent a redirect without a valid location".to_owned())?;
                return Ok(Hop::Redirect(location.to_owned()));
            }
            if status != 200 {
                return Err(format!("GitHub returned HTTP {status}"));
            }
            response
                .into_body()
                .with_config()
                .limit(
                    u64::try_from(max_bytes)
                        .map_err(|_| "HTTP response size limit is too large".to_owned())?,
                )
                .read_to_vec()
                .map(Hop::Body)
                .map_err(|error| format!("Could not read the GitHub response: {error}"))
        })
    }
}

enum Hop {
    Redirect(String),
    Body(Vec<u8>),
}

/// One request per hop, each given the time it may take.
fn follow_redirects(
    url: &str,
    deadline: Instant,
    mut call: impl FnMut(&str, Duration) -> Result<Hop, String>,
) -> Result<Vec<u8>, String> {
    let mut current = url.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        validate_github_url(&current)?;
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("GitHub took too long to answer. Try again.".into());
        }
        match call(&current, left.min(HTTP_TIMEOUT))? {
            Hop::Body(body) => return Ok(body),
            Hop::Redirect(location) => {
                if !location.starts_with("https://") {
                    return Err("GitHub sent a non-HTTPS download redirect".into());
                }
                current = location;
            }
        }
    }
    Err("GitHub sent too many download redirects".into())
}

fn validate_github_url(url: &str) -> Result<(), String> {
    let authority = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .ok_or_else(|| "GitHub request URL must use HTTPS".to_owned())?;
    if authority.contains(['@', ':']) {
        return Err("GitHub request URL has an unexpected authority".into());
    }
    if !matches!(
        authority.to_ascii_lowercase().as_str(),
        "api.github.com"
            | "github.com"
            | "release-assets.githubusercontent.com"
            | "objects.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    ) {
        return Err("GitHub request redirected to an unexpected host".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct StableVersion(u64, u64, u64);

impl StableVersion {
    fn parse(version: &str) -> Result<Self, String> {
        let mut fields = version.split('.');
        let mut parse_field = || {
            let field = fields
                .next()
                .ok_or_else(|| "release version must have three numbers".to_owned())?;
            if field.is_empty()
                || !field.bytes().all(|byte| byte.is_ascii_digit())
                || (field.len() > 1 && field.starts_with('0'))
            {
                return Err("release version contains an invalid number".into());
            }
            field
                .parse::<u64>()
                .map_err(|_| "release version number is too large".to_owned())
        };
        let parsed = Self(parse_field()?, parse_field()?, parse_field()?);
        if fields.next().is_some() {
            return Err("release version must have three numbers".into());
        }
        Ok(parsed)
    }

    fn text(self) -> String {
        format!("{}.{}.{}", self.0, self.1, self.2)
    }
}

struct LatestRelease {
    version: StableVersion,
    version_text: String,
    notes: String,
    checksums_url: String,
    installer_name: String,
    installer_url: String,
}

fn latest_release(http: &dyn ReleaseHttp) -> Result<LatestRelease, String> {
    let bytes = http.get(RELEASE_API, MAX_RELEASE_JSON)?;
    let release: GithubRelease = serde_json::from_slice(&bytes)
        .map_err(|error| format!("GitHub returned invalid release details: {error}"))?;
    if release.draft || release.prerelease {
        return Err("GitHub did not return a published stable release".into());
    }
    let tag_version = release
        .tag_name
        .strip_prefix('v')
        .ok_or_else(|| "GitHub release tag is not a stable version".to_owned())?;
    let version = StableVersion::parse(tag_version)?;
    let version_text = version.text();
    let checksums_url = format!("{RELEASE_DOWNLOAD_BASE}/v{version_text}/SHA256SUMS.txt");
    let installer_name = format!("TeleFS-Setup-x64-{version_text}-unsigned.exe");
    let installer_url = format!("{RELEASE_DOWNLOAD_BASE}/v{version_text}/{installer_name}");
    require_asset(&release.assets, "SHA256SUMS.txt", &checksums_url)?;
    require_asset(&release.assets, &installer_name, &installer_url)?;
    let notes = release
        .body
        .unwrap_or_default()
        .chars()
        .filter(|character| !character.is_control() || matches!(character, '\n' | '\r' | '\t'))
        .take(MAX_RELEASE_NOTES)
        .collect();
    Ok(LatestRelease {
        version,
        version_text,
        notes,
        checksums_url,
        installer_name,
        installer_url,
    })
}

fn require_asset(assets: &[GithubAsset], name: &str, expected_url: &str) -> Result<(), String> {
    let mut named = assets.iter().filter(|asset| asset.name == name);
    let asset = named
        .next()
        .ok_or_else(|| format!("GitHub release is missing {name}"))?;
    if named.next().is_some() {
        return Err(format!("GitHub release has duplicate {name} assets"));
    }
    if asset.browser_download_url != expected_url {
        return Err(format!(
            "GitHub release has an unexpected download link for {name}"
        ));
    }
    Ok(())
}

pub fn check_for_updates_with(
    http: &dyn ReleaseHttp,
    current_version: &str,
) -> Result<UpdateCheck, String> {
    let current = StableVersion::parse(current_version)?;
    let release = latest_release(http)?;
    let current_text = current.text();
    if release.version <= current {
        Ok(UpdateCheck::UpToDate {
            current_version: current_text,
        })
    } else {
        Ok(UpdateCheck::Available {
            current_version: current_text,
            latest_version: release.version_text,
            release_notes: release.notes,
        })
    }
}

pub fn prepare_installer_with(
    http: &dyn ReleaseHttp,
    current_version: &str,
    requested_version: &str,
    temp_dir: &Path,
    deadline: Instant,
) -> Result<PathBuf, String> {
    let current = StableVersion::parse(current_version)?;
    let requested = StableVersion::parse(requested_version)?;
    let in_time = || {
        if Instant::now() < deadline {
            Ok(())
        } else {
            Err("Preparing the update took too long. Try again.".to_owned())
        }
    };
    let release = latest_release(http)?;
    if requested <= current || requested != release.version {
        return Err("The available release changed. Check for updates again.".into());
    }
    in_time()?;
    let checksums = http.get(&release.checksums_url, MAX_CHECKSUMS)?;
    let expected = checksum_for(&checksums, &release.installer_name)?;
    in_time()?;
    let installer = http.get(&release.installer_url, MAX_INSTALLER)?;
    let actual = sha256_hex(&installer);
    if actual != expected {
        return Err("The installer checksum did not match SHA256SUMS.txt.".into());
    }
    // nobody is waiting for a late installer: do not leave it behind
    in_time()?;
    let updates = temp_dir.join(UPDATES_DIR);
    let path = save_verified_installer(&updates, &release.version_text, &installer, in_time)?;
    // earlier releases wrote theirs straight into TEMP
    remove_finished_installers(&updates);
    remove_finished_installers(temp_dir);
    Ok(path)
}

/// How long an installer this process prepared is left for the window to open.
const DELIVERY_GRACE: Duration = Duration::from_secs(60 * 60);

/// Delete the installers in `dir` that nobody can still be writing or about to open: those of
/// an earlier agent, and our own once the grace is over. One that is running stays.
fn remove_finished_installers(dir: &Path) {
    let ours = std::process::id().to_string();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(process) = name.to_str().and_then(prepared_installer_process) else {
            continue;
        };
        // an unknown age counts as recent
        let recent = || {
            entry
                .metadata()
                .and_then(|data| data.modified())
                .map_or(true, |at| {
                    at.elapsed().map_or(true, |age| age < DELIVERY_GRACE)
                })
        };
        if process != ours || !recent() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The process that prepared `name`, for the names [`save_verified_installer`] makes only: a
/// downloaded release has no `-pid-n` suffix.
fn prepared_installer_process(name: &str) -> Option<&str> {
    let number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    name.strip_prefix("TeleFS-Setup-x64-")
        .and_then(|rest| rest.strip_suffix(".exe"))
        .and_then(|rest| rest.split_once("-unsigned-"))
        .and_then(|(_, suffix)| suffix.split_once('-'))
        .filter(|(process, sequence)| number(process) && number(sequence))
        .map(|(process, _)| process)
}

fn checksum_for(file: &[u8], expected_name: &str) -> Result<String, String> {
    let text =
        std::str::from_utf8(file).map_err(|_| "SHA256SUMS.txt is not valid UTF-8".to_owned())?;
    let mut found = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        let Some((hash, name)) = line.split_once(" *") else {
            continue;
        };
        if name != expected_name {
            continue;
        }
        if found.is_some() {
            return Err("SHA256SUMS.txt has more than one installer entry".into());
        }
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("SHA256SUMS.txt has an invalid installer checksum".into());
        }
        found = Some(hash.to_ascii_lowercase());
    }
    found.ok_or_else(|| "SHA256SUMS.txt does not include this installer".into())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn save_verified_installer(
    temp_dir: &Path,
    version: &str,
    installer: &[u8],
    in_time: impl Fn() -> Result<(), String>,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(temp_dir).map_err(|error| {
        format!("Could not prepare a temporary folder for the installer: {error}")
    })?;
    for _ in 0..16 {
        let sequence = NEXT_UPDATE_FILE.fetch_add(1, Ordering::Relaxed);
        let path = temp_dir.join(format!(
            "TeleFS-Setup-x64-{version}-unsigned-{}-{sequence}.exe",
            std::process::id()
        ));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Could not create the verified installer: {error}")),
        };
        if let Err(error) = file.write_all(installer).and_then(|()| file.sync_all()) {
            let _ = std::fs::remove_file(&path);
            return Err(format!("Could not save the verified installer: {error}"));
        }
        // the write and sync may have outlived the client: do not leave the file behind
        drop(file);
        if let Err(late) = in_time() {
            let _ = std::fs::remove_file(&path);
            return Err(late);
        }
        return Ok(path);
    }
    Err("Could not allocate a unique installer file".into())
}

pub fn check_for_updates(deadline: Instant) -> Result<UpdateCheck, String> {
    check_for_updates_with(&GithubReleaseHttp::until(deadline), CURRENT_VERSION)
}

pub fn prepare_update(version: &str, deadline: Instant) -> Result<PathBuf, String> {
    prepare_installer_with(
        &GithubReleaseHttp::until(deadline),
        CURRENT_VERSION,
        version,
        &std::env::temp_dir(),
        deadline,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_redirect_chain_stays_inside_the_operation_deadline() {
        let url = "https://github.com/a";
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut given = Vec::new();
        let body = follow_redirects(url, deadline, |_, timeout| {
            given.push(timeout);
            Ok(if given.len() < 3 {
                Hop::Redirect(url.to_owned())
            } else {
                Hop::Body(Vec::new())
            })
        });
        assert_eq!(body, Ok(Vec::new()));
        assert!(
            given
                .iter()
                .all(|timeout| *timeout <= Duration::from_secs(10)),
            "{given:?}"
        );

        let expired = follow_redirects(url, Instant::now(), |_, _| {
            panic!("no request starts after the deadline")
        });
        assert!(expired.is_err(), "{expired:?}");
    }

    #[test]
    fn a_write_that_crosses_the_deadline_leaves_no_installer() {
        let temp = tempfile::tempdir().unwrap();
        let written = || std::fs::read_dir(temp.path()).unwrap().count();
        // the deadline passes while the bytes are being written and synced
        let expired = || {
            assert_eq!(written(), 1, "checked after the write");
            Err("too late".to_owned())
        };
        let result = save_verified_installer(temp.path(), "1.0.2", b"installer", expired);
        assert_eq!(result, Err("too late".to_owned()));
        assert_eq!(written(), 0);
    }
}
