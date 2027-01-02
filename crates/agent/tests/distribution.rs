use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
#[cfg(windows)]
use std::process::{Command, Stdio};
#[cfg(windows)]
use std::sync::Arc;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::time::Duration;
use std::time::Instant;
#[cfg(windows)]
use std::{hash::Hash, hash::Hasher};
use telefs_agent::distribution::{
    ReleaseHttp, UpdateCheck, check_for_updates_with, prepare_installer_with, user_install_paths,
};
#[cfg(windows)]
use telefs_ipc::conn::{Handler, serve_connection};
#[cfg(windows)]
use telefs_ipc::pipe::PipeListener;
#[cfg(windows)]
use telefs_ipc::protocol::{ErrorBody, ErrorCode, Event, RequestBody, ResponseBody};
#[cfg(windows)]
use tokio::sync::broadcast;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::CreateMutexW;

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

const RELEASE_API: &str = "https://api.github.com/repos/bielxdh3/Rust-TeleFS/releases/latest";

struct FakeReleaseHttp {
    responses: BTreeMap<String, Vec<u8>>,
}

impl ReleaseHttp for FakeReleaseHttp {
    fn get(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let body = self
            .responses
            .get(url)
            .cloned()
            .ok_or_else(|| format!("unexpected request: {url}"))?;
        if body.len() > max_bytes {
            return Err("fake response exceeded its size limit".into());
        }
        Ok(body)
    }
}

