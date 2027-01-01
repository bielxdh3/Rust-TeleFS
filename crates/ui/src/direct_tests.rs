//! Direct upload as the person sees it: the drive option, the Uploads row, and the question before
//! anything interrupts a running copy. Driven through the whole window.

use crate::backend::{Incoming, ReplyError};
use crate::i18n::Lang;
use crate::model::{
    Action, Connection, Dialog, Effect, Model, Page, TrayCommand, localized_message,
};
use crate::view::{ViewCache, render};
use egui::{accesskit::Role, vec2};
use egui_kittest::{Harness, kittest::Queryable as _};
use telefs_ipc::protocol::*;

const NOW_MS: i64 = 1_800_000_000_000;
const WARNING_EN: &str =
    "The copy goes at the speed of your internet, and the Windows window stays open until the end.";
const WARNING_PT: &str =
    "A cópia anda na velocidade da sua internet e a janela do Windows fica aberta até o fim.";
const RUNNING_EN: &str = "A direct copy is running; it will be interrupted.";
const RUNNING_PT: &str = "Há uma cópia direta em andamento; ela será interrompida.";

struct Ui {
    model: Model,
    cache: ViewCache,
}

fn drive(id: &str, state: DriveState, direct_upload: bool) -> DriveInfo {
    DriveInfo {
        id: id.into(),
        name: format!("Drive {id}"),
        state,
        options: DriveOptions {
            mount_point: "X:".into(),
            label: "TeleFS".into(),
            cache_limit: 10_000_000_000,
            read_cache: true,
            cache_unlimited: false,
            cache_retention: Default::default(),
            cache_dir: None,
            auto_mount: true,
            size_bytes: DEFAULT_DRIVE_SIZE_BYTES,
            preview_limit: DEFAULT_PREVIEW_BYTES,
            write_buffer_mb: None,
            remember_password: false,
            direct_upload,
        },
        encrypted: false,
        snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
        snapshot_daily_at: None,
        last_snapshot_at_ms: None,
        mounted_at: (state == DriveState::Mounted).then(|| "X:".into()),
        last_error: None,
        partly_unmounted: false,
        lost: Default::default(),
        sync_setting_damaged: false,
        password_hint: None,
    }
}

fn ui(lang: Lang) -> Ui {
    let now = std::time::Instant::now();
    let mut model = Model::new(
        crate::settings::UiPrefs::default(),
        Default::default(),
        now,
        NOW_MS / 1_000,
    );
    model.connection = Connection::Online;
    model.auth = Some(AuthInfo::LoggedIn);
    model.prefs.lang = Some(lang);
    model.drives = vec![
        drive("a", DriveState::Mounted, false),
        drive("b", DriveState::Mounted, false),
    ];
    Ui {
        model,
        cache: ViewCache::default(),
    }
}

/// `copies` direct copies running on drive "a".
fn copying(mut ui: Ui, copies: u64) -> Ui {
    ui.model.transfers.insert(
        "a".into(),
        TransferInfo {
            direct_copies: copies,
            ..Default::default()
        },
    );
    ui
}

fn window(state: Ui) -> Harness<'static, Ui> {
    let mut harness = Harness::builder()
        .with_size(vec2(1_280.0, 1_400.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui_state(
            |ui, state: &mut Ui| {
                for action in render(ui, &mut state.model, &mut state.cache) {
                    state.model.act(action);
                }
            },
            state,
        );
    harness.run_steps(10);
    harness
}

fn sent(harness: &mut Harness<'static, Ui>) -> Vec<RequestBody> {
    let requests = harness.state_mut().model.take_requests();
    requests.into_iter().map(|(_, body)| body).collect()
}

fn click(harness: &mut Harness<'static, Ui>, role: Role, label: &str) {
    harness.get_by_role_and_label(role, label).click();
    harness.run_steps(6);
}

fn shows(harness: &Harness<'static, Ui>, words: &str) -> bool {
    harness.query_all_by_label_contains(words).next().is_some()
}

fn settings_of(lang: Lang, on: bool) -> Harness<'static, Ui> {
    let mut state = ui(lang);
    state.model.drives[0].options.direct_upload = on;
    state.model.act(Action::OpenDriveSettings("a".into()));
    let mut harness = window(state);
    let advanced = if lang == Lang::PtBr {
        "Avançado"
    } else {
        "Advanced"
    };
    harness.get_by_label(advanced).click();
    harness.run_steps(10);
    harness
}

