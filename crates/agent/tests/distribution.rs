use std::fs;
#[cfg(windows)]
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::{Command, Stdio};
use telefs_agent::distribution::{
    UpdateCheck, check_for_updates, copy_legacy_backup, preview_legacy_backup, user_install_paths,
};

#[test]
fn install_and_data_paths_stay_in_the_current_users_profile() {
    let paths = user_install_paths(
        Path::new(r"D:\Profiles\alice\AppData\Local"),
        Path::new(r"D:\Profiles\alice\AppData\Roaming"),
    );

    assert_eq!(
        paths.install_dir,
        Path::new(r"D:\Profiles\alice\AppData\Local\Programs\TeleFS")
    );
    assert_eq!(
        paths.data_dir,
        Path::new(r"D:\Profiles\alice\AppData\Roaming\TeleFS")
    );
}

#[test]
fn update_check_reports_the_stub_without_contacting_a_service() {
    assert_eq!(
        check_for_updates(),
        UpdateCheck::NotConfigured {
            current_version: env!("CARGO_PKG_VERSION")
        }
    );
}

#[test]
fn legacy_backup_copies_only_sanitized_settings_after_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("legacy");
    fs::create_dir_all(source.join("cache")).unwrap();
    fs::create_dir_all(source.join("secrets")).unwrap();
    let config = source.join("config.json");
    let original_config = br#"{"theme":"dark","autoMount":true,"apiId":22,"apiHash":"private-hash","session":"private-session","channel":{"id":9},"indice":{"nodes":4},"cachePath":"private-cache","lastBackupMsgId":77}"#;
    fs::write(&config, original_config).unwrap();
    fs::write(source.join("preferences.json"), br#"{"accent":"blue"}"#).unwrap();
    fs::write(source.join("indice.json"), br#"{"nodes":4}"#).unwrap();
    fs::write(source.join("cache").join("preview.bin"), b"cache bytes").unwrap();
    fs::write(source.join("secrets").join("credentials.json"), b"secret").unwrap();

    let plan = preview_legacy_backup(&source).unwrap();
    assert_eq!(
        plan.files
            .iter()
            .map(|file| file.relative_path.clone())
            .collect::<Vec<_>>(),
        vec![
            PathBuf::from("config.json"),
            PathBuf::from("preferences.json")
        ]
    );

    let backup = dir.path().join("legacy-backup");
    assert!(copy_legacy_backup(&plan, &backup, false).is_err());
    assert!(!backup.exists(), "declining the opt-in creates no backup");

    let report = copy_legacy_backup(&plan, &backup, true).unwrap();
    assert_eq!(report.files, plan.files);
    let copied_config = fs::read(backup.join("config.json")).unwrap();
    let copied: serde_json::Value = serde_json::from_slice(&copied_config).unwrap();
    assert_eq!(copied["theme"], "dark");
    for key in [
        "apiId",
        "apiHash",
        "session",
        "channel",
        "indice",
        "cachePath",
        "lastBackupMsgId",
    ] {
        assert!(copied.get(key).is_none(), "{key} must not be backed up");
    }
    assert_eq!(
        report.files[0].blake3,
        blake3::hash(&copied_config).to_hex().to_string()
    );
    assert!(!backup.join("indice.json").exists());
    assert!(!backup.join("cache").exists());
    assert_eq!(fs::read(config).unwrap(), original_config);
    assert_eq!(
        fs::read(source.join("cache/preview.bin")).unwrap(),
        b"cache bytes"
    );
}

#[test]
fn failed_legacy_backup_leaves_destination_available_for_retry() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("legacy");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("a.json"), br#"{"theme":"dark"}"#).unwrap();
    let second = source.join("b.json");
    let original_second = br#"{"accent":"blue"}"#;
    fs::write(&second, original_second).unwrap();

    let plan = preview_legacy_backup(&source).unwrap();
    assert_eq!(
        plan.files
            .iter()
            .map(|file| file.relative_path.as_path())
            .collect::<Vec<_>>(),
        vec![Path::new("a.json"), Path::new("b.json")]
    );

    fs::write(&second, br#"{"accent":"red"}"#).unwrap();
    let backup = dir.path().join("legacy-backup");
    assert!(copy_legacy_backup(&plan, &backup, true).is_err());
    assert!(
        !backup.exists(),
        "a rejected copy must not publish its earlier files at the final path"
    );

    fs::write(&second, original_second).unwrap();
    let retry = copy_legacy_backup(&plan, &backup, true);
    assert!(
        retry.is_ok(),
        "the same destination must be reusable after the failed copy"
    );
    assert_eq!(
        fs::read(backup.join("a.json")).unwrap(),
        br#"{"theme":"dark"}"#
    );
    assert_eq!(fs::read(backup.join("b.json")).unwrap(), original_second);
}

#[cfg(windows)]
#[test]
fn confirmed_legacy_backup_requires_confirmation_of_the_current_preview() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("legacy");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("config.json"), br#"{"theme":"dark"}"#).unwrap();
    let backup = dir.path().join("legacy-backup");
    let agent = env!("CARGO_BIN_EXE_telefs-agent");

    let preview = Command::new(agent)
        .args([
            "--backup-legacy-from",
            source.to_str().unwrap(),
            "--backup-legacy-to",
            backup.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(preview.status.success());
    assert!(String::from_utf8_lossy(&preview.stdout).contains("config.json"));
    assert!(!backup.exists());

    // A new safe file appears after the preview. The confirmed run must show this updated plan
    // and wait for a fresh confirmation before copying it.
    fs::write(source.join("preferences.json"), br#"{"accent":"blue"}"#).unwrap();
    let declined = Command::new(agent)
        .args([
            "--backup-legacy-from",
            source.to_str().unwrap(),
            "--backup-legacy-to",
            backup.to_str().unwrap(),
            "--confirm-copy",
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!declined.status.success());
    assert!(String::from_utf8_lossy(&declined.stdout).contains("preferences.json"));
    assert!(!backup.exists(), "the displayed plan was not confirmed");

    let mut confirmed = Command::new(agent)
        .args([
            "--backup-legacy-from",
            source.to_str().unwrap(),
            "--backup-legacy-to",
            backup.to_str().unwrap(),
            "--confirm-copy",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    confirmed
        .stdin
        .take()
        .unwrap()
        .write_all(b"COPY\n")
        .unwrap();
    let confirmed = confirmed.wait_with_output().unwrap();
    assert!(confirmed.status.success());
    assert!(String::from_utf8_lossy(&confirmed.stdout).contains("preferences.json"));
    assert_eq!(
        fs::read(backup.join("preferences.json")).unwrap(),
        br#"{"accent":"blue"}"#
    );
    assert!(source.join("preferences.json").exists());
}

#[test]
fn installer_preserves_autostart_choice_and_clears_it_when_unchecked() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let on_init = installer
        .split_once("Function .onInit")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    assert!(on_init.contains(
        "ReadRegStr $1 HKCU \"Software\\Microsoft\\Windows\\CurrentVersion\\Run\" \"TeleFS\""
    ));
    assert!(on_init.contains("${If} $1 != \"\""));
    assert!(on_init.contains("SectionSetFlags ${SecAutostart} $2"));

    let autostart = installer
        .split_once("Section /o \"Start the TeleFS agent when I sign in (optional)\" SecAutostart")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;
    assert!(autostart.contains("WriteRegStr HKCU"));

    let clear_unchecked = installer
        .split_once("Section -ClearAutostartIfUnchecked")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;
    assert!(clear_unchecked.contains("SectionGetFlags ${SecAutostart} $0"));
    assert!(clear_unchecked.contains("IntOp $0 $0 & ${SF_SELECTED}"));
    assert!(clear_unchecked.contains("${If} $0 == 0"));
    assert!(clear_unchecked.contains("DeleteRegValue HKCU"));
    assert!(
        installer.find("Section /o").unwrap()
            < installer
                .find("Section -ClearAutostartIfUnchecked")
                .unwrap()
    );
}