fn release_http(
    version: &str,
    checksum: Option<&str>,
    installer: Option<&[u8]>,
) -> FakeReleaseHttp {
    let tag = format!("v{version}");
    let installer_name = format!("TeleFS-Setup-x64-{version}-unsigned.exe");
    let base = format!("https://github.com/bielxdh3/Rust-TeleFS/releases/download/{tag}");
    let mut responses = BTreeMap::new();
    let mut assets = vec![format!(
        r#"{{"name":"SHA256SUMS.txt","browser_download_url":"{base}/SHA256SUMS.txt"}}"#
    )];
    if let Some(checksum) = checksum {
        responses.insert(
            format!("{base}/SHA256SUMS.txt"),
            checksum.as_bytes().to_vec(),
        );
    }
    assets.push(format!(
        r#"{{"name":"{installer_name}","browser_download_url":"{base}/{installer_name}"}}"#
    ));
    if let Some(installer) = installer {
        responses.insert(format!("{base}/{installer_name}"), installer.to_vec());
    }
    let api = format!(
        r#"{{"tag_name":"{tag}","draft":false,"prerelease":false,"body":"Release notes","assets":[{}]}}"#,
        assets.join(",")
    );
    responses.insert(RELEASE_API.into(), api.into_bytes());
    FakeReleaseHttp { responses }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn update_check_reports_a_new_stable_release_from_fake_http() {
    let http = release_http("1.0.2", None, None);
    assert_eq!(
        check_for_updates_with(&http, "1.0.1").unwrap(),
        UpdateCheck::Available {
            current_version: "1.0.1".into(),
            latest_version: "1.0.2".into(),
            release_notes: "Release notes".into(),
        }
    );
}

#[test]
fn update_check_reports_up_to_date_and_rejects_untrusted_release_metadata() {
    let same_release = release_http("1.0.2", None, None);
    assert_eq!(
        check_for_updates_with(&same_release, "1.0.2").unwrap(),
        UpdateCheck::UpToDate {
            current_version: "1.0.2".into(),
        }
    );

    let mut wrong_asset_host = release_http("1.0.2", None, None);
    let api = wrong_asset_host.responses.get_mut(RELEASE_API).unwrap();
    let api = String::from_utf8(std::mem::take(api)).unwrap().replace(
        "https://github.com/bielxdh3/Rust-TeleFS/releases/download/v1.0.2/TeleFS-Setup-x64-1.0.2-unsigned.exe",
        "https://example.com/TeleFS-Setup-x64-1.0.2-unsigned.exe",
    );
    wrong_asset_host
        .responses
        .insert(RELEASE_API.into(), api.into_bytes());
    assert!(check_for_updates_with(&wrong_asset_host, "1.0.1").is_err());

    let mut prerelease = release_http("1.0.2", None, None);
    let api = prerelease.responses.get_mut(RELEASE_API).unwrap();
    let api = String::from_utf8(std::mem::take(api))
        .unwrap()
        .replace("v1.0.2", "v1.0.2-rc.1");
    prerelease
        .responses
        .insert(RELEASE_API.into(), api.into_bytes());
    assert!(check_for_updates_with(&prerelease, "1.0.1").is_err());
}

#[test]
fn installer_is_written_only_after_matching_the_release_checksum() {
    let installer = b"verified test installer";
    let name = "TeleFS-Setup-x64-1.0.2-unsigned.exe";
    let checksum = format!("{} *{name}\n", sha256_hex(installer));
    let http = release_http("1.0.2", Some(&checksum), Some(installer));
    let temp = tempfile::tempdir().unwrap();

    let path = prepare_installer_with(&http, "1.0.1", "1.0.2", temp.path(), far_off()).unwrap();

    assert!(
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(name.trim_end_matches(".exe"))
    );
    assert_eq!(path.extension().unwrap(), "exe");
    assert_eq!(std::fs::read(path).unwrap(), installer);
}

#[test]
fn a_mismatched_installer_checksum_leaves_no_executable_file() {
    let expected = b"correct installer";
    let returned = b"different installer";
    let name = "TeleFS-Setup-x64-1.0.2-unsigned.exe";
    let checksum = format!("{} *{name}\n", sha256_hex(expected));
    let http = release_http("1.0.2", Some(&checksum), Some(returned));
    let temp = tempfile::tempdir().unwrap();

    assert!(prepare_installer_with(&http, "1.0.1", "1.0.2", temp.path(), far_off()).is_err());
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
}

fn far_off() -> Instant {
    Instant::now() + Duration::from_secs(3600)
}

#[test]
fn a_preparation_that_outlives_its_budget_writes_no_installer() {
    let installer = b"verified test installer";
    let name = "TeleFS-Setup-x64-1.0.2-unsigned.exe";
    let checksum = format!("{} *{name}\n", sha256_hex(installer));
    let http = release_http("1.0.2", Some(&checksum), Some(installer));
    let temp = tempfile::tempdir().unwrap();

    let result = prepare_installer_with(&http, "1.0.1", "1.0.2", temp.path(), Instant::now());

    assert!(result.is_err(), "{result:?}");
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[test]
fn a_new_installer_replaces_the_ones_left_in_temp() {
    let installer = b"verified test installer";
    let name = "TeleFS-Setup-x64-1.0.2-unsigned.exe";
    let checksum = format!("{} *{name}\n", sha256_hex(installer));
    let http = release_http("1.0.2", Some(&checksum), Some(installer));
    let temp = tempfile::tempdir().unwrap();
    let updates = temp.path().join("TeleFS-updates");
    std::fs::create_dir(&updates).unwrap();
    // left by earlier preparations, here and straight in TEMP by earlier releases
    let stale = [
        updates.join("TeleFS-Setup-x64-1.0.1-unsigned-41-1.exe"),
        temp.path().join("TeleFS-Setup-x64-1.0.0-unsigned-7-2.exe"),
    ];
    // not ours to delete
    let kept = [
        temp.path().join("TeleFS-Setup-x64-1.0.0-unsigned.exe"),
        temp.path().join("notes-unsigned-1-1.exe"),
    ];
    for path in stale.iter().chain(&kept) {
        std::fs::write(path, b"old").unwrap();
    }

    let path = prepare_installer_with(&http, "1.0.1", "1.0.2", temp.path(), far_off()).unwrap();

    assert_eq!(path.parent(), Some(updates.as_path()));
    assert_eq!(std::fs::read(&path).unwrap(), installer);
    for old in &stale {
        assert!(!old.exists(), "{}", old.display());
    }
    for other in &kept {
        assert!(other.exists(), "{}", other.display());
    }
}

#[test]
fn a_second_preparation_keeps_the_installer_the_first_one_delivered() {
    let installer = b"verified test installer";
    let name = "TeleFS-Setup-x64-1.0.2-unsigned.exe";
    let checksum = format!("{} *{name}\n", sha256_hex(installer));
    let http = release_http("1.0.2", Some(&checksum), Some(installer));
    let temp = tempfile::tempdir().unwrap();
    let prepare =
        || prepare_installer_with(&http, "1.0.1", "1.0.2", temp.path(), far_off()).unwrap();

    let first = prepare();
    // one of this agent's own, delivered long ago
    let finished = first.with_file_name(format!(
        "TeleFS-Setup-x64-1.0.1-unsigned-{}-999.exe",
        std::process::id()
    ));
    std::fs::write(&finished, b"old").unwrap();
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
    std::fs::File::options()
        .write(true)
        .open(&finished)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();

    let second = prepare();

    assert_ne!(first, second);
    assert_eq!(std::fs::read(&first).unwrap(), installer);
    assert_eq!(std::fs::read(&second).unwrap(), installer);
    assert!(!finished.exists());
}

#[test]
fn installer_section_flag_references_follow_their_declarations() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let section_declarations: Vec<_> = installer
        .lines()
        .enumerate()
        .filter_map(|(line_number, line)| {
            let declaration = line.trim_start().strip_prefix("Section ")?;
            let identifier = declaration.split_whitespace().last()?;
            if identifier.starts_with(['"', '-', '$']) || identifier.ends_with('"') {
                return None;
            }
            Some((identifier, line_number))
        })
        .collect();

    for (line_number, line) in installer.lines().enumerate() {
        let line = line.trim_start();
        if !line.starts_with("SectionGetFlags ") && !line.starts_with("SectionSetFlags ") {
            continue;
        }
        let Some(section_id) = line
            .split_whitespace()
            .nth(1)
            .and_then(|argument| argument.strip_prefix("${"))
            .and_then(|argument| argument.strip_suffix('}'))
        else {
            continue;
        };
        let declaration_line = section_declarations
            .iter()
            .find_map(|(identifier, declaration_line)| {
                (*identifier == section_id).then_some(*declaration_line)
            })
            .unwrap_or_else(|| panic!("NSIS section id {section_id} is not declared"));
        assert!(
            declaration_line < line_number,
            "NSIS section id {section_id} is used before its declaration"
        );
    }
}

/// The agent is a console program: run by `ExecWait` it opened a black window mid-install, and
/// closing that window killed the shutdown and failed the update. `nsExec` runs it hidden and keeps
/// its message for the error box.
#[test]
fn installer_stops_the_agent_without_a_console_window() {
    let installer = include_str!("../../../distribution/installer.nsi");
    assert!(!installer.contains(r#"ExecWait '"$4" --shutdown'"#));
    assert!(!installer.contains(r#"ExecWait '"$INSTDIR\telefs-agent.exe" --shutdown'"#));
    assert_eq!(installer.matches("nsExec::ExecToStack").count(), 2);
    assert!(installer.contains(
        r#"MessageBox MB_ICONSTOP|MB_OK "$(MSG_INSTALL_AGENT_STOP_FAILED)$\r$\n$\r$\n$R9""#
    ));
    assert!(installer.contains(
        r#"MessageBox MB_ICONSTOP|MB_OK "$(MSG_UNINSTALL_AGENT_STOP_FAILED)$\r$\n$\r$\n$R9""#
    ));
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
    assert!(installer.contains("ui-settings.json"));
    assert!(installer.contains("start_with_windows"));
    assert!(on_init.contains("MUI_LANGDLL_DISPLAY"));
    assert!(on_init.contains("SectionSetFlags ${SecAutostart}"));
    let opt_out_precedence = on_init.find(r#"${If} $4 == "false""#).unwrap();
    let upgrade_without_run_entry = on_init
        .find(r#"${ElseIf} $IsExistingInstall == 1"#)
        .unwrap();
    assert!(opt_out_precedence < upgrade_without_run_entry);

    let autostart = installer
        .split_once("Section \"$(SEC_AUTOSTART)\" SecAutostart")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;
    assert!(autostart.contains("WriteRegStr HKCU"));
    assert!(autostart.contains("telefs.exe"));
    // A sign-in start must open TeleFS hidden in the tray, never as a window.
    assert!(autostart.contains(r#"'"$INSTDIR\telefs.exe" --background'"#));
    assert!(!autostart.contains("Section /o"));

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
        installer
            .find("Section \"$(SEC_AUTOSTART)\" SecAutostart")
            .unwrap()
            < installer
                .find("Section -ClearAutostartIfUnchecked")
                .unwrap()
    );

    let uninstall = installer
        .split_once("Section \"Uninstall\"")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;
    assert!(uninstall.contains(
        "DeleteRegValue HKCU \"Software\\Microsoft\\Windows\\CurrentVersion\\Run\" \"TeleFS\""
    ));
    assert!(uninstall.contains("telefs.exe"));
    assert!(
        uninstall.contains("telefs-agent.exe"),
        "legacy Run entries are removed too"
    );
    // Autostart uses only the Run value: shortcuts go to the Start menu and desktop, never Startup.
    for line in installer.lines().filter(|l| l.contains("CreateShortCut")) {
        assert!(
            line.contains("\"$SMPROGRAMS\\TeleFS.lnk\"")
                || line.contains("\"$DESKTOP\\TeleFS.lnk\""),
            "unexpected shortcut: {line}"
        );
    }
    assert!(!installer.contains("schtasks"));
    assert!(!installer.contains("$SMSTARTUP"));
}

#[test]
fn installer_language_and_portable_package_share_ui_preferences() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let package = include_str!("../../../distribution/package-release.ps1");
    let settings = include_str!("../../ui/src/settings.rs");
    let i18n = include_str!("../../ui/src/i18n.rs");
    let main = include_str!("../../ui/src/main.rs");
    let view = include_str!("../../ui/src/view.rs");
    let readme = include_str!("../../../distribution/README.txt");

    assert!(installer.contains("MUI_LANGDLL_DISPLAY"));
    assert!(installer.contains("MUI_LANGUAGE \"English\""));
    assert!(installer.contains("MUI_LANGUAGE \"PortugueseBR\""));
    assert!(installer.contains("pt-BR"));
    assert!(installer.contains("en-US"));
    assert!(installer.contains("Iniciar com o Windows"));
    assert!(installer.contains(r#"File "${PAYLOAD_DIR}\telefs.exe""#));
    assert!(package.contains("target/release/telefs.exe"));
    assert!(settings.contains("ui-settings.json"));
    assert!(settings.contains(r#"#[serde(rename = "language")]"#));
    assert!(settings.contains("language"));
    assert!(settings.contains("start_with_windows"));
    assert!(i18n.contains("for_windows_langid"));
    assert!(i18n.contains("pt-BR"));
    assert!(i18n.contains("en-US"));
    assert!(view.contains("Action::SetLanguage"));
    assert!(view.contains("for lang in crate::i18n::Lang::ALL"));
    assert!(main.contains("--set-installer-preferences"));
    assert!(main.contains("Lang::from_code"));
    assert!(readme.contains("%APPDATA%\\TeleFS\\ui-settings.json"));
    assert!(readme.contains("first launch"));

    let english_strings = installer
        .lines()
        .filter(|line| {
            line.trim_start().starts_with("LangString ") && line.contains("${LANG_ENGLISH}")
        })
        .count();
    let portuguese_strings = installer
        .lines()
        .filter(|line| {
            line.trim_start().starts_with("LangString ") && line.contains("${LANG_PORTUGUESEBR}")
        })
        .count();
    assert!(english_strings > 0);
    assert_eq!(english_strings, portuguese_strings);
    for line in installer.lines().map(str::trim_start) {
        if line.starts_with("MessageBox ")
            || line.starts_with("${NSD_CreateLabel}")
            || line.starts_with("${NSD_CreateCheckbox}")
            || line.starts_with("Section \"$(SEC_")
        {
            assert!(line.contains("$("), "untranslated installer string: {line}");
        }
    }
}

#[test]
fn interactive_write_mode_page_requires_an_explicit_choice() {
    let installer = include_str!("../../../distribution/installer.nsi");
    assert!(installer.contains("Page custom WriteModePageCreate WriteModePageLeave"));

    let create = installer
        .split_once("Function WriteModePageCreate")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    let leave = installer
        .split_once("Function WriteModePageLeave")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    let save_click = installer
        .split_once("Function WriteModeSelectSaveSsd")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    let safe_click = installer
        .split_once("Function WriteModeSelectSafer")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;

    assert_eq!(create.matches("${NSD_CreateFirstRadioButton}").count(), 1);
    assert_eq!(
        create.matches("${NSD_CreateAdditionalRadioButton}").count(),
        1
    );
    assert!(create.contains("${NSD_Uncheck} $WriteModeSaveRadio"));
    assert!(create.contains("${NSD_Uncheck} $WriteModeSaferRadio"));
    assert!(create.contains("${NSD_SetFocus} $WriteModeSaveRadio"));
    assert!(create.contains("GetDlgItem $WriteModeNextButton $HWNDPARENT 1"));
    assert!(create.contains("EnableWindow $WriteModeNextButton 0"));
    assert!(leave.contains("${NSD_GetState} $WriteModeSaveRadio"));
    assert!(leave.contains("Abort"));
    assert!(save_click.contains("StrCpy $WriteMode \"save_ssd\""));
    assert!(safe_click.contains("StrCpy $WriteMode \"safer_power_loss\""));
    assert!(save_click.trim_start().starts_with("Pop $0"));
    assert!(safe_click.trim_start().starts_with("Pop $0"));
    assert!(save_click.contains("Call WriteModeRecheckNext"));
    assert!(safe_click.contains("Call WriteModeRecheckNext"));
    assert!(!create.contains("NSD_Check"));
    assert!(!create.contains("BM_SETCHECK"));
    assert!(create.contains("$(WM_SAVE_POWER_WARNING)"));
    // Red warnings keep WCAG AA contrast (B83228 is about 6:1 on white) and follow the dialog background.
    assert!(create.contains("SetCtlColors $WriteModeWarning \"B83228\" \"transparent\""));
    assert!(create.contains("SendMessage $WriteModeWarning ${WM_SETFONT}"));
    assert!(create.contains("$(WM_SAFE_DETAILS)"));
    assert!(create.contains("SetCtlColors $WriteModeSafeDetails \"B83228\" \"transparent\""));
    assert!(!create.contains("\"FF0000\""));
    assert!(!create.contains("\"FFFFFF\""));
    assert!(installer.contains("!define MUI_ABORTWARNING"));
}

fn nsis_dialog_units(value: &str) -> u16 {
    if value == "0" {
        0
    } else {
        value
            .strip_suffix('u')
            .expect("write-mode page coordinates must use dialog units")
            .parse()
            .unwrap()
    }
}

fn installer_function<'a>(installer: &'a str, name: &str) -> &'a str {
    installer
        .split_once(&format!("Function {name}\n"))
        .or_else(|| installer.split_once(&format!("Function {name}\r\n")))
        .unwrap_or_else(|| panic!("missing function {name}"))
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0
}

/// Found on the real installer: with nothing selected, Next was enabled and Enter moved on.
/// The page must decide from the radio buttons Windows shows, not from a variable a stray
/// notification can set, and it must keep Next disabled after the page is shown.
#[test]
fn write_mode_page_reads_the_real_radio_state_and_keeps_next_disabled() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let create = installer_function(installer, "WriteModePageCreate");
    let leave = installer_function(installer, "WriteModePageLeave");
    let save_click = installer_function(installer, "WriteModeSelectSaveSsd");
    let safe_click = installer_function(installer, "WriteModeSelectSafer");
    let recheck = installer_function(installer, "WriteModeRecheckNext");

    for state in [
        "${NSD_GetState} $WriteModeSaveRadio",
        "${NSD_GetState} $WriteModeSaferRadio",
    ] {
        assert!(leave.contains(state), "leave reads {state}");
        assert!(recheck.contains(state), "recheck reads {state}");
    }
    assert!(leave.contains("Abort"));
    assert!(leave.contains("StrCpy $WriteMode \"save_ssd\""));
    assert!(leave.contains("StrCpy $WriteMode \"safer_power_loss\""));
    assert!(save_click.contains("Call WriteModeRecheckNext"));
    assert!(safe_click.contains("Call WriteModeRecheckNext"));
    assert!(!save_click.contains("EnableWindow $WriteModeNextButton 1"));
    assert!(!safe_click.contains("EnableWindow $WriteModeNextButton 1"));
    assert!(recheck.contains("EnableWindow $WriteModeNextButton 0"));
    assert!(recheck.contains("EnableWindow $WriteModeNextButton 1"));
    assert!(create.contains("nsDialogs::CreateTimer"));
    assert!(installer.contains("Function WriteModeNextTimer"));
    assert!(create.contains("MUI_HEADER_TEXT"));
}

#[test]
fn write_mode_page_fits_mui_area_and_starts_with_keyboard_focus_on_unselected_choice() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let create = installer
        .split_once("Function WriteModePageCreate")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    let mut previous_bottom = 0;
    let mut ram_label_height = None;

    for line in create
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("${NSD_Create"))
    {
        let fields: Vec<_> = line.split_whitespace().collect();
        assert!(fields.len() >= 6, "unexpected nsDialogs control: {line}");
        let y = nsis_dialog_units(fields[2]);
        let height = nsis_dialog_units(fields[4]);
        assert!(
            y >= previous_bottom,
            "nsDialogs controls overlap vertically: {line}"
        );
        previous_bottom = y + height;
        assert!(
            previous_bottom <= 140,
            "control extends beyond the 140u MUI page: {line}"
        );
        if line.contains("WM_SAVE_RAM_PREFIX") {
            ram_label_height = Some(height);
        }
    }

    assert!(
        ram_label_height.is_some_and(|height| (22..=32).contains(&height)),
        "the localized write-buffer explanation needs room for two or three lines"
    );

    assert!(create.contains("${NSD_Uncheck} $WriteModeSaveRadio"));
    assert!(create.contains("${NSD_Uncheck} $WriteModeSaferRadio"));
    assert!(create.contains("${NSD_SetFocus} $WriteModeSaveRadio"));
    assert!(create.contains("${NSD_OnClick} $WriteModeSaveRadio WriteModeSelectSaveSsd"));
    assert!(create.contains("${NSD_OnClick} $WriteModeSaferRadio WriteModeSelectSafer"));
}

#[test]
fn silent_install_defaults_to_ssd_saving_and_accepts_a_mode_override() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let on_init = installer
        .split_once("Function .onInit")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    assert!(on_init.contains("IfSilent silent_write_mode_setup interactive_write_mode_setup"));
    assert!(on_init.contains("${GetOptions} $R0 \"/MODE=\" $WriteMode"));
    assert!(on_init.contains("StrCpy $WriteMode \"save_ssd\""));
    assert!(on_init.contains("StrCmp $WriteMode \"safer_power_loss\" write_mode_ready"));
    assert!(installer.contains(
        r#"ExecWait '"$INSTDIR\telefs.exe" --set-installer-preferences "$1" "$2" "$WriteMode"' $3"#
    ));
}

#[test]
fn installer_preserves_silent_mode_and_bounds_ram_preferences() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let ui_main = include_str!("../../ui/src/main.rs");
    let ui_settings = include_str!("../../ui/src/settings.rs");
    let on_init = installer
        .split_once("Function .onInit")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    assert!(on_init.contains("Call ReadWriteModePreference"));
    assert!(on_init.contains("StrCmp $WriteMode \"\" write_mode_default"));
    assert!(on_init.contains("StrCpy $WriteMode \"save_ssd\""));
    assert!(on_init.contains("Call ReadEffectiveWriteBuffer"));
    assert!(on_init.contains("File /oname=telefs-preferences.exe"));
    assert!(!installer.contains("Function ReadWriteBufferPreference"));
    assert!(ui_main.contains("--get-effective-write-buffer-mb"));
    // one read: the size written is the one the checked read returned
    let main = compact_rust_formatting(ui_main);
    assert!(main.contains("letprefs=prefs.try_load()?;"));
    assert!(main.contains("std::fs::write(&args[1],prefs.write_buffer_mb.to_string())"));
    assert!(!main.contains("prefs.load()"));
    assert!(ui_settings.contains("default_mb("));
    assert!(ui_settings.contains("effective_mb(prefs.write_buffer_mb, migrated, cap_mb)"));
}

fn compact_rust_formatting(source: &str) -> String {
    let mut compact = String::with_capacity(source.len());
    let mut in_string = false;
    let mut escaped = false;
    for ch in source.chars() {
        if in_string {
            compact.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
            compact.push(ch);
        } else if !ch.is_whitespace() {
            compact.push(ch);
        }
    }
    compact
}

#[test]
fn write_mode_text_is_localized_in_settings_and_installer() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let settings = include_str!("../../ui/src/i18n/pt_b.rs");
    let compact_settings = compact_rust_formatting(settings);
    for (key, english, portuguese) in [
        (
            "WM_SAVE_TITLE",
            "Save my SSD: your drive lasts longer.",
            "Poupar meu SSD: seu disco dura mais.",
        ),
        (
            "WM_SAVE_POWER_WARNING",
            "If power goes out during a copy, you must copy it again.",
            "Se faltar luz durante uma cópia, você precisa copiá-la de novo.",
        ),
        (
            "WM_SAFE_TITLE",
            "Safer if power fails",
            "Mais seguro contra queda de luz",
        ),
        (
            "WM_SAFE_DETAILS",
            "Updates go to disk first and use more SSD. After a sudden shutdown, you may need to keep or repeat the copy.",
            "As alterações vão primeiro para o disco e gastam mais o SSD. Após um desligamento repentino, talvez você precise manter ou refazer a cópia.",
        ),
        (
            "WM_SAFE_RAM",
            "Uses up to 1 MB of memory per active upload.",
            "Usa até 1 MB de memória por envio ativo.",
        ),
        (
            "WM_APPLIES",
            "Takes effect the next time you mount a drive. Pending uploads keep their current mode.",
            "Vale quando você montar o drive novamente. Envios pendentes mantêm o modo atual.",
        ),
    ] {
        assert!(installer.contains(&format!("LangString {key} ${{LANG_ENGLISH}} \"{english}\"")));
        assert!(installer.contains(&format!(
            "LangString {key} ${{LANG_PORTUGUESEBR}} \"{portuguese}\""
        )));
        // the app no longer prints the installer's explanations, only the choices and the warning
        if matches!(key, "WM_SAFE_DETAILS" | "WM_SAFE_RAM" | "WM_APPLIES") {
            continue;
        }
        let expected_pair = compact_rust_formatting(&format!("(\"{english}\", \"{portuguese}\")"));
        // rustfmt keeps a trailing tuple comma on multi-line pairs and omits it on one-line pairs.
        let expected_pair_with_comma =
            compact_rust_formatting(&format!("(\"{english}\", \"{portuguese}\",)"));
        assert!(
            compact_settings.contains(&expected_pair)
                || compact_settings.contains(&expected_pair_with_comma),
            "the Settings translation must keep this exact ordered pair: {english} / {portuguese}"
        );
    }

    assert!(installer.contains(
        "LangString WM_SAVE_RAM_SUFFIX ${LANG_ENGLISH} \"MB of memory per drive (change it in the app's Settings), plus 1 MB per upload.\""
    ));
    assert!(installer.contains(
        "LangString WM_SAVE_RAM_SUFFIX ${LANG_PORTUGUESEBR} \"MB de memória por drive (muda nas Configurações do app), mais 1 MB por envio.\""
    ));
}

#[test]
fn installer_has_no_copy_memory_page() {
    let installer = include_str!("../../../distribution/installer.nsi");
    for gone in [
        "BufferPage",
        "BUF_",
        "GetPhysicallyInstalledSystemMemory",
        "PcMemoryMb",
        "WriteBufferInput",
    ] {
        assert!(!installer.contains(gone), "the installer still has {gone}");
    }
}

/// The size is changed only in the app's Settings: an update keeps it and a fresh install gets
/// the app's default.
#[test]
fn installer_does_not_write_the_buffer_value() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let save = installer_function(installer, "SaveInstallerPreferences");
    assert!(save.contains("--set-installer-preferences"));
    assert!(!save.contains("$WriteBufferMb"));
    let main = compact_rust_formatting(include_str!("../../ui/src/main.rs"));
    assert!(main.contains(r#""--set-installer-preferences"ifargs.len()==3||args.len()==4=>"#));
}

#[test]
fn installer_reads_the_ui_language_before_showing_the_language_picker() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let on_init = installer
        .split_once("Function .onInit")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;

    let read_language = on_init.find("Call ReadLanguagePreference");
    assert!(
        read_language.is_some(),
        "updates must read the language saved by the UI before choosing the installer language"
    );
    assert!(
        read_language.unwrap() < on_init.find("MUI_LANGDLL_DISPLAY").unwrap(),
        "the stored UI language must be available before the language picker opens"
    );

    let reader = installer
        .split_once("Function ReadLanguagePreference")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    assert!(reader.contains("language"));
    assert!(reader.contains(r#"$\"language$\": $\"pt-BR$\""#));
    assert!(reader.contains(r#"$\"language$\":$\"pt-BR$\""#));
    assert!(reader.contains(r#"$\"language$\": $\"en-US$\""#));
    assert!(reader.contains(r#"$\"language$\":$\"en-US$\""#));
}

#[test]
fn installer_update_preserves_explicit_default_destination_and_uses_registered_fallback() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let on_init = installer
        .split_once("Function .onInit")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    let default_install_dir = installer
        .lines()
        .find(|line| line.trim_start().starts_with("InstallDir "))
        .unwrap()
        .trim();
    let explicit_destination_guard = on_init
        .find(r#"StrCmp $INSTDIR "" 0 install_dir_done"#)
        .unwrap();
    let registry_view = on_init.find("SetRegView 64").unwrap();
    let read_location = on_init
        .find(
            "ReadRegStr $3 HKCU \"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\TeleFS\" \"InstallLocation\"",
        )
        .unwrap();
    let validate_existing_install = on_init
        .find("IfFileExists \"$3\\Uninstall.exe\" 0 install_dir_default")
        .unwrap();
    let select_previous_location = on_init.find("StrCpy $INSTDIR $3").unwrap();
    let skip_default_for_registered_location = on_init.find("Goto install_dir_done").unwrap();
    let default_location = on_init.find("install_dir_default:").unwrap();
    let select_default_location = on_init
        .find(r#"StrCpy $INSTDIR "$LOCALAPPDATA\Programs\TeleFS""#)
        .unwrap();
    let skip_registered_location = on_init.find("install_dir_done:").unwrap();

    assert_eq!(default_install_dir, r#"InstallDir """#);
    assert!(
        registry_view < explicit_destination_guard
            && explicit_destination_guard < read_location
            && read_location < validate_existing_install
            && validate_existing_install < select_previous_location
            && select_previous_location < skip_default_for_registered_location
            && skip_default_for_registered_location < default_location
            && default_location < select_default_location
            && select_default_location < skip_registered_location
    );
    assert!(on_init.contains("StrCmp $3 \"\" install_dir_default"));
}

#[test]
fn installer_stops_the_registered_agent_before_replacing_binaries() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let install = installer
        .split_once("Section \"$(SEC_CORE)\" SecCore")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;
    let read_location = install
        .find(
            "ReadRegStr $3 HKCU \"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\TeleFS\" \"InstallLocation\"",
        )
        .unwrap();
    let stop_desktop = install.find(r#"ExecWait '"$5" --shutdown' $0"#).unwrap();
    let stop_agent = install
        .find(r#"nsExec::ExecToStack '"$4" --shutdown'"#)
        .unwrap();
    let replace_files = install.find("SetOutPath \"$INSTDIR\"").unwrap();
    let copy_desktop = install.find(r#"File "${PAYLOAD_DIR}\telefs.exe""#).unwrap();
    let copy_agent = install
        .find(r#"File "${PAYLOAD_DIR}\telefs-agent.exe""#)
        .unwrap();
    let abort = install.find("Abort").unwrap();

    assert!(read_location < stop_desktop && stop_desktop < stop_agent);
    assert!(
        stop_agent < replace_files && replace_files < copy_desktop && copy_desktop < copy_agent
    );
    assert!(install.contains("IfFileExists \"$3\\telefs-agent.exe\""));
    assert!(install.contains("StrCmp $0 0 install_agent_stopped install_stop_failed"));
    assert!(
        abort < replace_files,
        "failed shutdown must abort before file replacement"
    );
}

#[test]
fn release_package_includes_the_required_winfsp_license_notice() {
    let package = include_str!("../../../distribution/package-release.ps1");
    let installer = include_str!("../../../distribution/installer.nsi");
    let readme = include_str!("../../../distribution/README.txt");
    let uninstall = installer
        .split_once("Section \"Uninstall\"")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;

    assert!(package.contains("vendor/LICENSE-winfsp.txt"));
    assert!(package.contains("target/release/telefs.exe"));
    assert!(installer.contains(r#"File "${PAYLOAD_DIR}\LICENSE-winfsp.txt""#));
    assert!(installer.contains(r#"File "${PAYLOAD_DIR}\telefs.exe""#));
    assert!(uninstall.contains(r#"Delete "$INSTDIR\LICENSE-winfsp.txt""#));
    assert!(uninstall.contains(r#"Delete "$INSTDIR\telefs.exe""#));
    assert!(
        readme.contains("WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos")
    );
    assert!(readme.contains("https://github.com/winfsp/winfsp"));
}

#[test]
fn winfsp_msi_is_pinned_embedded_and_installed_per_user() {
    let package = include_str!("../../../distribution/package-release.ps1");
    let installer = include_str!("../../../distribution/installer.nsi");
    let readme = include_str!("../../../distribution/README.txt");

    assert!(
        package.contains(
            "https://github.com/winfsp/winfsp/releases/download/v2.1/winfsp-2.1.25156.msi"
        )
    );
    assert!(package.contains("073A70E00F77423E34BED98B86E600DEF93393BA5822204FAC57A29324DB9F7A"));
    assert!(package.contains("Get-FileHash"));
    assert!(package.contains("if ($actualWinFspHash -ne $winFspSha256)"));
    assert!(package.contains("throw 'WinFsp MSI SHA-256 mismatch'"));
    assert!(package.contains("/DWINFSP_MSI=$winFspMsi"));
    assert!(package.contains("$winFspMsi = Join-Path $staging 'winfsp.msi'"));
    assert!(installer.contains("RequestExecutionLevel user"));
    assert!(installer.contains(r#"File /oname=winfsp.msi "${WINFSP_MSI}""#));
    assert!(readme.contains("The installer includes and installs WinFsp"));
    assert!(readme.contains("The portable ZIP does not install WinFsp"));
    assert!(readme.contains("https://winfsp.dev/rel/"));
    assert!(!readme.contains("does not bundle or install WinFsp"));
}

#[test]
fn winfsp_install_accepts_reboot_required_and_surfaces_declined_uac() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let section = installer.split_once("Section -InstallWinFsp");
    assert!(
        section.is_some(),
        "missing dedicated WinFsp prerequisite section"
    );
    let install = section.unwrap().1.split_once("SectionEnd").unwrap().0;

    assert!(installer.contains("GetDLLVersion"));
    assert!(installer.contains("0x00020001"));
    assert!(installer.contains("0x62440000"));
    assert_eq!(
        install.matches("Call WinFspVersionSufficient").count(),
        2,
        "detect WinFsp before the elevated install and again afterward"
    );
    assert!(install.contains("Call InstallWinFspElevated"));
    assert!(install.contains("StrCmp $WinFspExitCode 0 winfsp_recheck"));
    assert!(install.contains("StrCmp $WinFspExitCode 3010 winfsp_recheck"));
    assert!(install.contains("StrCmp $WinFspExitCode 1223 winfsp_install_failed"));
    assert!(installer.contains("ShellExecuteEx"));
    assert!(installer.contains("WaitForSingleObject"));
    assert!(installer.contains("GetExitCodeProcess"));
    assert!(installer.contains(r#"t "runas""#));
    assert!(installer.contains(r#"t "$SYSDIR\msiexec.exe""#));
    assert!(installer.contains("/qn /norestart"));
    assert!(installer.contains("1223"));
    assert!(installer.contains("$(MSG_WINFSP)"));
    assert!(installer.contains("MSG_WINFSP ${LANG_ENGLISH}"));
    assert!(installer.contains("MSG_WINFSP ${LANG_PORTUGUESEBR}"));
    assert!(installer.contains("https://winfsp.dev/rel/"));
}

#[test]
fn missing_winfsp_stops_setup_before_any_file_or_registry_is_written() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let winfsp = installer
        .find("Section -InstallWinFsp")
        .expect("missing dedicated WinFsp prerequisite section");
    let core = installer
        .find("Section \"$(SEC_CORE)\" SecCore")
        .expect("missing core section");
    assert!(
        winfsp < core,
        "WinFsp must be checked before the core section copies binaries and registers the uninstaller"
    );

    let section = &installer[winfsp..];
    let section = section.split_once("SectionEnd").unwrap().0;
    let failed = section
        .split_once("winfsp_install_failed:")
        .expect("missing failure path")
        .1
        .split_once("winfsp_install_done:")
        .unwrap()
        .0;
    assert!(
        failed.contains("Abort"),
        "a declined UAC prompt or failed MSI must end setup instead of falling through to success"
    );
    assert!(
        failed.contains("/SD IDOK"),
        "silent setup must not hang on the warning"
    );

    let init = section
        .find("InitPluginsDir")
        .expect("plugins dir must be initialised");
    let out = section.find("SetOutPath \"$PLUGINSDIR\"").unwrap();
    assert!(
        init < out,
        "the MSI is extracted into an initialised plugins dir"
    );
}

#[test]
fn installer_start_never_warns_about_winfsp_before_the_prerequisite_section_runs() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let on_init = installer_function(installer, ".onInit");

    assert!(
        !on_init.contains("MSG_WINFSP"),
        "setup start has not looked for WinFsp yet, so it must not claim it is missing"
    );
    assert_eq!(
        installer.matches("\"$(MSG_WINFSP)\"").count(),
        1,
        "only a failed prerequisite install may show the warning"
    );
}

#[test]
fn winfsp_uninstaller_never_removes_the_dependency() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let uninstall = installer
        .split_once("Section \"Uninstall\"")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0
        .to_ascii_lowercase();

    assert!(!uninstall.contains("msiexec"));
    assert!(!uninstall.contains("winfsp.msi"));
    assert!(!uninstall.contains("software\\winfsp"));
    assert!(!uninstall.contains("winfsp-x64.dll"));
}

#[test]
fn an_old_uninstaller_preserves_registry_entries_owned_by_a_new_install() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let uninstall = installer
        .split_once("Section \"Uninstall\"")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;
    let cleanup = uninstall.split_once("un_files_removed:").unwrap().1;
    let run_read = cleanup
        .find(r#"ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS""#)
        .unwrap();
    let run_guard = cleanup
        .find(r#"StrCmp $3 '"$INSTDIR\telefs.exe"' un_remove_run_entry un_check_legacy_run"#)
        .unwrap();
    let run_delete = cleanup
        .find(r#"DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "TeleFS""#)
        .unwrap();
    let install_location_read = cleanup
        .find(r#"ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation""#)
        .unwrap();
    let install_location_guard = cleanup
        .find(r#"StrCmp $3 "$INSTDIR" un_remove_uninstall_entry un_registry_entries_preserved"#)
        .unwrap();
    let uninstall_key_delete = cleanup
        .find(r#"DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS""#)
        .unwrap();

    assert!(run_read < run_guard && run_guard < run_delete);
    assert!(
        install_location_read < install_location_guard
            && install_location_guard < uninstall_key_delete
    );
}

#[test]
fn an_old_uninstaller_skips_shutdown_when_a_new_install_owns_the_agent() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let uninstall = installer
        .split_once("Section \"Uninstall\"")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;
    let install_location_read = uninstall
        .find(r#"ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation""#)
        .unwrap();
    let ownership_guard =
        uninstall.find(r#"StrCmp $3 "$INSTDIR" un_current_install_owner un_agent_stopped"#);
    assert!(
        ownership_guard.is_some(),
        "shutdown must be skipped when this uninstaller does not own the registered install"
    );
    let ownership_guard = ownership_guard.unwrap();
    let shutdown = uninstall
        .find(r#"nsExec::ExecToStack '"$INSTDIR\telefs-agent.exe" --shutdown'"#)
        .unwrap();

    assert!(
        install_location_read < ownership_guard && ownership_guard < shutdown,
        "an old uninstaller must prove it owns the registered install before sending the shared shutdown request"
    );
    let skip_shutdown = uninstall.find("un_agent_stopped:").unwrap();
    let remove_old_host = uninstall
        .find(r#"Delete "$INSTDIR\telefs-fs-host.exe""#)
        .unwrap();
    assert!(
        ownership_guard < skip_shutdown && skip_shutdown < remove_old_host,
        "skipping shutdown for another registered install must still clean up this install's files"
    );
}

#[test]
fn an_old_uninstaller_preserves_shared_data_owned_by_a_new_install() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let uninstall = installer
        .split_once("Section \"Uninstall\"")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;
    let owner_var = installer.find("Var IsInstallOwner");
    let initialize_owner = uninstall.find("StrCpy $IsInstallOwner 0");
    let install_location_read = uninstall
        .find(r#"ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation""#);
    let ownership_guard =
        uninstall.find(r#"StrCmp $3 "$INSTDIR" un_current_install_owner un_agent_stopped"#);
    let owner_label = uninstall.find("un_current_install_owner:");
    let set_owner = uninstall.find("StrCpy $IsInstallOwner 1");
    let data_option = uninstall.find("${If} $DeleteUserData == 1").unwrap();
    let data_guard = uninstall.find("StrCmp $IsInstallOwner 1 0 un_data_removed");
    let data_delete = uninstall.find("RMDir /r \"$APPDATA\\TeleFS\"").unwrap();

    assert!(
        owner_var.is_some(),
        "uninstaller must track install ownership"
    );
    assert!(initialize_owner.is_some(), "ownership starts as unowned");
    assert!(owner_label.is_some() && set_owner.is_some());
    assert!(ownership_guard.is_some_and(|guard| {
        install_location_read.is_some_and(|read| read < guard)
            && owner_label.is_some_and(|label| guard < label)
            && set_owner.is_some_and(|set| owner_label.is_some_and(|label| label < set))
            && set_owner.is_some_and(|set| set < data_option)
    }));
    assert!(
        data_guard.is_some_and(|guard| data_option < guard && guard < data_delete),
        "an old uninstaller must skip shared data deletion when another install owns the agent"
    );
}

#[test]
fn the_delete_data_option_is_disabled_with_an_explanation_when_another_install_owns_the_data() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let page = installer
        .split_once("Function un.DeleteDataPageCreate")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    let owner_read = page.find(
        r#"ReadRegStr $3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\TeleFS" "InstallLocation""#,
    );
    let owner_check = page.find(r#"StrCmp $3 "$INSTDIR""#);
    let checkbox = page.find("${NSD_CreateCheckbox}").unwrap();
    let disable = page.find("EnableWindow $DeleteDataCheckbox 0");
    let explanation = page.contains("$(UN_DATA_OTHER_OWNER)")
        && installer.contains("Another TeleFS installation");

    assert!(
        owner_read.is_some_and(|read| owner_check.is_some_and(|check| read < check)),
        "the page must read the registered install before offering data deletion"
    );
    assert!(
        disable.is_some_and(|disable| checkbox < disable),
        "the delete option must be disabled when another install owns the shared data"
    );
    assert!(
        explanation,
        "the page must explain why the option is disabled"
    );
    let leave = installer
        .split_once("Function un.DeleteDataPageLeave")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    assert!(
        leave.contains("${NSD_GetState} $DeleteDataCheckbox $DeleteUserData"),
        "the removal step keeps its own ownership guard"
    );
}

#[test]
fn uninstaller_stops_agent_and_keeps_retry_entry_until_cleanup_succeeds() {
    let installer = include_str!("../../../distribution/installer.nsi");
    let uninstall = installer
        .split_once("Section \"Uninstall\"")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;
    let stop_desktop = uninstall
        .find(r#"ExecWait '"$INSTDIR\telefs.exe" --shutdown' $0"#)
        .unwrap();
    let stop_agent = uninstall
        .find(r#"nsExec::ExecToStack '"$INSTDIR\telefs-agent.exe" --shutdown'"#)
        .unwrap();
    assert!(!uninstall.contains("--shutdown --data-dir \"$APPDATA\\TeleFS\""));
    let desktop = uninstall.find("Delete \"$INSTDIR\\telefs.exe\"").unwrap();
    let host = uninstall
        .find("Delete \"$INSTDIR\\telefs-fs-host.exe\"")
        .unwrap();
    let agent = uninstall
        .find("Delete \"$INSTDIR\\telefs-agent.exe\"")
        .unwrap();
    let readme = uninstall.find("Delete \"$INSTDIR\\README.txt\"").unwrap();
    let uninstaller = uninstall
        .find("Delete \"$INSTDIR\\Uninstall.exe\"")
        .unwrap();
    let files_removed = uninstall.find("un_files_removed:").unwrap();
    let run_entry = uninstall
        .find(
            "DeleteRegValue HKCU \"Software\\Microsoft\\Windows\\CurrentVersion\\Run\" \"TeleFS\"",
        )
        .unwrap();
    let uninstall_entry = uninstall
        .find(
            "DeleteRegKey HKCU \"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\TeleFS\"",
        )
        .unwrap();

    assert!(stop_desktop < stop_agent && stop_agent < desktop);
    assert!(desktop < host && host < agent && agent < readme && readme < uninstaller);
    assert!(
        uninstaller < files_removed && files_removed < run_entry && run_entry < uninstall_entry
    );
    // nsExec leaves "error" when the agent cannot start, so any non-zero result still aborts.
    let result = uninstall.find("Pop $0").unwrap();
    let guard = uninstall
        .find("StrCmp $0 0 un_agent_stopped un_stop_failed")
        .unwrap();
    assert!(stop_agent < result && result < guard);
    assert!(uninstall.matches("IfErrors un_files_locked").count() >= 4);
    let stop_failure = uninstall
        .split_once("un_stop_failed:")
        .unwrap()
        .1
        .split_once("un_files_locked:")
        .unwrap()
        .0;
    let file_failure = uninstall
        .split_once("un_files_locked:")
        .unwrap()
        .1
        .split_once("un_files_removed:")
        .unwrap()
        .0;
    assert!(stop_failure.contains("Abort"));
    assert!(file_failure.contains("Abort"));
}

#[cfg(windows)]
struct ShutdownOnly {
    requested: Arc<AtomicBool>,
    events: broadcast::Sender<Event>,
}

#[cfg(windows)]
impl Handler for ShutdownOnly {
    async fn handle(&self, body: RequestBody) -> Result<ResponseBody, ErrorBody> {
        match body {
            RequestBody::Shutdown => {
                self.requested.store(true, Ordering::SeqCst);
                Ok(ResponseBody::Ack)
            }
            _ => Err(ErrorBody::new(
                ErrorCode::Unsupported,
                "only shutdown is supported",
            )),
        }
    }

    fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
}

#[cfg(windows)]
struct AgentMutexGuard(isize);

#[cfg(windows)]
impl Drop for AgentMutexGuard {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as _);
        }
    }
}

#[cfg(windows)]
fn hold_agent_mutex(root: &Path) -> AgentMutexGuard {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    root.to_string_lossy().to_lowercase().hash(&mut hasher);
    let name: Vec<u16> = format!("Local\\TeleFS-Agent-{:016x}", hasher.finish())
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    assert!(!mutex.is_null(), "test agent mutex should be created");
    assert_ne!(
        unsafe { GetLastError() },
        ERROR_ALREADY_EXISTS,
        "the test data directory must not already be locked"
    );
    AgentMutexGuard(mutex as isize)
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uninstall_shutdown_uses_environment_data_dir_and_waits_for_agent_exit() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("agent-data");
    std::fs::create_dir(&data_dir).unwrap();
    let agent_mutex = hold_agent_mutex(&data_dir);
    let pipe_name = format!(r"\\.\pipe\telefs-uninstall-test-{}", std::process::id());
    let mut listener = PipeListener::bind(&pipe_name).unwrap();
    let requested = Arc::new(AtomicBool::new(false));
    let handler = Arc::new(ShutdownOnly {
        requested: requested.clone(),
        events: broadcast::channel(4).0,
    });
    let server = tokio::spawn(async move {
        let connection = listener.accept().await.unwrap();
        serve_connection(connection, handler).await;
    });

    let agent = env!("CARGO_BIN_EXE_telefs-agent");
    let mut child = Command::new(agent)
        .args(["--shutdown", "--pipe-name", &pipe_name])
        .env("TELEFS_DATA_DIR", data_dir.as_os_str())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if requested.load(Ordering::SeqCst) {
                return;
            }
            if let Some(status) = child.try_wait().unwrap() {
                panic!("shutdown command exited before requesting shutdown: {status}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("shutdown command should request graceful agent shutdown");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "the shutdown command must wait for the agent to exit"
    );

    drop(agent_mutex);
    let status = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("shutdown command should finish after the agent exits");
    assert!(status.success(), "shutdown command failed with {status}");
    server.await.unwrap();
}

/// Regression (found on a real PC): `FileOpen` does not clear the NSIS error flag and the flag
/// was still set by `ReadRegStr` of the missing autostart value. `IfErrors` then jumped over the
/// `FileClose`, the installer kept `ui-settings.json` open and the update failed with "could not
/// save the language and startup preference". Every reader must clear the flag before opening.
#[test]
fn installer_readers_clear_the_error_flag_before_opening_the_settings_file() {
    let installer = include_str!("../../../distribution/installer.nsi");
    for name in ["ReadLanguagePreference", "ReadStartupPreference"] {
        let body = installer
            .split_once(&format!("Function {name}\n"))
            .or_else(|| installer.split_once(&format!("Function {name}\r\n")))
            .unwrap_or_else(|| panic!("{name} is missing"))
            .1
            .split_once("FunctionEnd")
            .unwrap()
            .0;
        let lines: Vec<&str> = body.lines().map(str::trim).collect();
        let open = lines
            .iter()
            .position(|l| l.starts_with("FileOpen"))
            .unwrap_or_else(|| panic!("{name} never opens the file"));
        assert_eq!(
            lines[open - 1],
            "ClearErrors",
            "{name} must clear the error flag right before FileOpen, or IfErrors leaks the handle"
        );
    }
}

#[test]
fn installer_and_app_executable_use_the_telefs_logo() {
    let installer = include_str!("../../../distribution/installer.nsi");
    assert!(installer.contains(r#"!define MUI_ICON "${__FILEDIR__}\icons\telefs.ico""#));
    assert!(installer.contains(r#"!define MUI_UNICON "${__FILEDIR__}\icons\telefs.ico""#));
    let build = include_str!("../../ui/build.rs");
    assert!(build.contains("embed_resource::compile(\"telefs.rc\""));
    let resource = include_str!("../../ui/telefs.rc");
    assert!(resource.contains(r#"ICON "../../distribution/icons/telefs.ico""#));
    let ico = include_bytes!("../../../distribution/icons/telefs.ico");
    assert_eq!(&ico[..4], &[0, 0, 1, 0], "a Windows .ico file");
    assert!(
        u16::from_le_bytes([ico[4], ico[5]]) >= 5,
        "several icon sizes"
    );
}

#[test]
fn icon_generator_reads_the_logo_from_the_svg_instead_of_copying_its_shapes() {
    let generator = include_str!("../../../distribution/make-icons.py");
    assert!(generator.contains("ET.parse(SVG)"));
    assert!(generator.contains("unsupported SVG element"));
    for copied in ["(41, 64)", "(85, 46)", "0x2A, 0xAB, 0xEE", "rotate(45"] {
        assert!(
            !generator.contains(copied),
            "the generator must not keep its own copy of the logo: {copied}"
        );
    }
}

#[test]
fn icon_generator_rejects_svg_features_it_cannot_draw() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let script = format!("{root}/distribution/make-icons.py");
    let dir = std::env::temp_dir().join(format!("telefs-icons-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let validate = |name: &str, svg: &str| {
        let path = dir.join(name);
        std::fs::write(&path, svg).unwrap();
        let out = std::process::Command::new("python")
            .arg(&script)
            .arg("--validate")
            .arg(&path)
            .output()
            .expect("python runs the icon generator");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let real = std::fs::read_to_string(format!("{root}/distribution/icons/telefs.svg")).unwrap();
    assert_eq!(validate("real.svg", &real), (true, String::new()));
    let moved = real.replacen(
        r##"<g fill="#FFFFFF">"##,
        r##"<g fill="#FFFFFF" transform="translate(10 0)">"##,
        1,
    );
    assert_ne!(moved, real);
    let (ok, err) = validate("moved.svg", &moved);
    assert!(!ok, "a group transform must stop the generator");
    assert!(
        err.contains("unsupported attribute on <g>: transform"),
        "{err}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn security_scan_fixes_stay_in_place() {
    let rust_ci = include_str!("../../../.github/workflows/rust.yml").replace('\r', "");
    assert!(
        rust_ci.contains("permissions:\n  contents: read"),
        "the Rust workflow token is read-only"
    );
    let codeql = include_str!("../../../.github/workflows/codeql.yml");
    assert!(codeql.contains("config-file: ./.github/codeql/codeql-config.yml"));
    let config = include_str!("../../../.github/codeql/codeql-config.yml");
    assert!(config.contains("\"**/tests/**\"") && config.contains("\"**/tests.rs\""));
    for source in [
        include_str!("../../core/src/crypto.rs"),
        include_str!("../src/drive.rs"),
        include_str!("../../ui/src/forms.rs"),
    ] {
        assert!(
            !source.contains("mod tests {"),
            "test passwords live in a tests.rs file, outside production sources"
        );
    }
    let lock = include_str!("../../../Cargo.lock").replace('\r', "");
    let version = |name: &str| -> Vec<u32> {
        let at = lock
            .find(&format!("name = \"{name}\"\nversion = \""))
            .expect(name);
        let rest = &lock[at + name.len() + 21..];
        rest[..rest.find('"').unwrap()]
            .split('.')
            .map(|part| part.split('+').next().unwrap().parse().unwrap())
            .collect()
    };
    assert!(version("time") >= vec![0, 3, 47], "time RUSTSEC fix");
    assert!(version("serde_with") >= vec![3, 21, 0], "serde_with fix");
}

#[test]
fn installer_finish_page_opens_telefs() {
    let installer = include_str!("../../../distribution/installer.nsi").replace('\r', "");
    assert!(installer.contains(
        "!define MUI_FINISHPAGE_RUN \"$INSTDIR\\telefs.exe\"\n!define MUI_FINISHPAGE_RUN_TEXT \"$(FINISH_RUN)\"\n!insertmacro MUI_PAGE_FINISH"
    ));
    assert!(installer.contains("LangString FINISH_RUN ${LANG_ENGLISH} \"Open TeleFS\""));
    assert!(installer.contains("LangString FINISH_RUN ${LANG_PORTUGUESEBR} \"Abrir o TeleFS\""));
    assert!(
        !installer.contains("MUI_FINISHPAGE_RUN_NOTCHECKED"),
        "opening TeleFS is checked by default"
    );
}

#[test]
fn installer_finish_page_offers_a_desktop_icon() {
    let installer = include_str!("../../../distribution/installer.nsi").replace('\r', "");
    for expected in [
        "!define MUI_FINISHPAGE_SHOWREADME \"\"\n",
        "!define MUI_FINISHPAGE_SHOWREADME_TEXT \"$(FINISH_DESKTOP)\"\n",
        "!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcut\n",
        "LangString FINISH_DESKTOP ${LANG_ENGLISH} \"Add a desktop icon\"",
        "LangString FINISH_DESKTOP ${LANG_PORTUGUESEBR} \"Adicionar ícone na área de trabalho\"",
        "Function CreateDesktopShortcut\n  SetShellVarContext current\n  CreateShortCut \"$DESKTOP\\TeleFS.lnk\" \"$INSTDIR\\telefs.exe\"\nFunctionEnd",
        // a silent install has no finish page
        "Section -SilentDesktopShortcut\n  ${If} ${Silent}\n    Call CreateDesktopShortcut\n  ${EndIf}\nSectionEnd",
    ] {
        assert!(installer.contains(expected), "missing: {expected}");
    }
    assert!(
        !installer.contains("SecDesktop"),
        "asked once, on the finish page"
    );
}

#[test]
fn installer_has_the_usual_installer_features() {
    let installer = include_str!("../../../distribution/installer.nsi").replace('\r', "");
    for expected in [
        // license page, branding and file properties
        "!insertmacro MUI_PAGE_LICENSE \"${__FILEDIR__}\\..\\LICENSE\"",
        "BrandingText \"TeleFS ${VERSION}\"",
        "VIProductVersion \"${VERSION}.0\"",
        "VIAddVersionKey /LANG=${LANG_ENGLISH} \"ProductName\" \"TeleFS\"",
        "VIAddVersionKey /LANG=${LANG_ENGLISH} \"FileVersion\" \"${VERSION}\"",
        "VIAddVersionKey /LANG=${LANG_ENGLISH} \"LegalCopyright\" \"Copyright (c) 2026 GabrielM\"",
        // shortcuts
        "CreateShortCut \"$SMPROGRAMS\\TeleFS.lnk\" \"$INSTDIR\\telefs.exe\"",
        "CreateShortCut \"$DESKTOP\\TeleFS.lnk\" \"$INSTDIR\\telefs.exe\"",
        "Delete \"$SMPROGRAMS\\TeleFS.lnk\"",
        "Delete \"$DESKTOP\\TeleFS.lnk\"",
        // Installed apps entry
        "\"DisplayIcon\" '\"$INSTDIR\\telefs.exe\",0'",
        "\"Publisher\" \"GabrielM\"",
        "\"URLInfoAbout\" \"https://github.com/bielxdh3/Rust-TeleFS\"",
        "\"EstimatedSize\" $0",
        "\"NoModify\" 1",
        "\"NoRepair\" 1",
    ] {
        assert!(installer.contains(expected), "missing: {expected}");
    }
}

#[test]
fn installer_version_info_comes_after_the_languages_it_names() {
    // makensis only knows ${LANG_ENGLISH} after MUI_LANGUAGE "English"; earlier it aborts the build.
    let installer = include_str!("../../../distribution/installer.nsi");
    let english = installer
        .find("!insertmacro MUI_LANGUAGE \"English\"")
        .expect("English is loaded");
    for (at, _) in installer.match_indices("${LANG_") {
        assert!(
            at > english,
            "a language constant is used before MUI_LANGUAGE"
        );
    }
}

#[test]
fn release_build_embeds_the_project_telegram_credentials() {
    let workflow =
        include_str!("../../../.github/workflows/release-artifacts.yml").replace('\r', "");
    assert!(workflow.contains("TELEFS_API_ID: ${{ secrets.TELEFS_API_ID }}"));
    assert!(workflow.contains("TELEFS_API_HASH: ${{ secrets.TELEFS_API_HASH }}"));
    let agent = include_str!("../src/main.rs");
    assert!(agent.contains("ApiCreds::resolve(&*secrets)"));
}

#[test]
fn installers_are_built_only_on_request_or_for_a_tag() {
    let workflow =
        include_str!("../../../.github/workflows/release-artifacts.yml").replace('\r', "");
    let triggers = workflow.split("permissions:").next().unwrap();
    assert!(triggers.contains("workflow_dispatch:"));
    assert!(triggers.contains("tags: [\"v*\"]"));
    assert!(!triggers.contains("pull_request"));
    assert!(!triggers.contains("branches:"));
}

#[test]
fn the_desktop_app_reports_start_failures_instead_of_closing_silently() {
    let main = include_str!("../../ui/src/main.rs");
    // Panics and start errors both go through `fail`, which reports unless it restarts on OpenGL.
    assert!(main.contains("std::panic::set_hook(Box::new(move |info| fail(&info.to_string())));"));
    assert!(main.contains("fail(&error.to_string());"));
    assert!(main.contains("telefs_ui::crash::report(error);"));
    assert!(
        !main.contains("between 8 and 256 MB"),
        "the limit text follows the 1024 MB maximum"
    );
}

#[test]
fn the_desktop_app_falls_back_to_opengl_when_the_gpu_path_fails() {
    let main = include_str!("../../ui/src/main.rs");
    let cargo = include_str!("../../ui/Cargo.toml");
    assert!(
        cargo.contains(r#""wgpu", "glow""#),
        "both renderers are built in"
    );
    assert!(main.contains("options.renderer = eframe::Renderer::Glow;"));
    assert!(main.contains("telefs_ui::crash::should_fall_back_to_opengl("));
    assert!(main.contains("telefs_ui::crash::restart_with_opengl()"));
}

#[test]
fn start_with_windows_opens_hidden_in_the_tray() {
    let main = include_str!("../../ui/src/main.rs");
    let platform = include_str!("../../ui/src/platform.rs");
    assert!(platform.contains("crate::startup::background_command(&exe)"));
    assert!(main.contains("arg == telefs_ui::startup::BACKGROUND_ARG"));
    assert!(main.contains("options.viewport = options.viewport.with_visible(!background);"));
    assert!(main.contains("telefs_ui::platform::refresh_autostart_command();"));
    // `--background` is a normal start, so it keeps the start-failure report.
    assert!(main.contains(r#"arg == "--shutdown""#));
    assert!(main.contains(r#"arg == "--set-installer-preferences""#));
    assert!(main.contains(r#"arg == "--get-effective-write-buffer-mb""#));
}

/// The portable ZIP keeps its data next to the exe (it carries the `portable` marker); the
/// installer never gets the marker, so an installed copy keeps using %APPDATA%\TeleFS.
#[test]
fn only_the_portable_zip_carries_the_portable_marker() {
    let package = include_str!("../../../distribution/package-release.ps1");
    let installer = include_str!("../../../distribution/installer.nsi");
    let readme = include_str!("../../../distribution/README.txt");

    let makensis = package
        .find("makensis.exe")
        .expect("the installer is built");
    let marker = package
        .find("'portable'")
        .expect("the package script writes the portable marker");
    assert!(
        marker > makensis,
        "the marker must be created after the installer is built from the payload"
    );
    assert!(
        package.contains("Compress-Archive -Path (Join-Path $portableDir '*')"),
        "the ZIP is made from the folder that has the marker"
    );
    assert!(
        !package.contains("Compress-Archive -Path (Join-Path $payload '*')"),
        "the ZIP must not be made from the installer payload"
    );
    assert!(
        !installer.contains("portable"),
        "the installer must not know the marker"
    );
    assert!(readme.contains("TeleFS-data"));
}

#[test]
fn installer_offers_drives_to_administrator_programs_as_an_opt_in_choice() {
    let installer = include_str!("../../../distribution/installer.nsi");
    // Off unless the person ticks it, with what it costs said in both languages before it is done.
    assert!(installer.contains("Section /o \"$(SEC_ADMIN_APPS)\" SecAdminApps"));
    for language in ["ENGLISH", "PORTUGUESEBR"] {
        assert!(installer.contains(&format!("LangString SEC_ADMIN_APPS ${{LANG_{language}}}")));
        assert!(installer.contains(&format!(
            "LangString MSG_ADMIN_APPS_WARNING ${{LANG_{language}}}"
        )));
    }
    assert!(
        installer.contains("MessageBox MB_ICONEXCLAMATION|MB_YESNO \"$(MSG_ADMIN_APPS_WARNING)\"")
    );
    // The WinFsp value lives in the 32-bit view and only an administrator may write it.
    assert!(installer.contains(
        "add HKLM\\SOFTWARE\\WinFsp /v MountUseMountmgrFromFSD /t REG_DWORD /d 1 /f /reg:32"
    ));
    assert!(installer.contains("ExecShellWait \"runas\" \"$SYSDIR\\reg.exe\""));
    // Only what TeleFS set is taken away again.
    assert!(installer.contains("MountManagerSetByTeleFS"));
}

#[test]
fn the_installer_can_always_turn_the_administrator_drives_option_back_off() {
    let installer = include_str!("../../../distribution/installer.nsi").replace('\r', "");
    // The value from before is remembered, so turning the option off puts it back.
    assert!(installer.contains(
        "WriteRegDWORD HKCU \"Software\\TeleFS\\Installer\" \"MountManagerPrevious\" $2"
    ));
    assert!(installer.contains("/v MountUseMountmgrFromFSD /t REG_DWORD /d $2 /f /reg:32"));
    // The mark that TeleFS turned it on is forgotten only after reading that it is really off.
    let restore = installer
        .split("Function ${un}RestoreMountManagerValue")
        .nth(1)
        .and_then(|rest| rest.split("FunctionEnd").next())
        .expect("one restore routine for setup and uninstall");
    let delete = restore.find("reg.exe\" \"delete ").expect("removes it");
    let check = restore[delete..]
        .find("StrCmp $0 1 restore_failed")
        .expect("reads the value again after removing it");
    let forget = restore
        .find("DeleteRegValue HKCU \"Software\\TeleFS\\Installer\" \"MountManagerSetByTeleFS\"")
        .expect("forgets the mark");
    assert!(forget > delete + check);
    assert!(restore.contains("MessageBox MB_ICONEXCLAMATION|MB_OK \"$(MSG_ADMIN_APPS_STILL_ON)\""));
    for language in ["ENGLISH", "PORTUGUESEBR"] {
        assert!(installer.contains(&format!(
            "LangString MSG_ADMIN_APPS_STILL_ON ${{LANG_{language}}}"
        )));
    }
    // Setup and uninstall both use it, and uninstall keeps the mark if it could not restore.
    assert!(installer.contains("Call RestoreMountManagerValue"));
    let uninstall = installer.split("Section \"Uninstall\"").nth(1).unwrap();
    assert!(uninstall.contains("Call un.RestoreMountManagerValue"));
    assert!(!uninstall.contains("DeleteRegKey HKCU \"Software\\TeleFS\\Installer\""));
    assert!(uninstall.contains("DeleteRegKey /ifempty HKCU \"Software\\TeleFS\\Installer\""));
}
