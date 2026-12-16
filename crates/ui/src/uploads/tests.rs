use super::*;
use crate::i18n::Lang;
use crate::model::{Action, Connection, Model};
use crate::settings::UiPrefs;
use egui::{accesskit::Role, vec2};
use egui_kittest::{Harness, kittest::Queryable as _};
use telefs_ipc::protocol::{UploadFileProgress, UploadFileState, UploadThroughputSample};

fn file(state: UploadFileState) -> UploadFileProgress {
    UploadFileProgress {
        node: 7,
        path: "/notes.txt".into(),
        name: "notes.txt".into(),
        size: 1_000,
        part_size_bytes: 256,
        total_parts: 4,
        confirmed_parts: 1,
        in_flight_parts: 1,
        started_at_ms: Some(0),
        finished_at_ms: None,
        bytes_sent: 375,
        state,
        retries: 0,
    }
}

fn sample_state() -> UploadsState {
    let mut state = UploadsState::default();
    state
        .files
        .insert(("d1".into(), 7), file(UploadFileState::Sending));
    state.selected = Some(("d1".into(), 7));
    state.current_speed_bytes_per_sec = 1_572_864;
    state.confirmed_today = 4;
    state.history.push(
        UploadThroughputSample {
            sampled_at_ms: 120_000,
            bytes_per_sec: 1_572_864,
        },
        120_000,
    );
    state
}

fn harness(width: f32) -> Harness<'static, UploadsState> {
    let state = sample_state();
    let mut harness = Harness::builder()
        .with_size(vec2(width, 1_000.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui_state(
            |ui, state: &mut UploadsState| {
                let _ = render(ui, state, &[], 120_000);
            },
            state,
        );
    harness.run_steps(10);
    harness
}

#[test]
fn uploads_page_shows_three_summary_cards_and_both_panels_without_overflow() {
    for width in [860.0, 1_280.0] {
        let harness = harness(width);
        for label in [
            "Uploads",
            "Overall progress",
            "Upload speed",
            "Activity",
            "File details",
            "Received from Windows",
            "Split into 4 parts of",
            "Sending to Telegram",
            "Confirmed in Telegram",
        ] {
            let rect = harness.get_by_label_contains(label).rect();
            assert!(
                rect.left() >= 0.0 && rect.right() <= width,
                "{width}: {label}: {rect:?}"
            );
        }
        let filenames: Vec<_> = harness.query_all_by_label("notes.txt").collect();
        assert_eq!(filenames.len(), 2, "the file name appears in both panels");
        for filename in filenames {
            let rect = filename.rect();
            assert!(
                rect.left() >= 0.0 && rect.right() <= width,
                "{width}: {rect:?}"
            );
        }
        harness.get_by_role_and_label(Role::Button, "Cancel upload");
    }
}

#[test]
fn state_labels_and_icons_distinguish_each_upload_outcome() {
    let states = [
        UploadFileState::Queued,
        UploadFileState::Sending,
        UploadFileState::Confirmed,
        UploadFileState::Failed,
        UploadFileState::Cancelled,
    ];
    let labels: Vec<_> = states.iter().map(|state| state_label(*state)).collect();
    let icons: Vec<_> = states.iter().map(|state| state_icon(*state)).collect();
    assert_eq!(
        labels,
        [
            "Queued",
            "Sending",
            "Confirmed",
            "Failed",
            "Cancelled by you"
        ]
    );
    assert!(icons.windows(2).all(|pair| pair[0] != pair[1]));
}

#[test]
fn upload_labels_follow_the_selected_language() {
    crate::i18n::set_lang(Lang::PtBr);
    assert_eq!(state_label(UploadFileState::Sending), "Enviando");
    assert_eq!(
        state_label(UploadFileState::Cancelled),
        "Cancelado por você"
    );
    crate::i18n::set_lang(Lang::EnUs);
    assert_eq!(state_label(UploadFileState::Sending), "Sending");
}

#[test]
fn finished_and_cancelled_uploads_stay_in_the_session_list() {
    let mut state = UploadsState::default();
    state
        .files
        .insert(("d1".into(), 7), file(UploadFileState::Confirmed));
    state
        .files
        .insert(("d1".into(), 8), file(UploadFileState::Cancelled));

    state.update(Vec::new(), 180_000);

    assert_eq!(state.files.len(), 2);
    assert_eq!(
        state.files[&(String::from("d1"), 7)].state,
        UploadFileState::Confirmed
    );
    assert_eq!(
        state.files[&(String::from("d1"), 8)].state,
        UploadFileState::Cancelled
    );
}

#[test]
fn parts_grid_counts_confirmed_sending_and_queued_parts() {
    let states = part_states(5, 2, 1);
    assert_eq!(
        states,
        [
            PartState::Confirmed,
            PartState::Confirmed,
            PartState::Sending,
            PartState::Queued,
            PartState::Queued,
        ]
    );
}

#[test]
fn speed_and_eta_use_compact_values() {
    assert_eq!(format_speed(1_572_864), "1.50 MB/s");
    assert_eq!(format_eta(Some(220)), "3 min 40 s");
    assert_eq!(format_eta(None), "Unknown");
}

#[test]
fn throughput_history_keeps_only_five_minutes() {
    let mut history = SpeedHistory::default();
    for sampled_at_ms in [0, 1_000, 299_999, 300_000, 300_001] {
        history.push(
            UploadThroughputSample {
                sampled_at_ms,
                bytes_per_sec: sampled_at_ms as u64,
            },
            300_001,
        );
    }
    assert_eq!(
        history
            .samples()
            .iter()
            .map(|sample| sample.sampled_at_ms)
            .collect::<Vec<_>>(),
        [1_000, 299_999, 300_000, 300_001]
    );
}

#[test]
fn cancel_upload_action_sends_the_ipc_cancel_request_for_the_selected_file() {
    let now = std::time::Instant::now();
    let mut model = Model::new(UiPrefs::default(), Default::default(), now, 120);
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
    model
        .uploads
        .files
        .insert(("d1".into(), 7), file(UploadFileState::Sending));

    model.act(Action::CancelUpload {
        drive: "d1".into(),
        node: 7,
        path: "/notes.txt".into(),
    });

    assert!(model.take_requests().iter().any(|(_, request)| matches!(
        request,
        telefs_ipc::protocol::RequestBody::CancelUpload { drive, path }
            if drive == "d1" && path == "/notes.txt"
    )));
}

#[test]
fn a_drive_transfer_card_opens_uploads_filtered_to_that_drive() {
    let now = std::time::Instant::now();
    let mut model = Model::new(UiPrefs::default(), Default::default(), now, 120);
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);

    model.act(Action::OpenUploads("d1".into()));

    assert_eq!(model.page, crate::model::Page::Uploads);
    assert_eq!(model.uploads.drive_filter.as_deref(), Some("d1"));
    assert!(model.take_requests().iter().any(|(_, request)| matches!(
        request,
        telefs_ipc::protocol::RequestBody::UploadProgress { drive: None }
    )));
}

#[test]
fn hidden_window_does_not_poll_upload_progress() {
    let now = std::time::Instant::now();
    let mut model = Model::new(UiPrefs::default(), Default::default(), now, 120);
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
    model.page = crate::model::Page::Uploads;
    model.set_window_visible(false);

    model.tick(now + std::time::Duration::from_secs(5), 125);

    assert!(!model.take_requests().iter().any(|(_, request)| matches!(
        request,
        telefs_ipc::protocol::RequestBody::UploadProgress { .. }
    )));
}
