use super::*;
use egui::accesskit::Role;

const WARNING: &str = "Whoever can read the drive's channel will be able to read all its files, old and new. Nothing is uploaded again.";
const FOR_GOOD: &str = "A password cannot be set on this drive again.";
const PASSWORD_ACTIONS: [&str; 5] = [
    "Change password",
    "Remove password",
    "Password recovery",
    "Turn encryption off",
    "Turn encryption on",
];

fn vault(password_removed: bool) -> DriveInfo {
    DriveInfo {
        id: "v".into(),
        name: "Vault".into(),
        state: DriveState::Mounted,
        options: DriveOptions {
            mount_point: "V:".into(),
            label: "TeleFS".into(),
            cache_limit: crate::forms::GB,
            read_cache: true,
            cache_unlimited: false,
            cache_retention: Default::default(),
            cache_dir: None,
            auto_mount: false,
            size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
            preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
            write_buffer_mb: None,
            remember_password: false,
        },
        encrypted: true,
        snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
        snapshot_daily_at: None,
        last_snapshot_at_ms: None,
        mounted_at: Some("V:".into()),
        last_error: None,
        partly_unmounted: false,
        lost: Default::default(),
        sync_setting_damaged: false,
        password_hint: Some("the usual one".into()),
        password_removed,
    }
}

fn with_vault(password_removed: bool) -> TestUi {
    let mut state = logged_in_ui();
    state.model.drives.push(vault(password_removed));
    state
}

fn asking(lang: Lang, zoom: f32) -> TestUi {
    let mut state = with_vault(false);
    state.model.prefs.lang = Some(lang);
    state.model.prefs.zoom = zoom;
    state.model.act(Action::AskRemovePassword("v".into()));
    state
}

#[test]
fn an_encrypted_drive_offers_to_remove_its_password() {
    let harness = harness_for(with_vault(false), vec2(1_080.0, 900.0));
    harness.get_by_role_and_label(Role::Button, "Change password");
    harness.get_by_role_and_label(Role::Button, "Remove password");
    harness.get_by_role_and_label(Role::Button, "Turn encryption off");
}

#[test]
fn a_drive_without_its_password_shows_no_lock_and_no_password_action() {
    let harness = harness_for(with_vault(true), vec2(1_080.0, 900.0));
    harness.get_by_role_and_label(Role::Button, "Drive settings");
    for label in PASSWORD_ACTIONS.iter().chain(&["Encrypted"]) {
        assert_eq!(harness.query_all_by_label(label).count(), 0, "{label}");
    }

    let mut state = with_vault(true);
    state.model.page = Page::Settings;
    let harness = harness_for(state, vec2(1_080.0, 2_400.0));
    harness.get_by_role_and_label(Role::Button, "Configure cache");
    for label in ["Encrypted", "Not encrypted"] {
        assert_eq!(harness.query_all_by_label(label).count(), 0, "{label}");
    }
}

#[test]
fn drive_settings_do_not_offer_to_remember_a_removed_password() {
    for (password_removed, boxes) in [(false, 1), (true, 0)] {
        let mut state = with_vault(password_removed);
        state.model.act(Action::OpenDriveSettings("v".into()));
        let harness = harness_for(state, vec2(1_080.0, 1_200.0));
        harness.get_by_role_and_label(Role::Button, "Save settings");
        assert_eq!(
            harness
                .query_all_by_label("Remember the password on this PC")
                .count(),
            boxes
        );
    }
}

#[test]
fn the_removal_says_what_it_does_and_names_its_controls_in_both_languages() {
    for (lang, field, confirm, texts) in [
        (
            Lang::EnUs,
            "Current password",
            "Yes, remove the password",
            [WARNING, FOR_GOOD],
        ),
        (
            Lang::PtBr,
            "Senha atual",
            "Sim, remover a senha",
            [
                "Quem puder ler o canal do drive poderá ler todos os arquivos dele, antigos e novos. Nada é enviado novamente.",
                "Não será possível colocar senha neste drive de novo.",
            ],
        ),
    ] {
        let harness = harness_for(asking(lang, 1.0), vec2(1_080.0, 760.0));
        harness.get_by_role_and_label(Role::PasswordInput, field);
        harness.get_by_role_and_label(Role::Button, confirm);
        for text in texts {
            assert_eq!(harness.query_all_by_label(text).count(), 1, "{text}");
        }
    }
}

#[test]
fn the_removal_dialog_fits_at_two_hundred_percent() {
    let harness = harness_for(asking(Lang::PtBr, 2.0), vec2(1_280.0, 960.0));
    // bounds come in window pixels, which the zoom does not change
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1_280.0, 960.0));
    for (role, label) in [
        (Role::PasswordInput, "Senha atual"),
        (Role::Button, "Sim, remover a senha"),
    ] {
        let rect = harness.get_by_role_and_label(role, label).rect();
        assert!(screen.contains_rect(rect), "{label} is clipped: {rect:?}");
    }
}

#[test]
fn enter_in_the_password_field_does_not_remove_the_password() {
    let mut harness = harness_for(asking(Lang::EnUs, 1.0), vec2(1_080.0, 760.0));
    harness
        .get_by_role_and_label(Role::PasswordInput, "Current password")
        .click();
    harness.run_steps(2);
    harness.event(egui::Event::Text("the password".into()));
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(2);
    assert!(
        !harness
            .state()
            .actions
            .contains(&Action::SubmitRemovePassword)
    );

    harness
        .get_by_role_and_label(Role::Button, "Yes, remove the password")
        .click();
    harness.run_steps(2);
    assert!(
        harness
            .state()
            .actions
            .contains(&Action::SubmitRemovePassword)
    );
}

#[test]
fn removing_is_offered_only_while_the_drive_is_mounted() {
    let mut state = logged_in_ui();
    state.model.drives.push(DriveInfo {
        state: DriveState::Stopped,
        mounted_at: None,
        ..vault(false)
    });
    let harness = harness_for(state, vec2(1_080.0, 900.0));
    harness.get_by_role_and_label(Role::Button, "Change password");
    assert_eq!(harness.query_all_by_label("Remove password").count(), 0);
}

#[test]
fn a_removal_dialog_on_an_unmounted_drive_offers_to_mount_it() {
    for (lang, drive_state, label, action) in [
        (
            Lang::EnUs,
            DriveState::Stopped,
            "Mount the drive",
            Action::Mount("v".into()),
        ),
        (
            Lang::PtBr,
            DriveState::Stopped,
            "Montar o drive",
            Action::Mount("v".into()),
        ),
        (
            Lang::EnUs,
            DriveState::Locked,
            "Unlock the drive",
            Action::AskUnlock("v".into()),
        ),
    ] {
        let mut state = logged_in_ui();
        state.model.drives.push(DriveInfo {
            state: drive_state,
            mounted_at: None,
            ..vault(false)
        });
        state.model.prefs.lang = Some(lang);
        state.model.dialog = Some(Dialog::RemovePassword {
            drive: "v".into(),
            password: Default::default(),
            error: None,
        });
        let mut harness = harness_for(state, vec2(1_080.0, 760.0));
        harness.get_by_role_and_label(Role::Button, label).click();
        harness.run_steps(2);
        assert!(harness.state().actions.contains(&action), "{label}");
    }
}
