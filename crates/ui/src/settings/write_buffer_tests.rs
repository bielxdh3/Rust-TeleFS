use super::*;

fn file(name: &str) -> PrefsFile {
    let dir = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("ui-write-buffer-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    PrefsFile::new(dir.join("ui-settings.json"))
}

#[test]
fn the_ram_buffer_never_goes_above_the_cap_of_the_pc() {
    let prefs = UiPrefs {
        write_buffer_mb: 4096,
        ..UiPrefs::default()
    };
    assert_eq!(prefs.sanitized_with_cap(819).write_buffer_mb, 819);
}

#[test]
fn the_old_default_moves_up_once_and_a_choice_made_afterwards_stays() {
    let f = file("migration");
    std::fs::write(
        f.path(),
        br#"{"write_mode":"save_ssd","write_buffer_mb":256}"#,
    )
    .unwrap();
    let loaded = f.load_for(16384);
    assert_eq!(loaded.write_buffer_mb, 1024, "256 was the old default");
    // the user now picks 256 on purpose and saves
    f.save(&UiPrefs {
        write_buffer_mb: 256,
        ..loaded
    })
    .unwrap();
    assert_eq!(f.load_for(16384).write_buffer_mb, 256);
}

#[test]
fn a_value_chosen_before_stays_and_a_small_pc_gets_its_cap() {
    let f = file("kept");
    std::fs::write(f.path(), br#"{"write_buffer_mb":512}"#).unwrap();
    assert_eq!(f.load_for(16384).write_buffer_mb, 512);
    let small = file("small");
    assert_eq!(
        small.load_for(4096).write_buffer_mb,
        819,
        "first run on a 4 GB PC"
    );
}

#[test]
fn the_choices_end_at_the_cap_of_the_pc() {
    let small = write_buffer_choices(819);
    assert_eq!(small.last(), Some(&819));
    assert!(small.iter().all(|mb| *mb <= 819));
    assert!(small.contains(&512));

    let big = write_buffer_choices(4096);
    assert_eq!(big.last(), Some(&4096));
    assert!(big.contains(&1024) && big.contains(&2048));

    let mid = write_buffer_choices(3276);
    assert_eq!(
        mid.last(),
        Some(&3276),
        "the cap is offered as the top choice"
    );
    assert!(mid.windows(2).all(|w| w[0] < w[1]), "sorted, no duplicates");
}

/// Regression: a settings file that could not be read just then was taken for missing, and the
/// next save put the backup's or the first-run settings over it. A folder in a file's place
/// stands for a file that cannot be read.
#[test]
fn a_failed_read_of_the_settings_is_an_error_not_other_settings() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("ui-settings.json");
    let backup = dir.path().join("ui-settings.json.bak");
    let f = PrefsFile::new(&main);
    std::fs::create_dir(&main).unwrap();
    assert!(f.try_load_for(16384).is_err());
    std::fs::write(&backup, br#"{"write_mode":"save_ssd"}"#).unwrap();
    assert!(f.try_load_for(16384).is_err());

    // a damaged file with a backup that cannot be read is no better
    std::fs::remove_dir(&main).unwrap();
    std::fs::write(&main, b"{").unwrap();
    std::fs::remove_file(&backup).unwrap();
    std::fs::create_dir(&backup).unwrap();
    assert!(f.try_load_for(16384).is_err());
}