fn direct_requests(requests: &[RequestBody]) -> Vec<&RequestBody> {
    requests
        .iter()
        .filter(|body| matches!(body, RequestBody::SetDirectUpload { .. }))
        .collect()
}

#[test]
fn the_option_is_off_and_its_warning_shows_only_when_the_person_turns_it_on() {
    for (lang, name, warning, save) in [
        (Lang::EnUs, "Direct upload", WARNING_EN, "Save settings"),
        (
            Lang::PtBr,
            "Envio direto",
            WARNING_PT,
            "Salvar configurações",
        ),
    ] {
        let mut harness = settings_of(lang, false);
        harness.get_by_role_and_label(Role::CheckBox, name);
        assert!(!shows(&harness, warning), "warned before the choice");
        click(&mut harness, Role::CheckBox, name);
        assert!(shows(&harness, warning));
        sent(&mut harness);
        click(&mut harness, Role::Button, save);
        assert_eq!(
            direct_requests(&sent(&mut harness)),
            [&RequestBody::SetDirectUpload {
                drive: "a".into(),
                on: true
            }]
        );
    }
}

#[test]
fn an_option_already_on_is_not_warned_again_and_can_be_turned_off() {
    let mut harness = settings_of(Lang::EnUs, true);
    assert!(!shows(&harness, WARNING_EN));
    sent(&mut harness);
    click(&mut harness, Role::Button, "Save settings");
    assert!(direct_requests(&sent(&mut harness)).is_empty(), "unchanged");

    let mut harness = settings_of(Lang::EnUs, true);
    click(&mut harness, Role::CheckBox, "Direct upload");
    sent(&mut harness);
    click(&mut harness, Role::Button, "Save settings");
    assert_eq!(
        direct_requests(&sent(&mut harness)),
        [&RequestBody::SetDirectUpload {
            drive: "a".into(),
            on: false
        }]
    );
}

#[test]
fn the_saved_option_stays_after_the_agent_accepts_both_requests() {
    let mut harness = settings_of(Lang::EnUs, false);
    click(&mut harness, Role::CheckBox, "Direct upload");
    sent(&mut harness);
    harness
        .get_by_role_and_label(Role::Button, "Save settings")
        .click();
    harness.run_steps(6);
    for (tag, _) in harness.state_mut().model.take_requests() {
        harness.state_mut().model.handle(Incoming::Reply {
            tag,
            result: Ok(ResponseBody::Ack),
        });
    }
    assert!(harness.state().model.drives[0].options.direct_upload);
}

fn row(direct: Option<DirectTransfer>) -> UploadFileProgress {
    UploadFileProgress {
        node: 7,
        publication_id: [1; 16],
        path: "/film.mkv".into(),
        name: "film.mkv".into(),
        size: 1_000,
        part_size_bytes: 256,
        total_parts: 4,
        confirmed_parts: 0,
        in_flight_parts: 0,
        started_at_ms: None,
        finished_at_ms: None,
        bytes_sent: 0,
        state: UploadFileState::Queued,
        retries: 0,
        error: None,
        direct,
    }
}

