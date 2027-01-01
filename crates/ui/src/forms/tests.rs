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
    assert_eq!(f.label, "", "the label follows the drive's name");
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
            label: "Photos".into(),
            cache_limit: GB,
            read_cache: true,
            cache_unlimited: false,
            cache_retention: Default::default(),
            cache_dir: None,
            auto_mount: true,
            size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
            preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
            write_buffer_mb: None,
            remember_password: false,
            direct_upload: false,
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
fn a_long_name_is_cut_to_fit_the_explorer_label() {
    let mut f = valid();
    f.name = "ç".repeat(20);
    let r = f.to_request().unwrap();
    assert_eq!(r.options.label, "ç".repeat(16));
    let mut f = valid();
    f.label = "Mine".into();
    assert_eq!(f.to_request().unwrap().options.label, "Mine");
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

#[test]
fn choosing_an_empty_mount_folder_uses_that_folder_directly() {
    let temp = tempfile::tempdir().unwrap();
    let picked = temp.path().join("empty");
    std::fs::create_dir(&picked).unwrap();

    let result = prepare_picked_mount_folder(&picked, "Photos").unwrap();
    assert_eq!(result.path, picked);
    assert!(!result.create_on_submit);
}

#[test]
fn choosing_a_nonempty_mount_folder_suggests_an_unused_drive_folder_without_creating_it() {
    let temp = tempfile::tempdir().unwrap();
    let picked = temp.path().join("selected");
    std::fs::create_dir(&picked).unwrap();
    std::fs::write(picked.join("existing.txt"), b"keep").unwrap();
    std::fs::create_dir(picked.join("Photos")).unwrap();

    let first = prepare_picked_mount_folder(&picked, "Photos").unwrap();
    let second = prepare_picked_mount_folder(&picked, "Photos").unwrap();

    assert_eq!(first.path, picked.join("Photos-2"));
    assert_eq!(
        second.path, first.path,
        "a repeated pick must not reserve a suffix"
    );
    assert!(first.create_on_submit);
    assert!(
        !first.path.exists(),
        "the suggested mount folder stays uncreated"
    );
    assert_eq!(std::fs::read(picked.join("existing.txt")).unwrap(), b"keep");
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
fn a_drive_size_is_a_number_and_a_unit_from_1_gb_to_8_pb() {
    let size = |value, unit| DriveSize { value, unit }.bytes();
    assert_eq!(size(1, SizeUnit::Gb), Ok(1 << 30));
    assert_eq!(size(100, SizeUnit::Tb), Ok(100 << 40));
    assert_eq!(size(8, SizeUnit::Pb), Ok(8 << 50));
    for (value, unit) in [
        (0, SizeUnit::Gb),
        (9, SizeUnit::Pb),
        (8193, SizeUnit::Tb),
        (u64::MAX, SizeUnit::Pb),
    ] {
        assert!(size(value, unit).is_err(), "{value} {unit:?}");
    }
    for (bytes, value, unit) in [
        (100 << 40, 100, SizeUnit::Tb),
        (2 << 50, 2, SizeUnit::Pb),
        (1536 << 30, 1536, SizeUnit::Gb),
    ] {
        assert_eq!(DriveSize::from_bytes(bytes), DriveSize { value, unit });
    }
}

#[test]
fn a_new_drive_offers_100_tb_and_sends_the_typed_size() {
    let mut f = AddDriveForm::new(&['T']);
    f.name = "v".into();
    assert_eq!(f.to_request().unwrap().options.size_bytes, 100 << 40);
    f.size = DriveSize {
        value: 2,
        unit: SizeUnit::Pb,
    };
    assert_eq!(f.to_request().unwrap().options.size_bytes, 2 << 50);
    f.size.value = 9;
    assert!(f.to_request().is_err());
}
