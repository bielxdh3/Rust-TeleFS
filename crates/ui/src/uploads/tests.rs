use super::*;
use crate::backend::Incoming;
use crate::i18n::{Lang, set_lang};
use crate::model::{Action, Connection, Model, Page};
use crate::settings::UiPrefs;
use egui::{accesskit::Role, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT as _, Queryable as _},
};
use std::cell::RefCell;
use std::rc::Rc;
use telefs_ipc::protocol::{
    DriveUploadProgress, ResponseBody, TransferInfo, UploadFileProgress, UploadFileState,
    UploadPack, UploadThroughputSample, UploadTotals, WriteMode,
};

const MINUTE_MS: i64 = 60_000;

fn file(state: UploadFileState) -> UploadFileProgress {
    UploadFileProgress {
        node: 7,
        publication_id: [1; 16],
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
        error: None,
    }
}

fn parts(
    node: u64,
    name: &str,
    state: UploadFileState,
    total: u32,
    confirmed: u32,
    in_flight: u32,
) -> UploadFileProgress {
    UploadFileProgress {
        node,
        publication_id: [1; 16],
        path: format!("/{name}"),
        name: name.into(),
        size: 1_000,
        part_size_bytes: 33_600_000,
        total_parts: total,
        confirmed_parts: confirmed,
        in_flight_parts: in_flight,
        started_at_ms: Some(0),
        finished_at_ms: None,
        bytes_sent: 0,
        state,
        retries: 0,
        error: None,
    }
}

fn sample(sampled_at_ms: i64, bytes_per_sec: u64) -> UploadThroughputSample {
    UploadThroughputSample {
        sampled_at_ms,
        bytes_per_sec,
    }
}

fn drive(id: &str, files: Vec<UploadFileProgress>) -> DriveUploadProgress {
    DriveUploadProgress {
        drive: id.into(),
        stats: TransferInfo::default(),
        files,
        sample: sample(0, 0),
        confirmed_today: 0,
        telegram_wait_secs: 0,
        omitted: Default::default(),
        transfer_since_ms: None,
        packs: Vec::new(),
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
    state.history.push(sample(120_000, 1_572_864), 120_000);
    state
}

fn harness_with(width: f32, state: UploadsState) -> Harness<'static, UploadsState> {
    harness_with_mode(width, state, WriteMode::SaveSsd)
}

fn harness_with_mode(
    width: f32,
    state: UploadsState,
    write_mode: WriteMode,
) -> Harness<'static, UploadsState> {
    let mut harness = Harness::builder()
        .with_size(vec2(width, 1_000.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui_state(
            move |ui, state: &mut UploadsState| {
                let _ = render(ui, state, &[], 120_000, 0, 0, write_mode);
            },
            state,
        );
    harness.run_steps(10);
    harness
}

struct TimedUploads {
    uploads: UploadsState,
    now_ms: i64,
}

fn timed_uploads_harness(state: UploadsState, now_ms: i64) -> Harness<'static, TimedUploads> {
    let mut harness = Harness::builder()
        .with_size(vec2(1_280.0, 1_000.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui_state(
            |ui, state: &mut TimedUploads| {
                let _ = render(
                    ui,
                    &mut state.uploads,
                    &[],
                    state.now_ms,
                    0,
                    0,
                    WriteMode::SaveSsd,
                );
            },
            TimedUploads {
                uploads: state,
                now_ms,
            },
        );
    harness.run_steps(10);
    harness
}

fn uploads_harness(width: f32) -> Harness<'static, UploadsState> {
    harness_with(width, sample_state())
}

#[test]
fn upload_details_show_pause_or_resume_and_pause_all_controls() {
    let active = uploads_harness(1_280.0);
    let buttons = |harness: &Harness<'static, UploadsState>, label: &str| {
        harness
            .query_all_by_label(label)
            .filter(|node| node.accesskit_node().role() == Role::Button)
            .count()
    };
    assert_eq!(buttons(&active, "Pause upload"), 1);
    assert_eq!(buttons(&active, "Pause all"), 1);

    let mut paused_state = sample_state();
    paused_state.files.get_mut(&("d1".into(), 7)).unwrap().state = UploadFileState::Paused;
    let paused = harness_with(1_280.0, paused_state);
    assert_eq!(buttons(&paused, "Resume upload"), 1);
    assert_eq!(buttons(&paused, "Pause upload"), 0);
}

#[test]
fn an_unverified_upload_asks_for_a_decision_instead_of_offering_controls() {
    let mut state = sample_state();
    state.files.get_mut(&("d1".into(), 7)).unwrap().state = UploadFileState::Unverified;
    let harness = harness_with(1_280.0, state);
    for label in [
        "Pause upload",
        "Resume upload",
        "Pause all",
        "Cancel upload",
    ] {
        assert!(
            harness.query_by_label(label).is_none(),
            "{label} must not be offered"
        );
    }
    assert!(
        harness
            .query_by_label(
                "Open Drives and choose Check recovered files to queue or discard them."
            )
            .is_some()
    );
}

#[test]
fn an_unverified_upload_sends_no_cancel_request() {
    let now = std::time::Instant::now();
    let mut model = Model::new(UiPrefs::default(), Default::default(), now, 120);
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
    model
        .uploads
        .files
        .insert(("d1".into(), 7), file(UploadFileState::Unverified));

    model.act(Action::CancelUpload {
        drive: "d1".into(),
        node: 7,
        path: "/notes.txt".into(),
    });
    model.act(Action::CancelUploadExact {
        drive: "d1".into(),
        node: 7,
        path: "/notes.txt".into(),
        publication_id: file(UploadFileState::Unverified).publication_id,
    });

    assert!(model.take_requests().is_empty());
}

#[test]
fn pending_pause_and_resume_buttons_show_the_pending_action_and_disable_input() {
    let mut pausing_state = sample_state();
    pausing_state.pausing.insert(("d1".into(), 7));
    let pausing = harness_with(1_280.0, pausing_state);
    let button = pausing.get_by_role_and_label(Role::Button, "Pausing...");
    assert!(button.accesskit_node().is_disabled());

    let mut resuming_state = sample_state();
    resuming_state
        .files
        .get_mut(&("d1".into(), 7))
        .unwrap()
        .state = UploadFileState::Paused;
    resuming_state.pausing.insert(("d1".into(), 7));
    let resuming = harness_with(1_280.0, resuming_state);
    let button = resuming.get_by_role_and_label(Role::Button, "Resuming...");
    assert!(button.accesskit_node().is_disabled());
}