fn reply_rows(harness: &mut Harness<'static, Ui>, file: UploadFileProgress) {
    harness.state_mut().model.uploads.update(
        vec![DriveUploadProgress {
            drive: "a".into(),
            stats: TransferInfo::default(),
            files: vec![file],
            sample: UploadThroughputSample {
                sampled_at_ms: NOW_MS,
                bytes_per_sec: 0,
            },
            confirmed_today: 0,
            telegram_wait_secs: 0,
            omitted: Default::default(),
            transfer_since_ms: None,
            packs: Vec::new(),
        }],
        NOW_MS,
    );
    harness.run_steps(10);
}

fn uploads(lang: Lang, file: UploadFileProgress) -> Harness<'static, Ui> {
    let mut state = ui(lang);
    state.model.act(Action::Navigate(Page::Uploads));
    let mut harness = window(state);
    reply_rows(&mut harness, file);
    harness
}

fn waiting(wait: DirectWait, left: Option<u64>) -> Option<DirectTransfer> {
    Some(DirectTransfer {
        wait: Some(wait),
        wait_secs_left: left,
        resumed_bytes: 0,
    })
}

#[test]
fn a_direct_row_is_marked_in_words_and_loses_the_mark_when_it_leaves_direct_mode() {
    for (lang, mark) in [(Lang::EnUs, "Direct"), (Lang::PtBr, "Direto")] {
        let mut harness = uploads(lang, row(Some(DirectTransfer::default())));
        assert!(harness.query_all_by_label(mark).next().is_some(), "{mark}");
        reply_rows(&mut harness, row(None));
        assert!(harness.query_all_by_label(mark).next().is_none(), "{mark}");
        assert!(harness.query_by_label_contains(", Direct").is_none());
    }
}

#[test]
fn a_waiting_direct_row_says_why_and_how_long_until_it_gives_up() {
    for (lang, wait, words) in [
        (Lang::EnUs, DirectWait::Telegram, "Telegram asked to wait"),
        (Lang::EnUs, DirectWait::Network, "Waiting for the internet"),
        (
            Lang::EnUs,
            DirectWait::OtherCopies,
            "Waiting behind other copies",
        ),
        (
            Lang::PtBr,
            DirectWait::Telegram,
            "O Telegram pediu para esperar",
        ),
        (Lang::PtBr, DirectWait::Network, "Esperando a internet"),
        (
            Lang::PtBr,
            DirectWait::OtherCopies,
            "Esperando as outras cópias",
        ),
    ] {
        let harness = uploads(lang, row(waiting(wait, Some(250))));
        let gives_up = if lang == Lang::PtBr {
            "desiste em 4 min 10 s"
        } else {
            "gives up in 4 min 10 s"
        };
        assert!(shows(&harness, words), "{words}");
        assert!(shows(&harness, gives_up), "{words}: {gives_up}");
    }
    let mut paused = row(waiting(DirectWait::Paused, None));
    paused.state = UploadFileState::Paused;
    let harness = uploads(Lang::EnUs, paused);
    assert!(shows(&harness, "Paused"));
    assert!(!shows(&harness, "gives up"), "a pause has no limit");
}

#[test]
fn the_rows_spoken_name_says_direct_and_why_but_not_the_running_clock() {
    let name = "film.mkv, Direct, Waiting for the internet";
    let mut harness = uploads(Lang::EnUs, row(waiting(DirectWait::Network, Some(250))));
    harness.get_by_role_and_label(Role::Button, name);
    reply_rows(&mut harness, row(waiting(DirectWait::Network, Some(249))));
    harness.get_by_role_and_label(Role::Button, name);
}

#[test]
fn bytes_found_on_telegram_count_as_done() {
    let mut file = row(Some(DirectTransfer {
        wait: None,
        wait_secs_left: None,
        resumed_bytes: 500,
    }));
    file.state = UploadFileState::Sending;
    let harness = uploads(Lang::EnUs, file);
    assert!(shows(&harness, "50%"));
    let shown = &harness.state().model.uploads;
    assert_eq!(shown.totals(NOW_MS).sent_bytes, 500);
    assert_eq!(shown.current_speed_bytes_per_sec, 0);
}

#[test]
fn a_direct_row_pauses_and_resumes_like_any_other() {
    for (state, label, paused) in [
        (UploadFileState::Sending, "Pause upload", true),
        (UploadFileState::Paused, "Resume upload", false),
    ] {
        let mut file = row(Some(DirectTransfer::default()));
        file.state = state;
        let mut harness = uploads(Lang::EnUs, file);
        sent(&mut harness);
        click(&mut harness, Role::Button, label);
        assert!(sent(&mut harness).contains(&RequestBody::SetUploadPaused {
            drive: "a".into(),
            node: 7,
            path: "/film.mkv".into(),
            publication_id: [1; 16],
            paused,
        }));
    }
}

#[test]
fn cancelling_a_direct_copy_says_the_windows_copy_stops_too() {
    for (lang, button, words) in [
        (
            Lang::EnUs,
            "Cancel upload",
            "The copy in Windows stops too.",
        ),
        (
            Lang::PtBr,
            "Cancelar envio",
            "A cópia no Windows também para.",
        ),
    ] {
        let mut harness = uploads(lang, row(Some(DirectTransfer::default())));
        click(&mut harness, Role::Button, button);
        assert!(shows(&harness, words), "{words}");

        let mut harness = uploads(lang, row(None));
        click(&mut harness, Role::Button, button);
        assert!(!shows(&harness, words), "not a direct copy");
    }
}

#[test]
fn cancelling_everything_says_the_windows_copy_stops_too() {
    for (direct, expected) in [(Some(DirectTransfer::default()), true), (None, false)] {
        let mut harness = uploads(Lang::EnUs, row(direct));
        click(&mut harness, Role::Button, "Cancel all");
        assert_eq!(shows(&harness, "The copy in Windows stops too."), expected);
    }
}

#[test]
fn unmounting_a_drive_with_a_direct_copy_asks_first_and_once() {
    for (lang, words, confirm) in [
        (Lang::EnUs, RUNNING_EN, "Interrupt and unmount"),
        (Lang::PtBr, RUNNING_PT, "Interromper e desmontar"),
    ] {
        let mut harness = window(copying(ui(lang), 1));
        harness.state_mut().model.act(Action::Unmount("a".into()));
        harness.run_steps(6);
        assert!(sent(&mut harness).is_empty(), "unmounted without asking");
        assert!(shows(&harness, words));
        click(&mut harness, Role::Button, confirm);
        assert!(sent(&mut harness).contains(&RequestBody::Unmount { drive: "a".into() }));
        assert!(!shows(&harness, words), "asked twice");
    }
}

#[test]
fn unmounting_asks_nothing_when_that_drive_has_no_direct_copy() {
    for (copies, id) in [(0, "a"), (1, "b")] {
        let mut state = copying(ui(Lang::EnUs), copies);
        state.model.act(Action::Unmount(id.into()));
        let requests = state.model.take_requests();
        assert!(
            requests
                .iter()
                .any(|(_, body)| *body == RequestBody::Unmount { drive: id.into() })
        );
        assert_eq!(state.model.dialog, None);
    }
}

#[test]
fn unmounting_from_the_tray_brings_the_question_to_the_screen() {
    let mut state = copying(ui(Lang::EnUs), 1);
    state.model.act(Action::ConfirmCloseHint);
    state.model.take_effects();
    state
        .model
        .act(Action::Tray(TrayCommand::Unmount("a".into())));
    assert!(state.model.take_effects().contains(&Effect::ShowWindow));
    assert!(state.model.take_requests().is_empty());
}