#[test]
fn upload_pause_buttons_emit_ui_actions() {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let captured = Rc::clone(&actions);
    let mut harness = Harness::builder()
        .with_size(vec2(1_280.0, 1_000.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui_state(
            move |ui, state: &mut UploadsState| {
                captured.borrow_mut().extend(render(
                    ui,
                    state,
                    &[],
                    120_000,
                    0,
                    0,
                    WriteMode::SaveSsd,
                ));
            },
            sample_state(),
        );
    harness.run_steps(10);

    harness
        .get_by_role_and_label(Role::Button, "Pause all")
        .click();
    harness.run();
    assert_eq!(
        actions.borrow().as_slice(),
        [Action::PauseAllUploads { drive: None }]
    );

    actions.borrow_mut().clear();
    let pause_button = harness.get_by_role_and_label(Role::Button, "Pause upload");
    let pause = pause_button.rect();
    let cancel = harness
        .get_by_role_and_label(Role::Button, "Cancel upload")
        .rect();
    assert!(
        !pause.intersects(cancel),
        "pause {pause:?} overlaps cancel {cancel:?}"
    );
    assert!(
        !pause_button.accesskit_node().is_disabled(),
        "pause button is disabled at {pause:?}"
    );
    pause_button.click();
    harness.run();
    assert!(
        actions.borrow().as_slice()
            == [Action::SetUploadPaused {
                drive: "d1".into(),
                node: 7,
                path: "/notes.txt".into(),
                publication_id: [1; 16],
                paused: true,
            }],
        "pause click at {pause:?} emitted {:?}",
        actions.borrow()
    );
}

fn click_at(harness: &mut Harness<'static, UploadsState>, pos: egui::Pos2) {
    harness.event(egui::Event::PointerMoved(pos));
    harness.run();
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
    }
    harness.run();
}

/// The two texts sit on one line, the detail on the right of the title.
fn assert_same_row(harness: &Harness<'static, UploadsState>, title: &str, detail: &str) {
    let title_rect = harness.get_by_label_contains(title).rect();
    let detail_rect = harness.get_by_label(detail).rect();
    assert!(
        (title_rect.center().y - detail_rect.center().y).abs() < 4.0,
        "{title}: {title_rect:?} and {detail}: {detail_rect:?} are not on one row"
    );
    assert!(
        detail_rect.left() > title_rect.right(),
        "{detail} is not right-aligned after {title}"
    );
}

#[test]
fn speed_is_a_moving_average_that_stays_bounded_for_spiky_input() {
    let mut history = SpeedHistory::default();
    for second in 0..60_i64 {
        // Every other second is a 40 MB/s burst, the rest is idle.
        let bytes_per_sec = if second % 2 == 0 { 40_000_000 } else { 0 };
        history.push(sample(second * 1_000, bytes_per_sec), second * 1_000);
    }

    let smoothed = history
        .smoothed_bytes_per_sec(59_000)
        .expect("samples inside the window");

    assert!(
        (15_000_000..=22_000_000).contains(&smoothed),
        "the 15 s average of bursts and idle time: {smoothed}"
    );
    assert!(smoothed < 40_000_000, "a burst is never shown as the speed");
}

#[test]
fn chart_buckets_hold_the_average_of_each_five_second_window() {
    let mut history = SpeedHistory::default();
    history.push(sample(1_000, 10), 1_000);
    history.push(sample(4_000, 30), 4_000);
    history.push(sample(299_000, 50), 299_000);

    let buckets = history.bucket_averages(299_999);

    assert_eq!(buckets.len(), 60);
    assert_eq!(
        buckets[0],
        Some(20),
        "two samples in the first five seconds"
    );
    assert_eq!(buckets[1], None);
    assert_eq!(buckets[59], Some(50));
}

#[test]
fn closed_chart_points_keep_their_values_as_the_visible_window_advances() {
    let mut history = SpeedHistory::default();
    for slot in 1..BUCKETS as i64 {
        let at = slot * BUCKET_MS + 500;
        history.push(sample(at, slot as u64 * 1_000_000), at);
    }
    let before = history.bucket_averages(300_000);

    history.push(sample(301_000, 99_000_000), 301_000);
    let after = history.bucket_averages(301_000);

    assert_eq!(
        &after[..BUCKETS - 1],
        &before[..BUCKETS - 1],
        "a new sample changed a closed five-second bucket"
    );
    assert_ne!(
        &speed_profile(&after)[..BUCKETS - 1],
        &speed_profile(&before)[..BUCKETS - 1],
        "the relative scale follows the new window peak"
    );
}

#[test]
fn chart_bars_use_half_the_window_average_as_floor_and_peak_as_ceiling() {
    let buckets = [Some(10), Some(20), Some(40), None];

    let profile = speed_profile(&buckets);

    assert_eq!(profile.len(), 4);
    assert_eq!(profile[0], 0.0, "below the half-average floor");
    assert!((profile[1] - 0.294_117_66).abs() < 0.001);
    assert_eq!(profile[2], 1.0, "the window peak is the ceiling");
    assert_eq!(profile[3], 0.0, "an empty bucket has no bar");
    assert!(
        (speed_average_height(&buckets).unwrap() - 0.411_764_7).abs() < 0.001,
        "the dashed line marks the window average"
    );
}

#[test]
fn the_speed_chart_names_its_five_second_bars_and_dashed_average() {
    let harness = uploads_harness(1_280.0);

    harness.get_by_label("5-second bars · dashed average");
}

#[test]
fn portuguese_numbers_use_a_decimal_comma() {
    set_lang(Lang::PtBr);
    assert_eq!(format_speed(10_066_329), "10,1 MB/s");
    assert_eq!(size_text(4_700_000_000), "4,7 GB");
    set_lang(Lang::EnUs);
    assert_eq!(format_speed(10_066_329), "10.1 MB/s");
    assert_eq!(size_text(4_700_000_000), "4.7 GB");
}

#[test]
fn split_title_counts_a_single_part_in_the_singular() {
    assert_eq!(split_title(1, 33_600_000), "Split into 1 part of 33.6 MB");
    assert_eq!(
        split_title(141, 33_600_000),
        "Split into 141 parts of 33.6 MB"
    );
    set_lang(Lang::PtBr);
    assert_eq!(split_title(1, 33_600_000), "Dividido em 1 parte de 33,6 MB");
    assert_eq!(
        split_title(141, 33_600_000),
        "Dividido em 141 partes de 33,6 MB"
    );
    set_lang(Lang::EnUs);
}

#[test]
fn a_queued_file_with_parts_on_the_wire_is_sending_at_step_three() {
    let waiting = parts(9, "later.txt", UploadFileState::Queued, 4, 0, 0);
    assert_eq!(effective_state(&waiting), UploadFileState::Queued);
    assert_eq!(status_line(&waiting, 0), "Queued for 0 s");

    let mut moving = parts(3, "Windows.iso", UploadFileState::Queued, 4, 2, 1);
    moving.bytes_sent = 460;
    assert_eq!(effective_state(&moving), UploadFileState::Sending);
    assert_eq!(
        status_line(&moving, 0),
        "Step 3 of 4 · 46% · Sending for 0 s"
    );
    set_lang(Lang::PtBr);
    assert_eq!(
        status_line(&moving, 0),
        "Etapa 3 de 4 · 46% · Enviando há 0 s"
    );
    set_lang(Lang::EnUs);
}

#[test]
fn queued_sending_and_confirmed_statuses_show_their_duration() {
    let mut queued = parts(9, "later.txt", UploadFileState::Queued, 0, 0, 0);
    queued.started_at_ms = Some(0);
    set_lang(Lang::EnUs);
    assert_eq!(status_line(&queued, 45_000), "Queued for 45 s");
    assert_eq!(status_line(&queued, 95_000), "Queued for 1 min 35 s");
    assert_eq!(status_line(&queued, 3_600_000), "Queued for 1 h 0 min");

    set_lang(Lang::PtBr);
    assert_eq!(status_line(&queued, 192_000), "Na fila há 3 min 12 s");

    let mut sending = parts(3, "Windows.iso", UploadFileState::Sending, 4, 2, 1);
    sending.started_at_ms = Some(2_000);
    sending.bytes_sent = 460;
    set_lang(Lang::EnUs);
    assert_eq!(
        status_line(&sending, 97_000),
        "Step 3 of 4 · 46% · Sending for 1 min 35 s"
    );

    let mut confirmed = parts(3, "Windows.iso", UploadFileState::Confirmed, 4, 4, 0);
    confirmed.started_at_ms = Some(2_000);
    confirmed.finished_at_ms = Some(97_000);
    assert_eq!(status_line(&confirmed, 300_000), "Finished in 1 min 35 s");
    set_lang(Lang::PtBr);
    assert_eq!(status_line(&confirmed, 300_000), "Concluído em 1 min 35 s");
    set_lang(Lang::EnUs);
}

#[test]
fn the_queued_wait_time_is_visible_in_the_details_header() {
    let mut queued = parts(9, "later.txt", UploadFileState::Queued, 0, 0, 0);
    queued.started_at_ms = Some(0);
    let mut state = UploadsState::default();
    state.files.insert(("d1".into(), queued.node), queued);
    state.selected = Some(("d1".into(), 9));

    set_lang(Lang::EnUs);
    let harness = harness_with(860.0, state);
    let line = harness
        .get_by_label_contains("1.0 KB · Queued for 2 min 0 s")
        .rect();
    assert!(line.width() > 0.0);
}

#[test]
fn step_states_follow_the_confirmed_parts() {
    let mut sending = parts(3, "Windows.iso", UploadFileState::Sending, 141, 25, 4);
    assert_eq!(
        step_states(&sending),
        [
            StepState::Done,
            StepState::Done,
            StepState::Current,
            StepState::Waiting
        ],
        "25 of 141 confirmed: splitting is done and sending is current"
    );

    sending.confirmed_parts = 141;
    sending.in_flight_parts = 0;
    assert_eq!(
        step_states(&sending),
        [
            StepState::Done,
            StepState::Done,
            StepState::Done,
            StepState::Current
        ]
    );

    sending.state = UploadFileState::Confirmed;
    assert_eq!(step_states(&sending), [StepState::Done; 4]);

    let queued = parts(4, "not-split.txt", UploadFileState::Queued, 0, 0, 0);
    assert_eq!(
        step_states(&queued),
        [
            StepState::Done,
            StepState::Current,
            StepState::Waiting,
            StepState::Waiting
        ]
    );
}

#[test]
fn a_retry_never_moves_upload_progress_backwards_until_a_new_publication() {
    let key = ("d1".to_owned(), 7);
    let mut state = UploadsState::default();
    let mut sending = file(UploadFileState::Sending);
    sending.bytes_sent = 100;
    state.update(vec![drive("d1", vec![sending.clone()])], 1_000);
    let before = percent(state.files.get(&key).expect("active upload"));

    sending.bytes_sent = 90;
    sending.retries = 1;
    state.update(vec![drive("d1", vec![sending])], 2_000);
    let after = percent(state.files.get(&key).expect("retried upload"));

    assert_eq!(before, 10);
    assert_eq!(after, before, "retry lowered the displayed percentage");
    assert_eq!(state.real_progress.get(&key), Some(&([1; 16], 90)));

    let mut restarted = file(UploadFileState::Sending);
    restarted.publication_id = [2; 16];
    restarted.bytes_sent = 20;
    state.update(vec![drive("d1", vec![restarted])], 3_000);

    assert_eq!(
        percent(state.files.get(&key).expect("new publication")),
        2,
        "a new publication starts its own progress"
    );
    assert_eq!(state.real_progress.get(&key), Some(&([2; 16], 20)));
}

#[test]
fn a_new_publication_after_cancel_starts_fresh_progress() {
    let key = ("d1".to_owned(), 7);
    let mut state = UploadsState::default();
    let mut sending = file(UploadFileState::Sending);
    sending.bytes_sent = 100;
    state.update(vec![drive("d1", vec![sending.clone()])], 1_000);

    let mut cancelled = sending;
    cancelled.state = UploadFileState::Cancelled;
    state.update(vec![drive("d1", vec![cancelled])], 2_000);

    let mut restarted = file(UploadFileState::Sending);
    restarted.publication_id = [2; 16];
    restarted.bytes_sent = 20;
    state.update(vec![drive("d1", vec![restarted])], 3_000);

    assert_eq!(percent(state.files.get(&key).expect("restarted upload")), 2);
    assert_eq!(state.real_progress.get(&key), Some(&([2; 16], 20)));
}

#[test]
fn finished_uploads_stay_only_for_this_session_or_for_ten_minutes() {
    let mut state = UploadsState::default();
    let start = 1_000_000;

    // This session: seen sending, then confirmed two hours later.
    state.update(
        vec![drive(
            "d1",
            vec![parts(7, "session.txt", UploadFileState::Sending, 2, 0, 1)],
        )],
        start,
    );
    let mut done = parts(7, "session.txt", UploadFileState::Confirmed, 2, 2, 0);
    done.finished_at_ms = Some(start + 2 * 3_600_000);
    state.update(vec![drive("d1", vec![done])], start + 2 * 3_600_000);

    // An old upload the agent still reports, confirmed 4 h 42 min before now.
    let now = start + 2 * 3_600_000 + MINUTE_MS;
    let mut old = parts(8, "TeleFS-old.zip", UploadFileState::Confirmed, 2, 2, 0);
    old.finished_at_ms = Some(now - (4 * 3_600_000 + 42 * MINUTE_MS));
    // An upload finished three minutes ago, first seen now.
    let mut recent = parts(9, "recent.txt", UploadFileState::Confirmed, 2, 2, 0);
    recent.finished_at_ms = Some(now - 3 * MINUTE_MS);
    state.update(vec![drive("d1", vec![old, recent])], now);

    let nodes: Vec<u64> = state.files.keys().map(|(_, node)| *node).collect();
    assert_eq!(
        nodes,
        [7, 9],
        "the session upload and the recent one stay; the old one drops off"
    );

    // Eleven minutes later the recent one is gone, the session upload is still listed.
    state.update(vec![], now + 11 * MINUTE_MS);
    let nodes: Vec<u64> = state.files.keys().map(|(_, node)| *node).collect();
    assert_eq!(nodes, [7]);
}

#[test]
fn a_cancelled_upload_from_this_session_stays_listed() {
    let mut state = UploadsState::default();
    state.update(
        vec![drive(
            "d1",
            vec![parts(7, "a.txt", UploadFileState::Sending, 2, 0, 1)],
        )],
        1_000,
    );

    state.mark_cancelled("d1", 7, 2_000);
    state.update(vec![drive("d1", vec![])], 3_000);

    assert_eq!(
        state.files[&("d1".to_owned(), 7)].state,
        UploadFileState::Cancelled
    );
}

#[test]
fn uploads_page_shows_the_header_cards_and_both_panels_without_overflow() {
    for width in [860.0, 1_280.0] {
        let harness = uploads_harness(width);
        for label in [
            "Uploads",
            "All in progress",
            "Speed",
            "Activity",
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
        let clickable_rows = harness
            .query_all_by_label("notes.txt")
            .filter(|node| node.accesskit_node().role() == Role::Button)
            .count();
        assert_eq!(clickable_rows, 1, "one clickable row for the file");
        harness.get_by_role_and_label(Role::Button, "Cancel upload");
    }
}

#[test]
fn state_labels_and_icons_distinguish_each_upload_outcome() {
    let states = [
        UploadFileState::Queued,
        UploadFileState::Sending,
        UploadFileState::Paused,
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
            "Paused",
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
    assert_eq!(state_label(UploadFileState::Paused), "Pausado");
    assert_eq!(
        state_label(UploadFileState::Cancelled),
        "Cancelado por você"
    );
    crate::i18n::set_lang(Lang::EnUs);
    assert_eq!(state_label(UploadFileState::Sending), "Sending");
}

#[test]
fn paused_uploads_remain_in_the_list_and_overall_batch() {
    let mut paused = file(UploadFileState::Paused);
    paused.in_flight_parts = 0;
    let mut state = UploadsState::default();
    state.update(vec![drive("d1", vec![paused])], 120_000);

    let paused = state.files.get(&(String::from("d1"), 7)).unwrap();
    assert_eq!(status_line(paused, 120_000), "Paused");
    let batch = current_batch(state.files.values(), 120_000);
    assert_eq!(batch.active, 1);
    assert_eq!(batch.total_bytes, paused.size);
}

#[test]
fn paused_upload_explains_when_a_ram_mode_copy_must_wait() {
    let mut state = sample_state();
    state.files.get_mut(&("d1".into(), 7)).unwrap().state = UploadFileState::Paused;

    let harness = harness_with(1_280.0, state);

    assert_eq!(
        harness
            .query_all_by_label(
                "If Explorer is still copying in RAM mode, it waits when the buffer is full."
            )
            .count(),
        1
    );
}

#[test]
fn paused_upload_does_not_show_the_ram_buffer_note_in_disk_mode() {
    let mut state = sample_state();
    state.files.get_mut(&("d1".into(), 7)).unwrap().state = UploadFileState::Paused;

    let harness = harness_with_mode(1_280.0, state, WriteMode::SaferPowerLoss);

    assert_eq!(
        harness
            .query_all_by_label(
                "If Explorer is still copying in RAM mode, it waits when the buffer is full."
            )
            .count(),
        0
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
fn upload_activity_shows_one_thousand_queued_parts_two_in_flight_and_the_speed() {
    let mut files: Vec<_> = (0..1_000)
        .map(|node| {
            let mut file = parts(
                node,
                &format!("small-{node}.txt"),
                UploadFileState::Queued,
                1,
                0,
                0,
            );
            file.size = 8_192;
            file.part_size_bytes = 8_192;
            file
        })
        .collect();
    files.push(parts(
        1_000,
        "uploading-small-file.txt",
        UploadFileState::Queued,
        2,
        0,
        2,
    ));
    let mut drive_status = drive("d1", files);
    drive_status.sample = sample(120_000, 2_000_000);
    let mut state = UploadsState::default();
    state.update(vec![drive_status], 120_000);
    let harness = harness_with(1_280.0, state);

    assert_eq!(
        harness.query_all_by_label("In flight parts").count(),
        1,
        "the activity card labels its in-flight part count"
    );
    assert_eq!(
        harness.query_all_by_label("Queued parts").count(),
        1,
        "the activity card labels its queued part count"
    );
    assert_eq!(
        harness.query_all_by_label("2.0 MB/s").count(),
        1,
        "the speed figure remains visible with queued work"
    );
    assert_eq!(harness.query_all_by_label("2").count(), 1);
    assert_eq!(harness.query_all_by_label("1000").count(), 1);
}

#[test]
fn speed_and_duration_use_compact_values() {
    assert_eq!(format_speed(1_572_864), "1.6 MB/s");
    assert_eq!(format_duration(220), "3 min 40 s");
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
fn the_ring_card_and_speed_card_read_in_the_design_order() {
    let harness = uploads_harness(1_280.0);

    let title = harness.get_by_label("Speed").rect();
    let value = harness.get_by_label("1.6 MB/s").rect();
    assert!(
        (title.center().y - value.center().y).abs() < 3.0,
        "the title and the value share a line: {title:?} {value:?}"
    );
    assert!(value.left() > title.right(), "the value is right-aligned");
    harness.get_by_label("Last 5 minutes");
    assert_eq!(
        harness.query_all_by_label_contains("Faltam").count(),
        0,
        "no time left before fifteen seconds of history"
    );
    for gone in [
        "Upload speed",
        "Current speed",
        "Time left",
        "Bytes sent",
        "Overall progress",
    ] {
        assert_eq!(harness.query_all_by_label(gone).count(), 0, "{gone}");
    }
}

#[test]
fn each_step_is_one_row_with_a_right_aligned_detail_and_no_state_line() {
    let harness = uploads_harness(1_280.0);

    assert_same_row(&harness, "Received from Windows", "1.0 KB");
    assert_same_row(&harness, "Sending to Telegram", "1 of 4 parts · 1.6 MB/s");
    assert_same_row(&harness, "Confirmed in Telegram", "waiting");
    for state_word in ["Waiting", "Current", "Done"] {
        assert_eq!(
            harness.query_all_by_label(state_word).count(),
            0,
            "{state_word} must not repeat as a second line"
        );
    }
}

#[test]
fn the_parts_grid_fills_the_width_with_at_least_thirty_columns_at_1280() {
    let harness = uploads_harness(1_280.0);
    assert!(
        harness.state().grid_columns >= 30,
        "{} columns",
        harness.state().grid_columns
    );
}

#[test]
fn no_eta_sentence_says_unknown_or_desconhecido() {
    for lang in [Lang::EnUs, Lang::PtBr] {
        set_lang(lang);
        let harness = uploads_harness(1_280.0);
        for word in ["Unknown", "Desconhecido"] {
            assert_eq!(
                harness.query_all_by_label_contains(word).count(),
                0,
                "{lang:?}: {word}"
            );
        }
    }
    set_lang(Lang::EnUs);
}

#[test]
fn cancel_is_offered_only_while_queued_or_sending_and_stays_in_the_panel() {
    for width in [860.0, 1_280.0] {
        let mut confirmed = sample_state();
        confirmed
            .files
            .insert(("d1".into(), 7), file(UploadFileState::Confirmed));
        let harness = harness_with(width, confirmed);
        assert_eq!(
            harness.query_all_by_label("Cancel upload").count(),
            0,
            "{width}: a confirmed file has nothing to cancel"
        );

        let harness = uploads_harness(width);
        let cancel = harness
            .get_by_role_and_label(Role::Button, "Cancel upload")
            .rect();
        assert!(
            cancel.right() <= width - 28.0,
            "{width}: the button overflows the panel: {cancel:?}"
        );
        assert!((cancel.height() - 44.0).abs() < 1.0, "{width}: {cancel:?}");
    }
}

/// The rectangles drawn as a stroke in `color`: outlines such as focus rings.
fn outlines_in(harness: &Harness<'static, UploadsState>, color: Color32) -> Vec<egui::Rect> {
    fn walk(shape: &egui::Shape, color: Color32, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect) if rect.stroke.color == color => out.push(rect.rect),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, color, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    harness
        .output()
        .shapes
        .iter()
        .for_each(|clipped| walk(&clipped.shape, color, &mut out));
    out
}

#[test]
fn the_cancel_button_draws_a_focus_ring_when_the_keyboard_reaches_it() {
    let mut harness = uploads_harness(1_280.0);
    for _ in 0..40 {
        if harness
            .get_by_role_and_label(Role::Button, "Cancel upload")
            .is_focused()
        {
            break;
        }
        harness.key_press(egui::Key::Tab);
        harness.run();
    }
    let cancel = harness.get_by_role_and_label(Role::Button, "Cancel upload");
    assert!(cancel.is_focused(), "Tab must reach the Cancel button");
    let ring = cancel.rect().expand(2.0);
    let color = Tones::for_theme(harness.ctx.theme()).focus;
    let drawn = outlines_in(&harness, color).into_iter().any(|found| {
        (found.min - ring.min).length() < 0.5 && (found.max - ring.max).length() < 0.5
    });
    assert!(
        drawn,
        "the focused Cancel button draws no focus ring around {ring:?}"
    );
}

#[test]
fn the_pause_button_draws_a_focus_ring_when_the_keyboard_reaches_it() {
    let mut harness = uploads_harness(1_280.0);
    for _ in 0..60 {
        if harness
            .get_by_role_and_label(Role::Button, "Pause upload")
            .is_focused()
        {
            break;
        }
        harness.key_press(egui::Key::Tab);
        harness.run();
    }
    let pause = harness.get_by_role_and_label(Role::Button, "Pause upload");
    assert!(pause.is_focused(), "Tab must reach the Pause button");
    assert!(
        pause.rect().height() >= 44.0,
        "target too small: {:?}",
        pause.rect()
    );
    let ring = pause.rect().expand(2.0);
    let color = Tones::for_theme(harness.ctx.theme()).focus;
    let drawn = outlines_in(&harness, color).into_iter().any(|found| {
        (found.min - ring.min).length() < 0.5 && (found.max - ring.max).length() < 0.5
    });
    assert!(
        drawn,
        "the focused Pause button draws no focus ring around {ring:?}"
    );
}

#[test]
fn a_long_file_name_stays_on_one_line_with_the_full_name_on_hover() {
    let long =
        "Relatorio-anual-completo-com-todos-os-dados-das-filiais-e-anexos-revisados-2026.pdf";
    let mut state = sample_state();
    state
        .files
        .get_mut(&("d1".to_owned(), 7))
        .expect("the sample file")
        .name = long.into();
    let mut harness = harness_with(860.0, state);

    // The row is a card around its name, so only the text labels are measured for their lines.
    let texts: Vec<_> = harness
        .query_all_by_label(long)
        .filter(|node| node.accesskit_node().role() == Role::Label)
        .map(|node| node.rect())
        .collect();
    assert!(
        !texts.is_empty(),
        "the full name is in the accessibility tree"
    );
    for rect in &texts {
        assert!(rect.height() < 30.0, "wrapped onto two lines: {rect:?}");
        assert!(rect.right() <= 860.0, "overflow: {rect:?}");
    }

    let before = harness.query_all_by_label(long).count();
    let header = *texts.last().expect("the detail header name");
    harness.event(egui::Event::PointerMoved(header.center()));
    // Tooltips wait about half a second before they open.
    harness.run_steps(60);
    assert!(
        harness.query_all_by_label(long).count() > before,
        "hovering the name shows the full name in a tooltip"
    );
}

#[test]
fn a_scrolling_file_list_keeps_a_gutter_between_names_and_its_scrollbar() {
    let long = "a-really-long-upload-file-name-that-must-end-before-the-scrollbar.pdf";
    let mut state = sample_state();
    state
        .files
        .get_mut(&("d1".to_owned(), 7))
        .expect("the sample file")
        .name = long.into();
    for node in 8..48 {
        state.files.insert(
            ("d1".into(), node),
            parts(
                node,
                &format!("queued-{node}.txt"),
                UploadFileState::Queued,
                2,
                0,
                0,
            ),
        );
    }
    let harness = harness_with(860.0, state);
    let heading = harness.get_by_label("Files").rect();
    let row_name = harness
        .query_all_by_label(long)
        .filter(|node| node.accesskit_node().role() == Role::Label)
        .map(|node| node.rect())
        .find(|rect| rect.left() < heading.left() + LIST_WIDTH)
        .expect("the long name is visible in the file list");

    assert!(
        row_name.right() <= heading.left() + LIST_WIDTH - 38.0,
        "the long name leaves no gutter before the list scrollbar: {row_name:?}"
    );
}

#[test]
fn a_long_file_list_draws_only_the_rows_near_the_viewport_and_still_reaches_the_last() {
    let mut state = sample_state();
    for node in 8..3_008 {
        let name = format!("queued-{node}.txt");
        let file = parts(node, &name, UploadFileState::Queued, 2, 0, 0);
        state.files.insert(("d1".into(), node), file);
    }
    let mut harness = harness_with(1_280.0, state);
    let drawn = |harness: &Harness<'static, UploadsState>| {
        harness
            .query_all_by_label_contains("queued-")
            .filter(|node| node.accesskit_node().role() == Role::Button)
            .count()
    };
    let near_top = drawn(&harness);
    assert!(
        (1..40).contains(&near_top),
        "{near_top} of 3000 rows were drawn"
    );

    // the row itself: its name label is inside it under the same text
    let over_list = harness
        .get_by_role_and_label(Role::Button, "queued-8.txt")
        .rect()
        .center();
    harness.event(egui::Event::PointerMoved(over_list));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -1_000_000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Default::default(),
    });
    harness.run_steps(120);
    assert!(drawn(&harness) < 40);
    let last = harness
        .query_all_by_label("queued-3007.txt")
        .find(|node| node.accesskit_node().role() == Role::Button)
        .expect("the last row is drawn after scrolling to the end")
        .rect()
        .center();
    click_at(&mut harness, last);
    assert_eq!(harness.state().selected, Some(("d1".into(), 3_007)));
}

#[test]
fn a_file_row_is_one_click_target_that_selects_the_file() {
    let mut state = sample_state();
    state.files.insert(
        ("d1".into(), 8),
        parts(8, "other.txt", UploadFileState::Queued, 2, 0, 0),
    );
    let mut harness = harness_with(1_280.0, state);

    let rect = {
        let rows: Vec<_> = harness
            .query_all_by_label("other.txt")
            .filter(|node| node.accesskit_node().role() == Role::Button)
            .collect();
        assert_eq!(rows.len(), 1, "the row is the only clickable widget");
        rows[0].rect()
    };

    // A press near the top-left corner, not the centre, still selects the row.
    click_at(&mut harness, rect.left_top() + vec2(6.0, 6.0));

    assert_eq!(harness.state().selected, Some(("d1".into(), 8)));
}

#[test]
fn the_selected_row_uses_the_design_border_and_fill() {
    let dark = Tones::for_theme(egui::Theme::Dark);
    assert_eq!(dark.accent, Color32::from_rgb(0x4C, 0x8D, 0xFF));
    assert_eq!(dark.selected_fill, Color32::from_rgb(0x18, 0x21, 0x2F));

    let (fill, stroke) = row_style(true, false, false, &dark);
    assert_eq!((fill, stroke.color), (dark.selected_fill, dark.accent));

    let (idle, idle_stroke) = row_style(false, false, false, &dark);
    assert_eq!((idle, idle_stroke.color), (dark.card, dark.card_border));
}

#[test]
fn the_current_batch_is_what_is_moving_plus_the_last_ten_minutes_of_finished_uploads() {
    let now = 1_000_000;
    let mut moving = parts(1, "moving.bin", UploadFileState::Sending, 2, 0, 1);
    moving.size = 1_000;
    moving.bytes_sent = 500;
    let mut waiting = parts(2, "waiting.bin", UploadFileState::Queued, 2, 0, 0);
    waiting.size = 2_000;
    let mut recent = parts(3, "recent.bin", UploadFileState::Confirmed, 2, 2, 0);
    recent.size = 4_000;
    recent.finished_at_ms = Some(now - 3 * MINUTE_MS);
    let mut older = parts(4, "older.bin", UploadFileState::Confirmed, 2, 2, 0);
    older.size = 9_000;
    older.finished_at_ms = Some(now - 30 * MINUTE_MS);
    let mut failed = parts(5, "failed.bin", UploadFileState::Failed, 2, 0, 0);
    failed.size = 700;
    failed.finished_at_ms = Some(now - MINUTE_MS);
    let files = [moving, waiting, recent, older, failed];

    assert_eq!(
        current_batch(files.iter(), now),
        Batch {
            sent_bytes: 4_500,
            total_bytes: 7_000,
            active: 2,
            finished_files: 1,
            finished_bytes: 4_000,
        }
    );
}

#[test]
fn the_ring_state_is_active_finished_or_empty() {
    let finished = Batch {
        sent_bytes: 4_800_000_000,
        total_bytes: 4_800_000_000,
        finished_files: 2,
        finished_bytes: 4_800_000_000,
        ..Batch::default()
    };
    let moving_too = Batch {
        active: 1,
        ..finished
    };

    assert_eq!(
        ring_state(&moving_too),
        RingState::Active,
        "moving wins over finished"
    );
    assert_eq!(ring_state(&finished), RingState::Finished);
    assert_eq!(ring_state(&Batch::default()), RingState::Empty);
}

#[test]
fn the_finished_summary_counts_files_and_size_in_both_languages() {
    let two = Batch {
        finished_files: 2,
        finished_bytes: 4_800_000_000,
        ..Batch::default()
    };
    let one = Batch {
        finished_files: 1,
        finished_bytes: 1_000,
        ..Batch::default()
    };

    assert_eq!(
        finished_summary(&two),
        "2 files · 4.8 GB in the last 10 min"
    );
    assert_eq!(finished_summary(&one), "1 file · 1.0 KB in the last 10 min");
    set_lang(Lang::PtBr);
    assert_eq!(
        finished_summary(&two),
        "2 arquivos · 4,8 GB nos últimos 10 min"
    );
    assert_eq!(
        finished_summary(&one),
        "1 arquivo · 1,0 KB nos últimos 10 min"
    );
    set_lang(Lang::EnUs);
}

#[test]
fn the_speed_figure_reads_idle_unless_uploads_are_moving() {
    assert_eq!(speed_value(RingState::Finished, 1_572_864), "Idle");
    assert_eq!(speed_value(RingState::Empty, 0), "Idle");
    assert_eq!(
        speed_value(RingState::Active, 0),
        "Idle",
        "a stalled upload reads as idle"
    );
    assert_eq!(speed_value(RingState::Active, 1_572_864), "1.6 MB/s");
    set_lang(Lang::PtBr);
    assert_eq!(speed_value(RingState::Finished, 1_572_864), "Parado");
    set_lang(Lang::EnUs);
}

#[test]
fn the_ring_counts_only_the_current_batch_on_screen() {
    // A moving upload, plus one from earlier in this session that finished half an hour ago.
    let mut state = UploadsState::default();
    let mut moving = parts(7, "moving.bin", UploadFileState::Sending, 4, 2, 1);
    moving.size = 4_800_000_000;
    moving.bytes_sent = 1_300_000_000;
    state.files.insert(("d1".into(), 7), moving);
    let mut earlier = parts(8, "earlier.bin", UploadFileState::Confirmed, 4, 4, 0);
    earlier.size = 9_000_000_000;
    earlier.bytes_sent = earlier.size;
    earlier.finished_at_ms = Some(120_000 - 30 * MINUTE_MS);
    state.files.insert(("d1".into(), 8), earlier);
    state.session.insert(("d1".into(), 8));
    state.selected = Some(("d1".into(), 7));
    let harness = harness_with(1_280.0, state);

    harness.get_by_label("1.3 of 4.8 GB");
    assert_eq!(
        harness.query_all_by_label_contains("13.8 GB").count(),
        0,
        "the earlier upload is not part of the batch"
    );
}

#[test]
fn a_finished_batch_says_all_uploaded_and_hides_the_estimate() {
    let mut state = UploadsState::default();
    for (node, name) in [(7_u64, "first.bin"), (8, "second.bin")] {
        let mut done = parts(node, name, UploadFileState::Confirmed, 4, 4, 0);
        done.size = 2_400_000_000;
        done.bytes_sent = done.size;
        done.finished_at_ms = Some(0);
        state.files.insert(("d1".into(), node), done);
    }
    let harness = harness_with(1_280.0, state);

    harness.get_by_label("All uploaded");
    harness.get_by_label("2 files · 4.8 GB in the last 10 min");
    assert_eq!(
        harness.query_all_by_label_contains("min left").count(),
        0,
        "no estimate once everything is uploaded"
    );
    assert_eq!(
        harness.query_all_by_label("0 s").count(),
        0,
        "no countdown at zero seconds"
    );
    harness.get_by_label("Idle");
    assert_eq!(
        harness.query_all_by_label_contains("MB/s").count(),
        0,
        "no zero speed"
    );
}

#[test]
fn an_empty_page_says_nothing_uploading_with_an_idle_speed() {
    let harness = harness_with(1_280.0, UploadsState::default());

    harness.get_by_label("Nothing uploading");
    harness.get_by_label("Idle");
    assert_eq!(
        harness.query_all_by_label_contains("All uploaded").count(),
        0
    );
}

#[test]
fn the_chart_keeps_the_last_five_minutes_of_activity_once_uploads_go_idle() {
    let mut history = SpeedHistory::default();
    history.push(sample(60_000, 20_000_000), 60_000);
    history.push(sample(61_000, 20_000_000), 61_000);
    for at in (65_000..=120_000).step_by(5_000) {
        history.push(sample(at, 0), at);
    }

    let buckets = history.bucket_averages(120_000);

    assert_eq!(
        buckets[47],
        Some(20_000_000),
        "the burst from a minute ago is still charted"
    );
    assert_eq!(
        buckets[59],
        Some(0),
        "the idle time after it is charted as zero"
    );
}

/// The rounded cards on the page. Only the cards use the card corner radius.
fn card_rects(harness: &Harness<'static, UploadsState>) -> Vec<egui::Rect> {
    fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect)
                if rect.corner_radius == egui::CornerRadius::same(CARD_RADIUS) =>
            {
                out.push(rect.rect);
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    harness
        .output()
        .shapes
        .iter()
        .for_each(|clipped| walk(&clipped.shape, &mut out));
    out.sort_by(|a, b| {
        a.top()
            .total_cmp(&b.top())
            .then(a.left().total_cmp(&b.left()))
    });
    out
}

/// The three header cards: the cards that start on the same line as the first card.
fn header_cards(harness: &Harness<'static, UploadsState>) -> Vec<egui::Rect> {
    let cards = card_rects(harness);
    let top = cards.first().map_or(0.0, |card| card.top());
    cards
        .into_iter()
        .filter(|card| (card.top() - top).abs() < 1.0)
        .collect()
}

#[test]
fn the_page_keeps_its_padding_from_the_window_edges() {
    let harness = uploads_harness(1_280.0);

    let title = harness.get_by_label("Uploads").rect();
    assert!(
        title.left() >= 36.0 && title.top() >= 28.0,
        "title at {title:?}"
    );
    for card in header_cards(&harness) {
        assert!(card.left() >= 36.0, "a card touches the edge: {card:?}");
    }
}

#[test]
fn the_files_title_sits_above_the_file_card() {
    let harness = uploads_harness(1_280.0);

    let title = harness.get_by_label("Files").rect();
    let row = harness
        .get_by_role_and_label(Role::Button, "notes.txt")
        .rect();
    let card = card_rects(&harness)
        .into_iter()
        .find(|card| card.contains_rect(row))
        .expect("the file card");
    assert!(
        title.bottom() <= card.top(),
        "the title is beside the card, not above it: {title:?} {card:?}"
    );
}

#[test]
fn the_file_card_fills_the_height_of_the_details_panel() {
    let harness = uploads_harness(1_280.0);

    let row = harness
        .get_by_role_and_label(Role::Button, "notes.txt")
        .rect();
    let step = harness.get_by_label("Sending to Telegram").rect();
    let cards = card_rects(&harness);
    let list = cards
        .iter()
        .find(|card| card.contains_rect(row))
        .expect("the file card");
    let details = cards
        .iter()
        .find(|card| card.contains_rect(step))
        .expect("the details card");
    assert!(
        (list.bottom() - details.bottom()).abs() <= 2.0,
        "the file card stops short of the details: {list:?} {details:?}"
    );
    assert!(
        (list.width() - 300.0).abs() <= 6.0,
        "the file card is not one column wide: {list:?}"
    );
}

#[test]
fn the_header_cards_share_one_height() {
    for width in [860.0, 1_280.0] {
        let harness = uploads_harness(width);
        let cards = header_cards(&harness);
        assert_eq!(cards.len(), 3, "{width}: {cards:?}");
        let first = cards[0].height();
        for card in &cards {
            assert!(
                (card.height() - first).abs() <= 1.0,
                "{width}: the header cards differ in height: {cards:?}"
            );
        }
    }
}

#[test]
fn the_ring_and_its_text_are_centred_together_in_the_card() {
    let mut state = UploadsState::default();
    let mut moving = parts(7, "moving.bin", UploadFileState::Sending, 4, 2, 1);
    moving.size = 4_800_000_000;
    moving.bytes_sent = 1_300_000_000;
    state.files.insert(("d1".into(), 7), moving);
    state.selected = Some(("d1".into(), 7));
    let harness = harness_with(1_280.0, state);

    let ring_card = header_cards(&harness)[0];
    let top = harness.get_by_label("All in progress").rect().top();
    let bottom = harness.get_by_label("1.3 of 4.8 GB").rect().bottom();
    assert!(
        ((top + bottom) / 2.0 - ring_card.center().y).abs() <= 8.0,
        "the ring text is not centred on the ring: {top} to {bottom} in {ring_card:?}"
    );
}

#[test]
fn the_small_text_is_at_least_thirteen_pixels() {
    let harness = uploads_harness(1_280.0);

    // Lines of 13 and 14 px text are about 16 and 17 px tall; the old 10 px text was about 13 px.
    for (label, min_height) in [
        ("1 of 4 parts · 1.6 MB/s", 15.0),
        ("waiting", 15.0),
        ("Last 5 minutes", 14.0),
        ("Confirmed part", 14.0),
        ("All in progress", 14.0),
    ] {
        let height = harness.get_by_label(label).rect().height();
        assert!(height >= min_height, "{label} is too small: {height} px");
    }
}

/// Every circle on the page, including those inside groups of shapes.
fn circles_in(shape: &egui::Shape, out: &mut Vec<egui::epaint::CircleShape>) {
    match shape {
        egui::Shape::Circle(circle) => out.push(*circle),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| circles_in(shape, out)),
        _ => {}
    }
}

/// The distance between two colours, channel by channel.
fn colour_distance(a: Color32, b: Color32) -> f32 {
    let channel = |x: u8, y: u8| f32::from(x) - f32::from(y);
    (channel(a.r(), b.r()).powi(2) + channel(a.g(), b.g()).powi(2) + channel(a.b(), b.b()).powi(2))
        .sqrt()
}

#[test]
fn the_arc_has_a_point_every_degree_and_more_points_for_a_longer_sweep() {
    let center = Pos2::new(66.0, 66.0);
    let radius = 59.0;
    let quarter = arc_geometry(center, radius, std::f32::consts::FRAC_PI_2);
    let three_quarters = arc_geometry(center, radius, 3.0 * std::f32::consts::FRAC_PI_2);

    assert!(
        three_quarters.points.len() >= 3 * quarter.points.len() - 3,
        "the point count follows the sweep: {} points for 90 degrees, {} for 270",
        quarter.points.len(),
        three_quarters.points.len()
    );
    for arc in [&quarter, &three_quarters] {
        for pair in arc.points.windows(2) {
            let from = (pair[0] - center).angle();
            let to = (pair[1] - center).angle();
            let step = (to - from).rem_euclid(std::f32::consts::TAU);
            let step = step.min(std::f32::consts::TAU - step).to_degrees();
            assert!(
                step <= ARC_DEGREES_PER_POINT + 1e-3,
                "a gap of {step} degrees between two points"
            );
        }
    }
}

#[test]
fn both_round_caps_are_drawn_at_the_start_and_the_end_of_the_arc() {
    let tones = Tones::for_theme(egui::Theme::Dark);
    let batch = Batch {
        sent_bytes: 45,
        total_bytes: 100,
        active: 1,
        ..Batch::default()
    };
    let mut harness = Harness::builder()
        .with_size(vec2(200.0, 200.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui(|ui| progress_ring(ui, &tones, &batch, RING_SIZE));
    harness.run();

    let mut circles = Vec::new();
    harness
        .output()
        .shapes
        .iter()
        .for_each(|clipped| circles_in(&clipped.shape, &mut circles));
    let track = circles
        .iter()
        .find(|circle| circle.stroke.width == RING_STROKE)
        .expect("the track");
    // The track circle is drawn outside its radius, so its ring is centred half a stroke out.
    let (center, radius) = (track.center, track.radius + RING_STROKE / 2.0);
    let sweep = std::f32::consts::TAU * 0.45;
    for (end, angle) in [
        ("start", -std::f32::consts::FRAC_PI_2),
        ("end", -std::f32::consts::FRAC_PI_2 + sweep),
    ] {
        let cap = Pos2::new(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        );
        assert!(
            circles.iter().any(|circle| circle.fill == tones.accent
                && circle.radius == RING_STROKE / 2.0
                && (circle.center - cap).length() < 0.5),
            "no round cap at the {end} of the arc, expected near {cap:?}"
        );
    }
}

#[test]
fn the_monotone_curve_stays_within_the_values_of_its_neighbours() {
    let values: [f32; 7] = [0.0, 0.8, 0.1, 0.9, 0.4, 0.4, 0.0];
    let per_segment = 10;
    let curve = monotone_curve(&values, per_segment);

    assert_eq!(curve.len(), (values.len() - 1) * per_segment + 1);
    for (segment, pair) in values.windows(2).enumerate() {
        let (low, high) = (pair[0].min(pair[1]), pair[0].max(pair[1]));
        for value in &curve[segment * per_segment..=(segment + 1) * per_segment] {
            assert!(
                *value >= low - 1e-5 && *value <= high + 1e-5,
                "{value} overshoots the neighbours {low} and {high}"
            );
        }
    }
    assert!(
        curve.iter().all(|value| *value >= 0.0),
        "the curve dips below zero"
    );
}

#[test]
fn a_step_rises_over_a_bucket_without_a_vertical_segment() {
    let step: [f32; 8] = [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
    let curve = monotone_curve(&step, CHART_SUBSAMPLES);

    // A curve that starts and ends flat climbs at most 1.5 times the step over one bucket, so no
    // sample may jump by more than that share of one bucket.
    let largest_jump = curve
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        largest_jump <= 1.5 / CHART_SUBSAMPLES as f32 + 1e-4,
        "the step is a cliff: one sample jumps {largest_jump}"
    );
    let rising = curve
        .iter()
        .filter(|value| **value > 0.05 && **value < 0.95)
        .count();
    assert!(
        rising >= CHART_SUBSAMPLES / 2,
        "the rise covers only {rising} samples"
    );
}

#[test]
fn the_ring_track_is_softer_than_the_arc() {
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let tones = Tones::for_theme(theme);
        assert!(
            colour_distance(tones.track, tones.card) < colour_distance(tones.accent, tones.card),
            "{theme:?}: the track contrasts with the card as much as the arc does"
        );
    }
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
fn cancel_upload_request_carries_the_selected_node_and_publication() {
    let now = std::time::Instant::now();
    let mut model = Model::new(UiPrefs::default(), Default::default(), now, 120);
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
    let mut upload = file(UploadFileState::Sending);
    upload.publication_id = [0x2A; 16];
    model.uploads.files.insert(("d1".into(), 7), upload);

    model.act(Action::CancelUploadExact {
        drive: "d1".into(),
        node: 7,
        path: "/notes.txt".into(),
        publication_id: [0x2A; 16],
    });

    let request = model
        .take_requests()
        .into_iter()
        .map(|(_, request)| request)
        .find(|request| {
            matches!(
                request,
                telefs_ipc::protocol::RequestBody::CancelUploadExact { .. }
            )
        })
        .expect("the selected upload should send a cancel request");
    let request = serde_json::to_value(request).unwrap();
    assert_eq!(request["node"], 7);
    assert_eq!(request["publication_id"], serde_json::json!(vec![0x2A; 16]));
}

#[test]
fn canceling_a_paused_upload_sends_the_exact_ipc_request() {
    let now = std::time::Instant::now();
    let mut model = Model::new(UiPrefs::default(), Default::default(), now, 120);
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
    let publication_id = [0x2A; 16];
    let mut upload = file(UploadFileState::Paused);
    upload.publication_id = publication_id;
    model.uploads.files.insert(("d1".into(), 7), upload);

    model.act(Action::CancelUploadExact {
        drive: "d1".into(),
        node: 7,
        path: "/notes.txt".into(),
        publication_id,
    });

    assert!(model.take_requests().iter().any(|(_, request)| matches!(
        request,
        telefs_ipc::protocol::RequestBody::CancelUploadExact {
            drive, path, node, publication_id: sent_id
        } if drive == "d1" && path == "/notes.txt" && *node == 7 && *sent_id == publication_id
    )));
}

#[test]
fn clicking_cancel_during_pausing_sends_the_selected_publication() {
    let publication_id = [0x2A; 16];
    let mut state = sample_state();
    let upload = state.files.get_mut(&("d1".into(), 7)).unwrap();
    upload.state = UploadFileState::Pausing;
    upload.publication_id = publication_id;
    let actions = Rc::new(RefCell::new(Vec::new()));
    let captured = Rc::clone(&actions);
    let mut harness = Harness::builder()
        .with_size(vec2(1_280.0, 1_000.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui_state(
            move |ui, state: &mut UploadsState| {
                captured.borrow_mut().extend(render(
                    ui,
                    state,
                    &[],
                    120_000,
                    0,
                    0,
                    WriteMode::SaveSsd,
                ));
            },
            state,
        );
    harness.run_steps(10);
    harness
        .get_by_role_and_label(Role::Button, "Cancel upload")
        .click();
    harness.run();

    let action = actions.borrow_mut().pop().expect("cancel button action");
    assert!(matches!(
        &action,
        Action::CancelUploadExact {
            drive,
            node,
            path,
            publication_id: sent_id,
        } if drive == "d1" && *node == 7 && path == "/notes.txt" && *sent_id == publication_id
    ));
    let now = std::time::Instant::now();
    let mut model = Model::new(UiPrefs::default(), Default::default(), now, 120);
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
    let mut upload = file(UploadFileState::Pausing);
    upload.publication_id = publication_id;
    model.uploads.files.insert(("d1".into(), 7), upload);
    model.act(action);

    assert!(model.take_requests().iter().any(|(_, request)| matches!(
        request,
        telefs_ipc::protocol::RequestBody::CancelUploadExact {
            drive, path, node, publication_id: sent_id
        } if drive == "d1" && path == "/notes.txt" && *node == 7 && *sent_id == publication_id
    )));
}

#[test]
fn pause_upload_actions_send_identity_scoped_ipc_requests() {
    let now = std::time::Instant::now();
    let mut model = Model::new(UiPrefs::default(), Default::default(), now, 120);
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
    let publication_id = [0x2A; 16];
    let mut upload = file(UploadFileState::Sending);
    upload.publication_id = publication_id;
    model.uploads.files.insert(("d1".into(), 7), upload);

    model.act(Action::SetUploadPaused {
        drive: "d1".into(),
        node: 7,
        path: "/notes.txt".into(),
        publication_id,
        paused: true,
    });
    assert!(model.take_requests().iter().any(|(_, request)| matches!(
        request,
        telefs_ipc::protocol::RequestBody::SetUploadPaused {
            drive, path, node, publication_id: sent_id, paused: true
        } if drive == "d1" && path == "/notes.txt" && *node == 7 && *sent_id == publication_id
    )));

    model.act(Action::PauseAllUploads {
        drive: Some("d1".into()),
    });
    assert!(model.take_requests().iter().any(|(_, request)| matches!(
        request,
        telefs_ipc::protocol::RequestBody::PauseAllUploads { drive: Some(drive) }
            if drive == "d1"
    )));
}

#[test]
fn reconnect_makes_a_paused_upload_resumable_after_a_lost_pause_reply() {
    let now = std::time::Instant::now();
    let mut model = Model::new(UiPrefs::default(), Default::default(), now, 120);
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
    model.page = Page::Uploads;

    model
        .uploads
        .files
        .insert(("d1".into(), 7), file(UploadFileState::Sending));

    model.act(Action::SetUploadPaused {
        drive: "d1".into(),
        node: 7,
        path: "/notes.txt".into(),
        publication_id: [1; 16],
        paused: true,
    });
    let _ = model.take_requests();

    model.handle(Incoming::Disconnected {
        reason: "event pipe closed".into(),
    });

    model.handle(Incoming::Connected);
    let upload_progress_tag = model
        .take_requests()
        .into_iter()
        .find_map(|(tag, request)| {
            matches!(
                request,
                telefs_ipc::protocol::RequestBody::UploadProgress { drive: None }
            )
            .then_some(tag)
        })
        .expect("reconnect should refresh upload progress");

    let paused = file(UploadFileState::Paused);
    model.handle(Incoming::Reply {
        tag: upload_progress_tag,
        result: Ok(ResponseBody::UploadProgress {
            drives: vec![drive("d1", vec![paused])],
        }),
    });

    let harness = harness_with(1_280.0, model.uploads);
    let resume_buttons = harness
        .query_all_by_label("Resume upload")
        .filter(|node| node.accesskit_node().role() == Role::Button)
        .count();
    assert_eq!(
        resume_buttons, 1,
        "the refreshed paused upload should be resumable after its old request was dropped"
    );
}

#[test]
fn a_late_cancel_response_does_not_mark_a_new_publication_cancelled() {
    let mut state = super::UploadsState::default();
    let mut current = file(UploadFileState::Sending);
    current.publication_id = [0x33; 16];
    state.files.insert(("d1".into(), 7), current);

    state.mark_cancelled_if_current("d1", 7, [0x2A; 16], 2_000);

    let current = &state.files[&(String::from("d1"), 7)];
    assert_eq!(current.publication_id, [0x33; 16]);
    assert_eq!(current.state, UploadFileState::Sending);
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

#[test]
fn the_idle_ring_and_its_caption_are_centred_in_their_card() {
    for width in [860.0, 1_160.0, 1_280.0] {
        let harness = harness_with(width, UploadsState::default());
        let card = header_cards(&harness)[0];
        let caption = harness.get_by_label("Nothing uploading").rect();
        assert!(
            (caption.center().x - card.center().x).abs() <= 2.0,
            "{width}: the caption is not centred under the ring: {caption:?} in {card:?}"
        );
        let mut circles = Vec::new();
        harness
            .output()
            .shapes
            .iter()
            .for_each(|clipped| circles_in(&clipped.shape, &mut circles));
        let ring = circles
            .iter()
            .find(|circle| circle.stroke.width == RING_STROKE)
            .expect("the idle ring");
        assert!(
            (ring.center.x - card.center().x).abs() <= 2.0,
            "{width}: the ring is not centred in its card: {} in {card:?}",
            ring.center.x
        );
    }
}

#[test]
fn the_file_list_and_the_details_share_one_top_edge_under_one_files_heading() {
    let harness = uploads_harness(1_280.0);

    let title = harness.get_by_label("Files").rect();
    let row = harness
        .get_by_role_and_label(Role::Button, "notes.txt")
        .rect();
    let step = harness.get_by_label("Sending to Telegram").rect();
    let cards = card_rects(&harness);
    let list = cards
        .iter()
        .find(|card| card.contains_rect(row))
        .expect("the file card");
    let details = cards
        .iter()
        .find(|card| card.contains_rect(step))
        .expect("the details card");
    assert!(
        (list.top() - details.top()).abs() <= 1.0,
        "the file card and the details start at different heights: {list:?} {details:?}"
    );
    assert!(
        title.bottom() <= list.top().min(details.top()),
        "the Files heading is not above both columns: {title:?}"
    );
}

#[test]
fn an_empty_file_list_and_an_empty_details_card_match_in_height_and_top() {
    let harness = harness_with(1_280.0, UploadsState::default());

    let cards = card_rects(&harness);
    let list = cards
        .iter()
        .find(|card| card.contains_rect(harness.get_by_label("No uploads yet").rect()))
        .expect("the empty file card");
    let details = cards
        .iter()
        .find(|card| card.contains_rect(harness.get_by_label("No file selected").rect()))
        .expect("the empty details card");
    assert!(
        (list.top() - details.top()).abs() <= 1.0,
        "{list:?} {details:?}"
    );
    assert!(
        (list.height() - details.height()).abs() <= 1.0,
        "the empty cards differ in height: {list:?} {details:?}"
    );
}

#[test]
fn the_activity_tile_labels_show_every_line_of_their_text_in_portuguese() {
    crate::i18n::set_lang(Lang::PtBr);
    for width in [860.0, 1_160.0] {
        let harness = harness_with(width, UploadsState::default());
        for label in [
            "In flight parts",
            "Queued parts",
            "Confirmed today",
            "Retrying",
        ] {
            let text = tr(label).into_owned();
            let rect = harness.get_by_label(&text).rect();
            let (natural, line) = harness.ctx.fonts_mut(|fonts| {
                let galley = fonts.layout_no_wrap(
                    text.clone(),
                    egui::FontId::proportional(TEXT_TILE),
                    Color32::WHITE,
                );
                (galley.size().x, galley.size().y)
            });
            // The text wraps to as many lines as its width needs; every line must be drawn.
            let lines = (natural / rect.width().max(1.0)).ceil().max(1.0);
            assert!(
                rect.height() + 0.5 >= lines * line,
                "{width}: \"{text}\" is cut: {} lines need {} px, the label is {rect:?}",
                lines,
                lines * line
            );
        }
    }
}

#[test]
fn every_activity_tile_has_the_same_spacing_from_its_label_to_its_value() {
    crate::i18n::set_lang(Lang::PtBr);
    let tones = Tones::for_theme(egui::Theme::Dark);
    for width in [900.0, 1_160.0, 1_280.0] {
        let harness = harness_with(width, UploadsState::default());
        let tiles = tile_rects(&harness, tones.tile);
        let values: Vec<egui::Rect> = harness
            .get_all_by_label("0")
            .map(|node| node.rect())
            .collect();
        assert_eq!((tiles.len(), values.len()), (4, 4), "{width}");
        let mut gaps = Vec::new();
        let mut below = Vec::new();
        for (tile, label) in tiles.iter().zip([
            "Partes em envio",
            "Partes na fila",
            "Confirmados hoje",
            "Tentando novamente",
        ]) {
            let label = harness.get_by_label(label).rect();
            let value = values
                .iter()
                .find(|value| tile.contains_rect(**value))
                .expect("the value of a tile");
            gaps.push(value.top() - label.bottom());
            below.push(tile.bottom() - value.bottom());
        }
        for (name, list) in [("label to value", &gaps), ("value to tile bottom", &below)] {
            let (low, high) = list.iter().fold((f32::MAX, f32::MIN), |(low, high), x| {
                (low.min(*x), high.max(*x))
            });
            assert!(
                high - low <= 1.0,
                "{width}: the {name} spacing differs between tiles: {list:?}"
            );
        }
    }
}

#[test]
fn a_single_sample_only_changes_its_bucket() {
    let mut buckets = vec![None; BUCKETS];
    buckets[BUCKETS - 1] = Some(1_000_000);

    let profile = speed_profile(&buckets);

    assert!(profile[..BUCKETS - 1].iter().all(|value| *value == 0.0));
    assert_eq!(profile[BUCKETS - 1], 1.0);
}

#[test]
fn a_new_peak_rescales_earlier_bars_within_the_window() {
    let earlier = speed_profile(&[Some(1_000_000)]);
    let with_peak = speed_profile(&[Some(1_000_000), Some(10_000_000)]);

    assert_eq!(earlier[0], 1.0, "the sole rate is the window peak");
    assert_eq!(
        with_peak[0], 0.0,
        "the new average puts the old rate below the floor"
    );
    assert_eq!(with_peak[1], 1.0, "the new peak is the window ceiling");
}

#[test]
fn an_idle_chart_is_a_flat_line_on_the_baseline() {
    let profile = speed_profile(&vec![None; BUCKETS]);
    let plot = Rect::from_min_max(Pos2::new(0.0, 10.0), Pos2::new(300.0, 74.0));

    let points = chart_points(&profile, plot);

    assert!(
        points.iter().all(|point| point.y == plot.bottom()),
        "zero is not on the baseline: {:?}",
        points.iter().find(|point| point.y != plot.bottom())
    );
}

#[test]
fn a_steady_rate_fills_the_relative_scale() {
    let buckets = vec![Some(4_000_000); BUCKETS];

    let profile = speed_profile(&buckets);

    assert!(
        profile.iter().all(|value| (*value - 1.0).abs() < 1e-6),
        "the steady rate is not flat at the window peak: {profile:?}"
    );
}

/// The progress ring drawn by egui, rasterised on the CPU at `ppp` pixels per point: the card
/// colour first, then every mesh over it. Only flat-coloured meshes (no text) matter here.
struct Raster {
    size: usize,
    pixels: Vec<[f32; 4]>,
}

fn rasterise_ring(batch: &Batch, ppp: f32) -> (Raster, Pos2) {
    let tones = Tones::for_theme(egui::Theme::Dark);
    let harness = Harness::builder()
        .with_size(vec2(160.0, 160.0))
        .with_pixels_per_point(ppp)
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui(|ui| progress_ring(ui, &tones, batch, RING_SIZE));
    let mut circles = Vec::new();
    harness
        .output()
        .shapes
        .iter()
        .for_each(|clipped| circles_in(&clipped.shape, &mut circles));
    let center = circles
        .iter()
        .find(|circle| circle.stroke.width == RING_STROKE)
        .expect("the track")
        .center;
    let shapes = harness.output().shapes.clone();
    let size = (160.0 * ppp) as usize;
    let mut raster = Raster {
        size,
        pixels: vec![[27.0 / 255.0, 27.0 / 255.0, 27.0 / 255.0, 1.0]; size * size],
    };
    for clipped in harness.ctx.tessellate(shapes, ppp) {
        let egui::epaint::Primitive::Mesh(mesh) = clipped.primitive else {
            continue;
        };
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let v = [
                mesh.vertices[triangle[0] as usize],
                mesh.vertices[triangle[1] as usize],
                mesh.vertices[triangle[2] as usize],
            ];
            raster.fill(v, ppp);
        }
    }
    (raster, center)
}

impl Raster {
    fn fill(&mut self, v: [egui::epaint::Vertex; 3], ppp: f32) {
        let p = v.map(|vertex| vertex.pos * ppp);
        let area = (p[1].x - p[0].x) * (p[2].y - p[0].y) - (p[2].x - p[0].x) * (p[1].y - p[0].y);
        if area.abs() < 1e-6 {
            return;
        }
        let low_x = p
            .iter()
            .map(|q| q.x)
            .fold(f32::MAX, f32::min)
            .floor()
            .max(0.0) as usize;
        let low_y = p
            .iter()
            .map(|q| q.y)
            .fold(f32::MAX, f32::min)
            .floor()
            .max(0.0) as usize;
        let high_x =
            (p.iter().map(|q| q.x).fold(f32::MIN, f32::max).ceil() as usize).min(self.size);
        let high_y =
            (p.iter().map(|q| q.y).fold(f32::MIN, f32::max).ceil() as usize).min(self.size);
        for y in low_y..high_y {
            for x in low_x..high_x {
                let at = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                let w0 =
                    ((p[1].x - at.x) * (p[2].y - at.y) - (p[2].x - at.x) * (p[1].y - at.y)) / area;
                let w1 =
                    ((p[2].x - at.x) * (p[0].y - at.y) - (p[0].x - at.x) * (p[2].y - at.y)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let mut src = [0.0_f32; 4];
                for (weight, vertex) in [w0, w1, w2].iter().zip(&v) {
                    let c = vertex.color;
                    for (out, channel) in src.iter_mut().zip([c.r(), c.g(), c.b(), c.a()]) {
                        *out += weight * f32::from(channel) / 255.0;
                    }
                }
                let dst = &mut self.pixels[y * self.size + x];
                for channel in 0..4 {
                    dst[channel] = src[channel] + dst[channel] * (1.0 - src[3]);
                }
            }
        }
    }

    /// Pixels that are mostly the accent colour (blue), as (radius in points, angle in
    /// degrees from the ring's centre) of the pixel centres.
    fn polar(&self, center: Pos2, ppp: f32, blue: bool) -> Vec<(f32, f32)> {
        let mut out = Vec::new();
        for y in 0..self.size {
            for x in 0..self.size {
                let pixel = self.pixels[y * self.size + x];
                let is_blue = pixel[2] > 0.6;
                // Anything that is not the card colour: the track or the arc.
                let is_ink = (pixel[2] - 27.0 / 255.0).abs() > 0.06;
                if (blue && is_blue) || (!blue && is_ink) {
                    let d = Pos2::new((x as f32 + 0.5) / ppp, (y as f32 + 0.5) / ppp) - center;
                    out.push((d.length(), d.y.atan2(d.x).to_degrees()));
                }
            }
        }
        out
    }
}

/// (least, greatest) radius of the pixels within a degree of `angle`.
fn radial_extent(pixels: &[(f32, f32)], angle: f32) -> (f32, f32) {
    let radii: Vec<f32> = pixels
        .iter()
        .filter(|(radius, at)| *radius > 30.0 && (at - angle).abs() <= 1.0)
        .map(|(radius, _)| *radius)
        .collect();
    (
        radii.iter().copied().fold(f32::MAX, f32::min),
        radii.iter().copied().fold(f32::MIN, f32::max),
    )
}

#[test]
fn the_five_percent_arc_is_a_clean_segment_on_the_track() {
    const PPP: f32 = 4.0;
    let batch = Batch {
        sent_bytes: 5,
        total_bytes: 100,
        active: 1,
        ..Batch::default()
    };
    let (raster, center) = rasterise_ring(&batch, PPP);
    // The "5%" in the middle is white text, not part of the ring.
    let blue: Vec<_> = raster
        .polar(center, PPP, true)
        .into_iter()
        .filter(|(radius, _)| *radius > 30.0)
        .collect();
    let ink = raster.polar(center, PPP, false);
    let pixel = 1.0 / PPP;
    let radius = (RING_SIZE - RING_STROKE) / 2.0;
    let (inner, outer) = (radius - RING_STROKE / 2.0, radius + RING_STROKE / 2.0);

    // The track's own thickness, far from the arc.
    let (track_in, track_out) = radial_extent(&ink, 90.0);
    let track = track_out - track_in;
    assert!(
        (track - RING_STROKE).abs() <= pixel * 1.5,
        "the track is {track} pt thick ({track_in}..{track_out})"
    );
    // The arc, at the middle of its sweep: as thick as the track, on the same circle.
    let middle = -90.0 + 0.05 * 360.0 / 2.0;
    let (arc_in, arc_out) = radial_extent(&blue, middle);
    assert!(
        ((arc_out - arc_in) - track).abs() <= pixel
            && (arc_in - track_in).abs() <= pixel
            && (arc_out - track_out).abs() <= pixel,
        "the arc spans {arc_in}..{arc_out} pt, the track {track_in}..{track_out} pt"
    );
    // No blue pixel outside the track's ring, caps included.
    let (least, greatest) = blue
        .iter()
        .fold((f32::MAX, f32::MIN), |(low, high), (r, _)| {
            (low.min(*r), high.max(*r))
        });
    assert!(
        least >= inner - pixel / 2.0 && greatest <= outer + pixel / 2.0,
        "blue pixels reach {least}..{greatest} pt, outside the ring {inner}..{outer} pt"
    );
    // The two round caps are the same: each reaches half a stroke past its end of the sweep,
    // measured along the centre line.
    let (first, last) = blue
        .iter()
        .fold((f32::MAX, f32::MIN), |(low, high), (_, at)| {
            (low.min(*at), high.max(*at))
        });
    let along = |degrees: f32| degrees.to_radians() * radius;
    let start_cap = along(-90.0 - first);
    let end_cap = along(last - (-90.0 + 0.05 * 360.0));
    assert!(
        (start_cap - end_cap).abs() <= pixel * 2.0
            && (start_cap - RING_STROKE / 2.0).abs() <= pixel * 2.0,
        "the caps reach {start_cap} and {end_cap} pt past the arc, a half stroke is {}",
        RING_STROKE / 2.0
    );
}

#[test]
fn a_wrapped_tile_label_is_left_aligned_and_not_stretched() {
    crate::i18n::set_lang(Lang::PtBr);
    let harness = harness_with(860.0, UploadsState::default());

    let text = tr("Retrying").into_owned();
    let rect = harness.get_by_label(&text).rect();
    let widest_word = harness.ctx.fonts_mut(|fonts| {
        text.split(' ')
            .map(|word| {
                fonts
                    .layout_no_wrap(
                        word.to_owned(),
                        egui::FontId::proportional(TEXT_TILE),
                        Color32::WHITE,
                    )
                    .size()
                    .x
            })
            .fold(0.0_f32, f32::max)
    });
    assert!(
        rect.width() <= widest_word + 1.0,
        "\"{text}\" is stretched to {} px across its line, the widest word is {widest_word} px",
        rect.width()
    );
}

/// The count tiles of the activity card, by their fill and corner radius.
fn tile_rects(harness: &Harness<'static, UploadsState>, fill: Color32) -> Vec<egui::Rect> {
    fn walk(shape: &egui::Shape, fill: Color32, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect)
                if rect.fill == fill
                    && rect.corner_radius == egui::CornerRadius::same(TILE_RADIUS) =>
            {
                out.push(rect.rect);
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, fill, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    harness
        .output()
        .shapes
        .iter()
        .for_each(|clipped| walk(&clipped.shape, fill, &mut out));
    out
}

#[test]
fn the_activity_tiles_in_a_row_are_as_tall_as_each_other() {
    crate::i18n::set_lang(Lang::PtBr);
    let tones = Tones::for_theme(egui::Theme::Dark);
    for width in [860.0, 1_160.0, 1_280.0] {
        let harness = harness_with(width, UploadsState::default());
        let tiles = tile_rects(&harness, tones.tile);
        assert_eq!(tiles.len(), 4, "{width}: {tiles:?}");
        let heights: Vec<f32> = tiles.iter().map(|tile| tile.height()).collect();
        let first = heights[0];
        assert!(
            heights.iter().all(|height| (height - first).abs() <= 1.0),
            "{width}: the tiles differ in height: {heights:?}"
        );
    }
}

fn moving_state() -> UploadsState {
    let mut state = UploadsState::default();
    let mut moving = parts(7, "moving.bin", UploadFileState::Sending, 4, 2, 1);
    moving.size = 4_800_000_000;
    moving.bytes_sent = 1_300_000_000;
    state.files.insert(("d1".into(), 7), moving);
    state.selected = Some(("d1".into(), 7));
    state.history.push(sample(120_000, 1_000_000), 120_000);
    state
}

#[test]
fn the_speed_and_activity_cards_start_on_one_line_and_end_on_one_line() {
    for name in ["idle", "moving"] {
        for width in [860.0, 1_160.0, 1_280.0] {
            let state = if name == "idle" {
                UploadsState::default()
            } else {
                moving_state()
            };
            let harness = harness_with(width, state);
            let speed = harness.get_by_label("Speed").rect();
            let activity = harness.get_by_label("Activity").rect();
            assert!(
                (speed.top() - activity.top()).abs() <= 1.0,
                "{name} {width}: Speed starts at {} but Activity at {}",
                speed.top(),
                activity.top()
            );
            let caption = harness.get_by_label("Last 5 minutes").rect();
            let failed = harness.get_by_label("Failed").rect();
            let failed_value = harness.get_by_label("0 · 0 B").rect();
            let activity_bottom = failed.bottom().max(failed_value.bottom());
            assert!(
                (caption.bottom() - activity_bottom).abs() <= 1.0,
                "{name} {width}: the chart caption ends at {} but the Activity card at {activity_bottom}",
                caption.bottom()
            );
        }
    }
}

/// Every row of text drawn on the page, including inside groups of shapes.
fn text_rows_in(shape: &egui::Shape, out: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text) => out.extend(text.galley.rows.iter().map(|row| row.text())),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| text_rows_in(shape, out)),
        _ => {}
    }
}

#[test]
fn a_wrapped_label_never_starts_its_second_line_with_a_space() {
    crate::i18n::set_lang(Lang::PtBr);
    for width in (860..=1_300).step_by(10).map(|width| width as f32) {
        let harness = harness_with(width, UploadsState::default());
        let mut rows = Vec::new();
        for clipped in &harness.output().shapes {
            text_rows_in(&clipped.shape, &mut rows);
        }
        assert!(rows.iter().any(|row| row.contains("hoje")), "{width}");
        for row in rows {
            assert!(
                !row.starts_with(char::is_whitespace),
                "{width}: a line of text starts with a space: {row:?}"
            );
        }
    }
}

#[test]
fn the_empty_cards_centre_their_message() {
    for width in [860.0, 1_160.0, 1_280.0] {
        let harness = harness_with(width, UploadsState::default());
        let cards = card_rects(&harness);
        for label in ["No uploads yet", "No file selected"] {
            let text = harness.get_by_label(label).rect();
            let card = cards
                .iter()
                .find(|card| card.contains_rect(text))
                .unwrap_or_else(|| panic!("{width}: no card holds {label:?}"));
            assert!(
                (text.center().x - card.center().x).abs() <= 1.5
                    && (text.center().y - card.center().y).abs() <= 1.5,
                "{width}: {label:?} at {text:?} is off the centre of {card:?}"
            );
        }
    }
}

#[test]
fn in_a_narrow_window_the_header_cards_stack_and_no_word_is_cut() {
    crate::i18n::set_lang(Lang::PtBr);
    // The page is about 600 px wide in the least window size.
    let harness = harness_with(620.0, moving_state());
    let mut rows = Vec::new();
    for clipped in &harness.output().shapes {
        text_rows_in(&clipped.shape, &mut rows);
    }
    for word in ["Confirmados hoje", "Tentando novamente", "Velocidade"] {
        assert!(
            rows.iter().any(|row| row.trim() == word),
            "\"{word}\" is cut or overlapped: {rows:?}"
        );
    }
    let cards = header_cards(&harness);
    assert_eq!(cards.len(), 1, "the header cards do not stack: {cards:?}");
}

#[test]
fn a_wide_ring_card_centres_the_ring_and_its_text_side_to_side() {
    let harness = harness_with(1_700.0, moving_state());
    let card = header_cards(&harness)[0];
    let mut circles = Vec::new();
    harness
        .output()
        .shapes
        .iter()
        .for_each(|clipped| circles_in(&clipped.shape, &mut circles));
    let ring = circles
        .iter()
        .find(|circle| circle.stroke.width == RING_STROKE)
        .expect("the ring");
    let left = ring.center.x - RING_SIZE / 2.0 - card.left();
    let text_right = ["All in progress", "1.3 of 4.8 GB"]
        .iter()
        .map(|label| harness.get_by_label(label).rect().right())
        .fold(0.0, f32::max);
    let right = card.right() - text_right;
    assert!(
        (left - right).abs() <= 3.0,
        "the ring and text sit {left} px from the left edge but {right} px from the right"
    );
}

#[test]
fn pausing_a_large_part_shows_pausing_until_it_is_confirmed() {
    let mut large = file(UploadFileState::Sending);
    large.part_size_bytes = 64 << 20;
    let mut state = UploadsState::default();
    state.update(vec![drive("d1", vec![large])], 120_000);

    state.mark_paused_if_current("d1", 7, [1; 16], true);
    let pausing = state.files.get(&(String::from("d1"), 7)).unwrap().clone();
    assert_eq!(pausing.state, UploadFileState::Pausing);
    assert_eq!(status_line(&pausing, 120_000), "Pausing...");
    assert_eq!(current_batch(state.files.values(), 120_000).active, 1);

    let harness = harness_with(1_280.0, state);
    assert_eq!(harness.query_all_by_label("Pause upload").count(), 0);
    assert_eq!(harness.query_all_by_label("Resume upload").count(), 0);
    assert!(harness.query_all_by_label("Pausing...").count() >= 1);
}

#[test]
fn the_speed_chart_tells_a_screen_reader_what_it_shows() {
    for (lang, expected, idle) in [
        (
            Lang::EnUs,
            "Upload speed chart, last 5 minutes: now 30.0 MB/s, average 20.0 MB/s, peak 30.0 MB/s.",
            "Upload speed chart, last 5 minutes: no uploads.",
        ),
        (
            Lang::PtBr,
            "Gráfico de velocidade de envio, últimos 5 minutos: agora 30,0 MB/s, média 20,0 MB/s, pico 30,0 MB/s.",
            "Gráfico de velocidade de envio, últimos 5 minutos: nenhum envio.",
        ),
    ] {
        set_lang(lang);
        let mut state = sample_state();
        state.history = SpeedHistory::default();
        state.history.push(sample(60_000, 10_000_000), 60_000);
        state.history.push(sample(120_000, 30_000_000), 120_000);
        let harness = harness_with(1_280.0, state);
        harness.get_by_role_and_label(egui::accesskit::Role::Image, expected);

        let mut state = sample_state();
        state.history = SpeedHistory::default();
        let harness = harness_with(1_280.0, state);
        harness.get_by_role_and_label(egui::accesskit::Role::Image, idle);
    }
    set_lang(Lang::EnUs);
}

#[test]
fn pause_all_is_not_offered_once_every_file_is_already_pausing() {
    let mut state = sample_state();
    state.files.get_mut(&("d1".into(), 7)).unwrap().state = UploadFileState::Pausing;
    let harness = harness_with(1_280.0, state);
    assert!(harness.query_by_label("Pause all").is_none());
}

#[test]
fn the_stacked_file_list_shows_several_rows() {
    let mut state = sample_state();
    for node in 8..14 {
        let mut upload = file(UploadFileState::Queued);
        upload.node = node;
        state.files.insert(("d1".into(), node), upload);
    }
    let harness = harness_with(600.0, state);
    let row = harness
        .query_all_by_label("notes.txt")
        .find(|node| node.accesskit_node().role() == Role::Button)
        .expect("a file row")
        .rect();
    let cards = card_rects(&harness);
    let list = cards
        .iter()
        .find(|card| card.contains_rect(row))
        .expect("the file card");
    assert!(
        list.height() >= 4.0 * row.height(),
        "barely any row is visible: card {list:?}, row {row:?}"
    );
}

#[test]
fn a_long_file_name_uses_the_width_of_the_details_panel() {
    let name = "holiday-2026-beach-and-mountains-full-length-final-cut.mp4";
    let mut state = sample_state();
    state.files.get_mut(&("d1".into(), 7)).unwrap().name = name.into();
    let harness = harness_with(900.0, state);
    let widest = harness
        .query_all_by_label(name)
        .filter(|node| node.accesskit_node().role() == Role::Label)
        .map(|node| node.rect().width())
        .fold(0.0_f32, f32::max);
    assert!(widest > 300.0, "the name is cut early: {widest}");
}

#[test]
fn sizes_use_one_decimal_mark_per_language() {
    crate::i18n::set_lang(Lang::PtBr);
    assert_eq!(crate::format::bytes(52_000_000_000), "52,0 GB");
    crate::i18n::set_lang(Lang::EnUs);
    assert_eq!(crate::format::bytes(52_000_000_000), "52.0 GB");
}

#[test]
fn the_uploads_tones_follow_the_chosen_accent() {
    use crate::settings::AccentChoice;
    let ctx = egui::Context::default();
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.set_theme(theme);
        crate::theme::set_accent(&ctx, AccentChoice::Green);
        let tones = Tones::current(&ctx);
        let palette = crate::theme::Palette::current(&ctx);
        assert_eq!(tones.accent, palette.accent, "{theme:?}");
        assert_eq!(tones.accent_soft, palette.accent_soft, "{theme:?}");
        assert_eq!(tones.selected_fill, palette.accent_soft, "{theme:?}");
        assert_eq!(tones.focus, palette.focus, "{theme:?}");
    }
}

#[test]
fn no_time_left_is_shown_however_steady_the_speed_is() {
    let mut state = UploadsState::default();
    let mut moving = file(UploadFileState::Sending);
    moving.size = 3_500_000_000;
    moving.bytes_sent = 0;
    state.files.insert(("d1".into(), moving.node), moving);
    state.selected = Some(("d1".into(), 7));
    for second in 0..=60_i64 {
        state
            .history
            .push(sample(second * 1_000, 10_000_000), 60_000);
    }
    let harness = timed_uploads_harness(state, 60_000);
    assert_eq!(harness.query_all_by_label_contains("min left").count(), 0);
}

/// Cancelled or deleted in Explorer: the agent stops listing it, so the window must too.
#[test]
fn a_file_no_longer_listed_keeps_no_active_row() {
    for active in [
        UploadFileState::Queued,
        UploadFileState::Sending,
        UploadFileState::Paused,
    ] {
        let mut state = UploadsState::default();
        state.update(vec![drive("d1", vec![file(active)])], 0);
        state.update(vec![drive("d1", Vec::new())], 1_000);
        assert!(state.files.is_empty(), "{active:?} stayed listed");
    }
}

#[test]
fn rows_cut_from_the_reply_still_count_in_the_overall_figures() {
    let mut done = parts(2, "done.bin", UploadFileState::Confirmed, 4, 4, 0);
    done.finished_at_ms = Some(0);
    let sending = file(UploadFileState::Sending);
    let mut state = UploadsState::default();
    state.update(vec![drive("d1", vec![sending.clone(), done])], 0);

    // the finished row, listed before, is now one of the rows cut
    let mut cut = drive("d1", vec![sending]);
    cut.omitted = UploadTotals {
        files: 3,
        active: 2,
        total_bytes: 3_000,
        sent_bytes: 1_100,
        finished_files: 1,
        finished_bytes: 1_000,
        queued_parts: 5,
        in_flight_parts: 3,
        retrying: 1,
    };
    state.update(vec![cut], 0);

    assert_eq!(
        state.totals(0),
        UploadTotals {
            files: 4,
            active: 3,
            total_bytes: 4_000,
            sent_bytes: 1_475,
            finished_files: 1,
            finished_bytes: 1_000,
            queued_parts: 7,
            in_flight_parts: 4,
            retrying: 1,
        }
    );

    state.drive_filter = Some("d2".into());
    assert_eq!(state.totals(0), UploadTotals::default());
}

#[test]
fn a_telegram_wait_is_shown_with_the_time_left_and_goes_when_it_ends() {
    set_lang(Lang::EnUs);
    let mut waiting = drive("d1", vec![]);
    waiting.telegram_wait_secs = 125;
    let mut state = UploadsState::default();
    state.update(vec![waiting, drive("d2", vec![])], 120_000);
    let line = "Telegram asked to wait: 2 min 5 s left";

    let mut harness = harness_with(860.0, state);
    assert!(
        harness
            .query_by_role_and_label(Role::Status, line)
            .is_some()
    );

    harness
        .state_mut()
        .update(vec![drive("d1", vec![])], 120_000);
    harness.run_steps(2);
    assert!(
        harness
            .query_by_role_and_label(Role::Status, line)
            .is_none()
    );
}

#[test]
fn a_failed_upload_says_why_and_offers_another_try() {
    set_lang(Lang::EnUs);
    let mut state = sample_state();
    let mut failed = file(UploadFileState::Failed);
    failed.error = Some("permanent storage error: FILE_PART_INVALID".into());
    state.files.insert(("d1".into(), 7), failed);
    let actions = Rc::new(RefCell::new(Vec::new()));
    let captured = actions.clone();
    let mut harness = Harness::builder()
        .with_size(vec2(1_280.0, 1_000.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui_state(
            move |ui, state: &mut UploadsState| {
                captured.borrow_mut().extend(render(
                    ui,
                    state,
                    &[],
                    120_000,
                    0,
                    0,
                    WriteMode::SaveSsd,
                ));
            },
            state,
        );
    harness.run_steps(10);

    let reason = "Telegram refused the operation: FILE_PART_INVALID";
    // once on the row, once in the details of the selected file
    harness.get_by_label(&format!("Failed: {reason}"));
    harness.get_by_label(reason);
    harness
        .get_by_role_and_label(Role::Button, "Try again")
        .click();
    harness.run();
    assert_eq!(
        actions.borrow().as_slice(),
        [Action::SetUploadPaused {
            drive: "d1".into(),
            node: 7,
            path: "/notes.txt".into(),
            publication_id: [1; 16],
            paused: false,
        }]
    );
}

#[test]
fn trying_a_failed_upload_again_reaches_the_agent() {
    let mut model = Model::new(
        UiPrefs::default(),
        Default::default(),
        std::time::Instant::now(),
        120,
    );
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
    model
        .uploads
        .files
        .insert(("d1".into(), 7), file(UploadFileState::Failed));
    model.act(Action::SetUploadPaused {
        drive: "d1".into(),
        node: 7,
        path: "/notes.txt".into(),
        publication_id: [1; 16],
        paused: false,
    });
    assert!(model.take_requests().iter().any(|(_, request)| matches!(
        request,
        telefs_ipc::protocol::RequestBody::SetUploadPaused { paused: false, .. }
    )));
}

/// Two packages of small files, 2500 files copied so far, none of them listed one by one.
fn packed_state() -> UploadsState {
    let pack = |number: u64, sent_files: u64| UploadPack {
        pack: number,
        number,
        of: 2,
        files: 1_000,
        bytes: 2_000_000,
        sent_files,
        sent_bytes: sent_files * 2_000,
        sending: 1_000 - sent_files,
        paused: 0,
        rows: 0,
    };
    let mut reply = drive("d1", Vec::new());
    reply.packs = vec![pack(1, 400), pack(2, 0)];
    reply.omitted = UploadTotals {
        files: 2_000,
        active: 1_600,
        total_bytes: 4_000_000,
        sent_bytes: 800_000,
        finished_files: 400,
        finished_bytes: 800_000,
        ..UploadTotals::default()
    };
    let mut state = UploadsState::default();
    state.update(vec![reply], 120_000);
    state
}

#[test]
fn small_files_show_one_row_per_package_with_received_and_sent() {
    let harness = uploads_harness_with(packed_state());
    harness.get_by_label("Package 1 of 2");
    harness.get_by_label("Package 2 of 2");
    harness.get_by_label("400 of 1000 files sent");
    harness.get_by_label("Received from Windows: 2000 files · 4.0 MB");
    harness.get_by_label("Sent: 400 files · 800.0 KB");

    set_lang(Lang::PtBr);
    let harness = uploads_harness_with(packed_state());
    harness.get_by_label("Pacote 1 de 2");
    harness.get_by_label("400 de 1000 arquivos enviados");
    harness.get_by_label("Recebido do Windows: 2000 arquivos · 4,0 MB");
    set_lang(Lang::EnUs);
}

#[test]
fn packaged_files_can_be_paused_and_cancelled_all_at_once() {
    let harness = uploads_harness_with(packed_state());
    harness.get_by_label("Pause all");
    harness.get_by_label("Cancel all");
    assert_eq!(packed_state().unsent_count(), 1_600);
}

#[test]
fn clicking_a_package_asks_for_its_files() {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&actions);
    let mut harness = Harness::builder()
        .with_size(vec2(1_280.0, 1_000.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui_state(
            move |ui, state: &mut UploadsState| {
                seen.borrow_mut()
                    .extend(render(ui, state, &[], 120_000, 0, 0, WriteMode::SaveSsd));
            },
            packed_state(),
        );
    harness.run_steps(10);
    let at = harness.get_by_label("Package 2 of 2").rect().center();
    click_at(&mut harness, at);
    assert!(
        actions.borrow().contains(&Action::OpenPack {
            drive: "d1".into(),
            pack: 2,
            offset: 0,
        }),
        "{:?}",
        actions.borrow()
    );
}

fn uploads_harness_with(state: UploadsState) -> Harness<'static, UploadsState> {
    harness_with(1_280.0, state)
}

/// A window on `state` that keeps what the clicks ask for.
fn acting_harness(
    state: UploadsState,
) -> (Harness<'static, UploadsState>, Rc<RefCell<Vec<Action>>>) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&actions);
    let mut harness = Harness::builder()
        .with_size(vec2(1_280.0, 1_000.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
        })
        .build_ui_state(
            move |ui, state: &mut UploadsState| {
                seen.borrow_mut()
                    .extend(render(ui, state, &[], 120_000, 0, 0, WriteMode::SaveSsd));
            },
            state,
        );
    harness.run_steps(10);
    (harness, actions)
}

/// The requests the window sends for what was clicked over `state`.
fn requests_for(state: UploadsState, actions: &[Action]) -> Vec<telefs_ipc::protocol::RequestBody> {
    let mut model = Model::new(
        UiPrefs::default(),
        Default::default(),
        std::time::Instant::now(),
        120,
    );
    model.connection = Connection::Online;
    model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
    model.uploads = state;
    for action in actions {
        model.act(action.clone());
    }
    model
        .take_requests()
        .into_iter()
        .map(|(_, request)| request)
        .collect()
}

/// The second package on screen, its one listed file paused.
fn paused_pack_state() -> UploadsState {
    let mut state = packed_state();
    for pack in state.packs.get_mut("d1").unwrap() {
        pack.paused = pack.sending;
        pack.sending = 0;
    }
    state.open_pack = Some(OpenPack {
        drive: "d1".into(),
        pack: 2,
        offset: 0,
        total: 1,
        files: vec![file(UploadFileState::Paused)],
    });
    state
}

#[test]
fn a_paused_package_can_be_resumed() {
    set_lang(Lang::EnUs);
    let (mut harness, actions) = acting_harness(paused_pack_state());
    harness
        .get_by_role_and_label(Role::Button, "Resume package")
        .click();
    harness.run();

    let sent = requests_for(paused_pack_state(), &actions.borrow());
    assert!(
        matches!(
            &sent[..],
            [telefs_ipc::protocol::RequestBody::ResumeUploadPack { drive, pack: 2 }] if drive == "d1"
        ),
        "{sent:?}"
    );
}

#[test]
fn a_paused_file_of_a_package_can_be_resumed() {
    set_lang(Lang::EnUs);
    let (mut harness, actions) = acting_harness(paused_pack_state());
    harness
        .get_by_role_and_label(Role::Button, "Resume upload")
        .click();
    harness.run();

    let sent = requests_for(paused_pack_state(), &actions.borrow());
    assert!(
        matches!(
            &sent[..],
            [telefs_ipc::protocol::RequestBody::SetUploadPaused {
                node: 7,
                paused: false,
                ..
            }]
        ),
        "{sent:?}"
    );
}

#[test]
fn pause_all_reaches_the_agent_when_there_are_only_packages() {
    set_lang(Lang::EnUs);
    let (mut harness, actions) = acting_harness(packed_state());
    harness
        .get_by_role_and_label(Role::Button, "Pause all")
        .click();
    harness.run();

    let sent = requests_for(packed_state(), &actions.borrow());
    assert!(
        matches!(
            &sent[..],
            [telefs_ipc::protocol::RequestBody::PauseAllUploads { drive: None }]
        ),
        "{sent:?}"
    );
}

#[test]
fn a_failed_packaged_file_is_not_counted_twice_in_what_is_listed() {
    set_lang(Lang::EnUs);
    let mut reply = drive("d1", vec![file(UploadFileState::Failed)]);
    reply.packs = vec![UploadPack {
        pack: 1,
        number: 1,
        of: 1,
        files: 3,
        rows: 1,
        ..UploadPack::default()
    }];
    // the other two files of the package, and five that are listed nowhere
    reply.omitted = UploadTotals {
        files: 7,
        ..UploadTotals::default()
    };
    let mut state = UploadsState::default();
    state.update(vec![reply], 120_000);

    let harness = uploads_harness_with(state);

    harness.get_by_label("5 more not listed");
}

#[test]
fn an_unmounted_drive_leaves_no_unsent_rows_behind() {
    let mut done = file(UploadFileState::Confirmed);
    done.node = 8;
    done.finished_at_ms = Some(1_000);
    let mut waiting = file(UploadFileState::Paused);
    waiting.node = 9;
    let mut state = UploadsState::default();
    state.update(
        vec![drive(
            "d1",
            vec![file(UploadFileState::Queued), done, waiting],
        )],
        2_000,
    );
    assert_eq!(state.unsent_count(), 2);

    // the agent lists mounted drives only
    state.update(vec![], 3_000);

    assert_eq!(state.unsent_count(), 0);
    assert_eq!(state.totals(3_000).active, 0);
    assert_eq!(
        state.files.keys().collect::<Vec<_>>(),
        [&("d1".to_string(), 8)]
    );
}

/// Every package paused, as after "Pause all".
fn all_paused_state() -> UploadsState {
    let mut state = packed_state();
    for pack in state.packs.get_mut("d1").unwrap() {
        pack.paused = pack.sending;
        pack.sending = 0;
    }
    state
}

#[test]
fn everything_paused_reads_paused_and_offers_to_resume() {
    set_lang(Lang::EnUs);
    let mut one_file = sample_state();
    one_file.files.get_mut(&("d1".into(), 7)).unwrap().state = UploadFileState::Paused;
    for state in [one_file, all_paused_state()] {
        let harness = uploads_harness_with(state);
        assert!(harness.query_by_label("Idle").is_none(), "reads stopped");
        assert!(harness.query_by_label("All in progress").is_none());
        assert!(harness.query_all_by_label("Paused").count() >= 2);
        harness.get_by_role_and_label(Role::Button, "Resume all");
    }
}

#[test]
fn resume_all_asks_the_agent_to_resume_every_drive() {
    set_lang(Lang::EnUs);
    let (mut harness, actions) = acting_harness(all_paused_state());
    harness
        .get_by_role_and_label(Role::Button, "Resume all")
        .click();
    harness.run();

    let sent = requests_for(all_paused_state(), &actions.borrow());
    assert_eq!(
        serde_json::to_value(&sent).unwrap(),
        serde_json::json!([{"type": "resume_all_uploads", "drive": null}])
    );
}

/// Every row of text painted, the ring's percentage included.
fn painted(harness: &Harness<'static, UploadsState>) -> Vec<String> {
    let mut rows = Vec::new();
    for clipped in &harness.output().shapes {
        text_rows_in(&clipped.shape, &mut rows);
    }
    rows
}

/// The ring must not give a share of a total that is still growing.
fn assert_no_overall_percent(state: UploadsState) {
    let harness = uploads_harness_with(state);
    let rows = painted(&harness);
    assert!(!rows.iter().any(|row| row.ends_with('%')), "{rows:?}");
    assert!(harness.query_by_label("All in progress").is_none());
    harness.get_by_label("Windows is still copying");
    harness.get_by_label("Received from Windows: 1 files · 1.0 KB");
    harness.get_by_label("Sent: 0 files · 375 B");
}

#[test]
fn no_overall_percent_while_windows_is_writing_a_file() {
    set_lang(Lang::EnUs);
    let mut reply = drive("d1", vec![file(UploadFileState::Sending)]);
    reply.stats.staged = 1;
    let mut state = UploadsState::default();
    state.update(vec![reply], 120_000);
    assert_no_overall_percent(state);
}

#[test]
fn no_overall_percent_while_new_files_keep_arriving() {
    set_lang(Lang::EnUs);
    // between two small files none is open: the growing count still says the copy goes on
    let reply = |omitted: u64| {
        let mut reply = drive("d1", vec![file(UploadFileState::Sending)]);
        reply.omitted.files = omitted;
        reply
    };
    let mut state = UploadsState::default();
    state.update(vec![reply(0)], 100_000);
    state.update(vec![reply(5)], 101_000);
    state.update(vec![reply(5)], 103_000);
    assert_no_overall_percent(state);
}

#[test]
fn the_percent_returns_once_windows_hands_nothing_more() {
    set_lang(Lang::EnUs);
    let reply = |files| drive("d1", files);
    let one = file(UploadFileState::Sending);
    let two = parts(8, "b.bin", UploadFileState::Queued, 4, 0, 0);
    let mut state = UploadsState::default();
    state.update(vec![reply(vec![one.clone()])], 100_000);
    state.update(vec![reply(vec![one.clone(), two.clone()])], 101_000);
    state.update(vec![reply(vec![one, two])], 120_000);
    let harness = uploads_harness_with(state);
    harness.get_by_label("All in progress");
    assert!(painted(&harness).iter().any(|row| row.ends_with('%')));
}

#[test]
fn a_package_bar_says_what_its_text_says() {
    set_lang(Lang::EnUs);
    let mut state = packed_state();
    let pack = &mut state.packs.get_mut("d1").unwrap()[1];
    (pack.sent_files, pack.sent_bytes) = (54, pack.bytes * 9 / 10);
    let harness = uploads_harness_with(state);
    harness.get_by_label("54 of 1000 files sent");
    let bars: Vec<_> = harness
        .query_all_by_role(Role::ProgressIndicator)
        .map(|bar| bar.accesskit_node().numeric_value())
        .collect();
    assert_eq!(bars, [Some(40.0), Some(5.0)]);
}

/// [`packed_state`] while Windows still has a file open: more files and packages may come.
fn growing_state() -> UploadsState {
    let reply = {
        let state = packed_state();
        let mut reply = drive("d1", Vec::new());
        reply.packs = state.packs["d1"].clone();
        reply.stats.staged = 1;
        reply
    };
    let mut state = UploadsState::default();
    state.update(vec![reply], 120_000);
    state
}

#[test]
fn no_package_total_while_windows_is_still_copying() {
    set_lang(Lang::EnUs);
    let harness = uploads_harness_with(growing_state());
    harness.get_by_label("2 packages so far · Windows is still copying");
    harness.get_by_label("Package 1");
    harness.get_by_label("Package 2");
    // a full package is final; the last one is still filling up
    harness.get_by_label("400 of 1000 files sent");
    harness.get_by_label("0 files sent, 1000 waiting so far");
    assert!(harness.query_by_label("Package 2 of 2").is_none());
    assert_eq!(
        harness.query_all_by_role(Role::ProgressIndicator).count(),
        1,
        "no bar for a total that still grows"
    );

    set_lang(Lang::PtBr);
    let harness = uploads_harness_with(growing_state());
    harness.get_by_label("2 pacotes até agora · o Windows ainda está copiando");
    harness.get_by_label("0 arquivos enviados, 1000 na fila até agora");
    set_lang(Lang::EnUs);
}

/// The upload catching up with Windows starts the agent's numbering over.
#[test]
fn packages_are_numbered_in_the_order_listed() {
    set_lang(Lang::EnUs);
    let mut state = packed_state();
    for pack in state.packs.get_mut("d1").unwrap() {
        (pack.number, pack.of) = (1, 1);
    }
    let harness = uploads_harness_with(state);
    harness.get_by_label("Package 1 of 2");
    harness.get_by_label("Package 2 of 2");
}

#[test]
fn an_open_package_goes_to_the_one_before_and_after() {
    for (lang, previous, next) in [
        (Lang::EnUs, "Previous package", "Next package"),
        (Lang::PtBr, "Pacote anterior", "Próximo pacote"),
    ] {
        set_lang(lang);
        for (open, button, target) in [(1, next, 2), (2, previous, 1)] {
            let mut state = packed_state();
            state.open_pack = Some(OpenPack {
                drive: "d1".into(),
                pack: open,
                ..OpenPack::default()
            });
            let (mut harness, actions) = acting_harness(state);
            harness.get_by_role_and_label(Role::Button, button).click();
            harness.run();
            assert_eq!(
                *actions.borrow(),
                [Action::OpenPack {
                    drive: "d1".into(),
                    pack: target,
                    offset: 0,
                }]
            );
        }
    }
    set_lang(Lang::EnUs);
}

#[test]
fn an_open_package_has_no_percentage_of_its_own() {
    set_lang(Lang::EnUs);
    let mut state = packed_state();
    state.open_pack = Some(OpenPack {
        drive: "d1".into(),
        pack: 2,
        offset: 0,
        total: 1,
        files: vec![file(UploadFileState::Sending)],
    });
    let rows = painted(&uploads_harness_with(state));
    let shares = rows.iter().filter(|row| row.ends_with('%')).count();
    assert_eq!(shares, 1, "only the whole transfer's: {rows:?}");
}

#[test]
fn an_open_package_keeps_its_list_readable_and_its_buttons_on_one_line() {
    for (lang, names) in [
        (Lang::EnUs, ["All packages", "Previous", "Next"]),
        (Lang::PtBr, ["Todos os pacotes", "Anterior", "Próxima"]),
    ] {
        set_lang(lang);
        // the page's widths, from the least window up
        for width in [620.0, 720.0, 800.0, 880.0, 1_280.0] {
            let mut state = packed_state();
            state.open_pack = Some(OpenPack {
                drive: "d1".into(),
                pack: 2,
                offset: 100,
                total: 300,
                files: vec![file(UploadFileState::Sending)],
            });
            let harness = harness_with(width, state);
            let buttons =
                names.map(|name| harness.get_by_role_and_label(Role::Button, name).rect());
            for button in &buttons {
                assert!(
                    (button.top() - buttons[0].top()).abs() < 1.0 && button.right() <= width,
                    "{width}: {buttons:?}"
                );
            }
            let row = harness
                .query_all_by_label_contains("notes.txt")
                .map(|node| node.rect().width())
                .fold(0.0, f32::max);
            assert!(row >= 340.0, "{width}: the file row is {row} wide");
        }
    }
    set_lang(Lang::EnUs);
}

#[test]
fn hovering_anywhere_over_a_bar_gives_its_speed_and_age() {
    for (lang, newest, older) in [
        (
            Lang::EnUs,
            "40.0 MB/s \u{b7} now",
            "1.0 MB/s \u{b7} 1 min 0 s ago",
        ),
        (
            Lang::PtBr,
            "40,0 MB/s \u{b7} agora",
            "1,0 MB/s \u{b7} h\u{e1} 1 min 0 s",
        ),
    ] {
        set_lang(lang);
        // the older bar is below the chart's floor: it has no height at all
        for (column, text) in [(BUCKETS - 1, newest), (BUCKETS - 13, older)] {
            let mut state = UploadsState::default();
            state.history.push(sample(60_000, 1_000_000), 60_000);
            state.history.push(sample(120_000, 40_000_000), 120_000);
            let mut harness = uploads_harness_with(state);
            let chart = harness
                .get_all_by_role(Role::Image)
                .map(|node| node.rect())
                .max_by(|a, b| a.width().total_cmp(&b.width()))
                .unwrap();
            let x = chart.left() + chart.width() * (column as f32 + 0.5) / BUCKETS as f32;
            harness.hover_at(egui::pos2(x, chart.top() + 8.0));
            harness.run_steps(10);
            harness.get_by_label(text);
        }
    }
    set_lang(Lang::EnUs);
}

#[test]
fn a_large_file_stays_in_the_totals_until_the_whole_transfer_ends() {
    let mut sent = file(UploadFileState::Confirmed);
    sent.node = 1;
    sent.size = 5 << 20;
    sent.finished_at_ms = Some(1_000);
    let mut sending = file(UploadFileState::Sending);
    sending.node = 2;
    let now = 3 * RECENT_FINISHED_MS;
    let mut reply = drive("d1", vec![sent, sending]);
    reply.transfer_since_ms = Some(0);
    let mut state = UploadsState::default();
    state.update(vec![reply], now);

    let totals = state.totals(now);
    assert_eq!(totals.finished_files, 1);
    assert_eq!(totals.finished_bytes, 5 << 20);
}

/// Old finished files used to sit on top, with the one being sent at the bottom.
#[test]
fn the_list_shows_what_is_being_sent_then_waiting_then_finished_largest_first() {
    set_lang(Lang::EnUs);
    let sized = |node, name, state, confirmed, size| {
        let mut file = parts(node, name, state, 4, confirmed, 0);
        file.size = size;
        file.finished_at_ms = (state == UploadFileState::Confirmed).then_some(119_000);
        file
    };
    let mut state = UploadsState::default();
    state.update(
        vec![drive(
            "d1",
            vec![
                sized(1, "old-small", UploadFileState::Confirmed, 4, 5_000),
                sized(2, "waiting-small", UploadFileState::Queued, 0, 10),
                sized(3, "sending", UploadFileState::Sending, 1, 100),
                sized(4, "waiting-large", UploadFileState::Queued, 0, 900),
                sized(5, "old-large", UploadFileState::Confirmed, 4, 9_000),
            ],
        )],
        120_000,
    );
    let harness = uploads_harness_with(state);
    let top = |name| {
        harness
            .get_by_role_and_label(Role::Button, name)
            .rect()
            .top()
    };
    let tops = [
        "sending",
        "waiting-large",
        "waiting-small",
        "old-large",
        "old-small",
    ]
    .map(top);
    assert!(tops.is_sorted_by(|above, below| above < below), "{tops:?}");
}

/// The whole window while an upload runs: a new sample and a new second arrive while the
/// pointer travels over the page and rests on the newest bar.
#[test]
fn hovering_a_bar_in_the_running_window_gives_its_speed() {
    let mut missed = Vec::new();
    for (width, height) in [(1_280.0, 900.0), (1_000.0, 700.0), (820.0, 640.0)] {
        for moving in [false, true] {
            let mut model = Model::new(
                UiPrefs {
                    setup_done: true,
                    first_drive_created: true,
                    lang: Some(Lang::EnUs),
                    ..UiPrefs::default()
                },
                Default::default(),
                std::time::Instant::now(),
                120,
            );
            model.connection = Connection::Online;
            model.auth = Some(telefs_ipc::protocol::AuthInfo::LoggedIn);
            model.page = Page::Uploads;
            let feed = |model: &mut Model, second: i64| {
                let mut reply = drive("d1", vec![file(UploadFileState::Sending)]);
                reply.sample = sample(second * 1_000, 1_270_000);
                model.unix_now = second;
                model.uploads.update(vec![reply], second * 1_000);
            };
            for second in 100..160 {
                feed(&mut model, second);
            }
            let mut harness = Harness::builder()
                .with_size(vec2(width, height))
                .with_context_setup(|ctx| {
                    crate::fonts::install(ctx);
                })
                .build_ui_state(
                    |ui, (model, cache): &mut (Model, crate::view::ViewCache)| {
                        let _ = crate::view::render(ui, model, cache);
                    },
                    (model, crate::view::ViewCache::default()),
                );
            harness.run_steps(10);
            let chart = harness
                .get_all_by_role(Role::Image)
                .map(|node| node.rect())
                .max_by(|a, b| a.width().total_cmp(&b.width()))
                .unwrap();
            let x = chart.right() - chart.width() / BUCKETS as f32 / 2.0;
            let rest = egui::pos2(x, chart.bottom() - 12.0);
            harness.hover_at(chart.center_top() - vec2(0.0, 40.0));
            harness.run_steps(3);
            harness.hover_at(rest);
            for second in 160..168 {
                feed(&mut harness.state_mut().0, second);
                if moving {
                    // a hand is never quite still
                    harness.hover_at(rest + vec2((second % 2) as f32, 0.0));
                }
                harness.run_steps(4);
            }
            if harness
                .query_all_by_label_contains("1.3 MB/s \u{b7}")
                .next()
                .is_none()
            {
                missed.push((width, height, moving, chart));
            }
        }
    }
    set_lang(Lang::EnUs);
    assert!(missed.is_empty(), "no tooltip: {missed:?}");
}