#[test]
fn stopping_signing_out_and_restoring_say_a_direct_copy_will_be_interrupted() {
    let dialogs = [
        Dialog::StopAgent {
            pending_files: 0,
            pending_bytes: 0,
        },
        Dialog::Logout,
        Dialog::UnmountBeforeRestore {
            drive: "a".into(),
            name: "Drive a".into(),
            error: None,
        },
    ];
    for dialog in dialogs {
        for copies in [0, 1] {
            let mut state = copying(ui(Lang::EnUs), copies);
            state.model.dialog = Some(dialog.clone());
            let harness = window(state);
            assert_eq!(
                harness.query_all_by_label(RUNNING_EN).count(),
                copies as usize,
                "{dialog:?}"
            );
        }
    }
}

#[test]
fn installing_an_update_with_a_direct_copy_running_asks_first() {
    for copies in [0, 1] {
        let mut state = copying(ui(Lang::EnUs), copies);
        state.model.update_info = Some(UpdateInfo {
            current_version: "2.0.0".into(),
            available: Some(AvailableUpdate {
                version: "2.1.0".into(),
                release_notes: String::new(),
            }),
        });
        state.model.act(Action::PrepareUpdate("2.1.0".into()));
        for (tag, _) in state.model.take_requests() {
            state.model.handle(Incoming::Reply {
                tag,
                result: Ok::<_, ReplyError>(ResponseBody::UpdatePrepared {
                    version: "2.1.0".into(),
                    installer_path: "setup.exe".into(),
                }),
            });
        }
        let installer = Effect::OpenPath("setup.exe".into());
        let mut harness = window(state);
        let started = harness
            .state_mut()
            .model
            .take_effects()
            .contains(&installer);
        assert_eq!(started, copies == 0);
        assert_eq!(shows(&harness, RUNNING_EN), copies == 1);
        if copies == 1 {
            click(&mut harness, Role::Button, "Interrupt and install");
            assert!(
                harness
                    .state_mut()
                    .model
                    .take_effects()
                    .contains(&installer)
            );
        }
    }
}

#[test]
fn windows_shutting_down_is_not_held_up_for_a_direct_copy() {
    let state = copying(ui(Lang::EnUs), 1);
    assert_eq!(state.model.shutdown_block_reason(), None);
    assert_eq!(state.model.dialog, None);
}

#[test]
fn the_totals_add_up_the_direct_copies_of_every_drive() {
    let mut state = copying(ui(Lang::EnUs), 1);
    state.model.transfers.insert(
        "b".into(),
        TransferInfo {
            direct_copies: 2,
            ..Default::default()
        },
    );
    assert_eq!(state.model.total_transfers().direct_copies, 3);
}

#[test]
fn the_errors_of_a_direct_copy_are_said_in_both_languages() {
    crate::i18n::set_lang(Lang::EnUs);
    assert_eq!(localized_message("cancelled"), "Cancelled");
    crate::i18n::set_lang(Lang::PtBr);
    assert_eq!(localized_message("cancelled"), "Cancelado");
    assert_eq!(
        localized_message("the drive is read-only until the login is confirmed"),
        "O drive fica somente para leitura até o login ser confirmado"
    );
    assert_eq!(
        localized_message(
            "transient storage error: no progress for five minutes: try the copy again"
        ),
        "Cinco minutos sem avançar. Copie de novo."
    );
}

#[test]
fn the_notice_of_a_file_that_left_direct_mode_is_said_in_both_languages() {
    for (lang, words) in [
        (
            Lang::EnUs,
            "film.mkv was not written from start to end, so it is sent in the background instead of directly.",
        ),
        (
            Lang::PtBr,
            "film.mkv não foi gravado do começo ao fim, então é enviado em segundo plano em vez de direto.",
        ),
    ] {
        let mut state = ui(lang);
        crate::i18n::set_lang(lang);
        state.model.handle(Incoming::Event(Event::Notice {
            drive: Some("a".into()),
            message: format!("{DIRECT_LEFT}film.mkv"),
        }));
        let harness = window(state);
        assert!(shows(&harness, words), "{words}");
    }
}
