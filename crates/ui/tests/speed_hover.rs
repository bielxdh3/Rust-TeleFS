//! The speed tooltip in a real window under the real Windows pointer.
//!
//! The headless tests inject pointer events and read the accessibility tree, which lists a tooltip
//! whether or not it reaches the screen. This one moves the system cursor and reads what was
//! painted.
#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use telefs_ipc::protocol::{
    AuthInfo, DriveUploadProgress, TransferInfo, UploadFileProgress, UploadFileState,
    UploadThroughputSample,
};
use telefs_ui::i18n::Lang;
use telefs_ui::model::{Connection, Model, Page};
use telefs_ui::settings::{ThemeChoice, UiPrefs};
use telefs_ui::uploads::Tones;
use telefs_ui::view::{ViewCache, render};
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SetCursorPos, SetForegroundWindow};

/// What the latest painted frame held.
#[derive(Default, Clone)]
struct Seen {
    /// Bars of the speed chart, in points.
    bars: Vec<egui::Rect>,
    /// Top left of the window's content on the screen, in points.
    origin: Option<egui::Pos2>,
    pixels_per_point: f32,
    tooltip: Option<String>,
    frames: u64,
    tooltip_frames: u64,
    /// What egui knows about the pointer, for the failure message.
    pointer: String,
}

struct Spy(Arc<Mutex<Seen>>);

fn walk(shape: &egui::Shape, visible: egui::Rect, accent: egui::Color32, seen: &mut Seen) {
    match shape {
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, visible, accent, seen)),
        egui::Shape::Rect(rect) => {
            let r = rect.rect;
            // a bar of the chart is narrow and tall; the part tiles are 10 by 10
            if rect.fill == accent
                && r.width() < 16.0
                && r.height() > 30.0
                && visible.contains_rect(r)
            {
                seen.bars.push(r);
            }
        }
        egui::Shape::Text(text) if text.galley.text().contains("B/s \u{b7}") => {
            seen.tooltip = Some(text.galley.text().to_owned());
        }
        _ => {}
    }
}

impl egui::Plugin for Spy {
    fn debug_name(&self) -> &'static str {
        "painted shapes"
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        let accent = Tones::for_theme(ctx.theme()).accent;
        let mut seen = self.0.lock().unwrap();
        seen.bars.clear();
        seen.tooltip = None;
        for clipped in &output.shapes {
            let visible = clipped.clip_rect.intersect(ctx.content_rect());
            walk(&clipped.shape, visible, accent, &mut seen);
        }
        seen.frames += 1;
        seen.tooltip_frames += u64::from(seen.tooltip.is_some());
        seen.pixels_per_point = ctx.pixels_per_point();
        seen.origin = ctx.input(|i| i.viewport().inner_rect.map(|r| r.min));
        seen.pointer = ctx.input(|i| {
            format!(
                "pos {:?}, still {}, since move {:.2}, since scroll {:.2}, since click {:.2}, \
                 focused {}",
                i.pointer.hover_pos(),
                i.pointer.is_still(),
                i.pointer.time_since_last_movement(),
                i.time_since_last_scroll(),
                i.pointer.time_since_last_click(),
                i.focused,
            )
        });
    }
}

fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap()
}

/// One reply as the agent sends it while a file goes up.
fn reply(sampled_at_ms: i64, receiving: bool) -> DriveUploadProgress {
    DriveUploadProgress {
        drive: "d1".into(),
        stats: TransferInfo {
            // a file Windows has not closed yet: the window animates while it arrives
            staged: u64::from(receiving),
            ..TransferInfo::default()
        },
        files: vec![UploadFileProgress {
            node: 7,
            publication_id: [1; 16],
            path: "/notes.txt".into(),
            name: "notes.txt".into(),
            size: 1_000_000_000,
            part_size_bytes: 1 << 20,
            total_parts: 954,
            confirmed_parts: 1,
            in_flight_parts: 1,
            started_at_ms: Some(sampled_at_ms),
            finished_at_ms: None,
            bytes_sent: 375,
            state: UploadFileState::Sending,
            retries: 0,
            error: None,
        }],
        sample: UploadThroughputSample {
            sampled_at_ms,
            bytes_per_sec: 1_270_000,
        },
        confirmed_today: 0,
        telegram_wait_secs: 0,
        omitted: Default::default(),
        transfer_since_ms: None,
        packs: Vec::new(),
    }
}

struct Window {
    model: Model,
    cache: ViewCache,
    receiving: Arc<AtomicBool>,
    /// A window set up unlike the default one: Portuguese, light, scaled, with several files.
    other_setup: Arc<AtomicBool>,
    fed: Instant,
}

impl eframe::App for Window {
    // what the real window does: the clock, a reply each second, a repaint each second
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.model.unix_now = now().as_secs() as i64;
        let other_setup = self.other_setup.load(Ordering::SeqCst);
        if other_setup {
            self.model.prefs.lang = Some(Lang::PtBr);
            self.model.prefs.theme = ThemeChoice::Light;
            self.model.prefs.zoom = 0.8;
        }
        if self.fed.elapsed() >= Duration::from_secs(1) {
            self.fed = Instant::now();
            let mut reply = reply(
                now().as_millis() as i64,
                self.receiving.load(Ordering::SeqCst),
            );
            if other_setup {
                let one = reply.files[0].clone();
                reply.files.extend((8..20).map(|node| UploadFileProgress {
                    node,
                    ..one.clone()
                }));
            }
            self.model
                .uploads
                .update(vec![reply], self.model.unix_now * 1_000);
        }
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let _ = render(ui, &mut self.model, &mut self.cache);
        telefs_ui::copy::menu(&ctx);
    }
}

fn window_model() -> Model {
    let mut model = Model::new(
        UiPrefs {
            setup_done: true,
            first_drive_created: true,
            lang: Some(Lang::EnUs),
            ..UiPrefs::default()
        },
        Default::default(),
        Instant::now(),
        now().as_secs() as i64,
    );
    model.connection = Connection::Online;
    model.auth = Some(AuthInfo::LoggedIn);
    model.page = Page::Uploads;
    let now_ms = now().as_millis() as i64;
    for second in (0..60).rev() {
        model
            .uploads
            .update(vec![reply(now_ms - second * 1_000, false)], now_ms);
    }
    model
}

fn wait_for(seen: &Mutex<Seen>, what: impl Fn(&Seen) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if what(&seen.lock().unwrap()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Rests the system pointer on the newest tall bar and says what went wrong, if anything did.
/// With `tremor`, it rests as a hand does: never more than a pixel away, never quite still.
fn rest_on_a_bar(seen: &Mutex<Seen>, tremor: bool) -> Option<String> {
    let frame = seen.lock().unwrap().clone();
    let bar = *frame
        .bars
        .iter()
        .rev()
        .nth(1)
        .or_else(|| frame.bars.last())?;
    let origin = frame.origin?;
    let on_screen = |pos: egui::Pos2| {
        let at = (origin + pos.to_vec2()) * frame.pixels_per_point;
        // SAFETY: plain integers; a refused move returns 0.
        unsafe { SetCursorPos(at.x.round() as i32, at.y.round() as i32) != 0 }
    };
    let rest = egui::pos2(bar.center().x, bar.bottom() - 4.0);
    // come from elsewhere, so that Windows reports a move
    if !on_screen(rest - egui::vec2(60.0, 120.0)) {
        return Some("SetCursorPos was refused".into());
    }
    std::thread::sleep(Duration::from_millis(300));
    on_screen(rest);
    let hold = || {
        for step in 0..100 {
            if tremor {
                on_screen(rest + egui::vec2((step % 2) as f32 / frame.pixels_per_point, 0.0));
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    hold();
    let before = seen.lock().unwrap().clone();
    hold();
    let after = seen.lock().unwrap().clone();
    let frames = after.frames - before.frames;
    let with_tooltip = after.tooltip_frames - before.tooltip_frames;
    (after.tooltip.is_none() || with_tooltip * 10 < frames * 9).then(|| {
        format!(
            "bar {bar:?}, pointer asked to {rest:?}; {with_tooltip} of {frames} frames painted \
             the tooltip (last: {:?}); {}",
            after.tooltip, after.pointer
        )
    })
}

#[test]
fn resting_the_pointer_on_a_speed_bar_paints_its_speed() {
    let title = format!("TeleFS speed hover probe {}", std::process::id());
    let seen = Arc::new(Mutex::new(Seen::default()));
    let receiving = Arc::new(AtomicBool::new(false));
    let (report, reports) = mpsc::channel();
    let event_loop_builder: eframe::EventLoopBuilderHook = Box::new(|builder| {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    });
    let mut options = telefs_ui::window::native_options();
    options.viewport = options
        .viewport
        .with_title(title.clone())
        .with_inner_size([960.0, 660.0])
        .with_min_inner_size([860.0, 620.0])
        .with_position([0.0, 0.0])
        .with_always_on_top();
    options.event_loop_builder = Some(event_loop_builder);
    let app_receiving = receiving.clone();
    let other_setup = Arc::new(AtomicBool::new(false));
    let app_other_setup = other_setup.clone();
    eframe::run_native(
        "TeleFS speed hover probe",
        options,
        Box::new(move |creation| {
            telefs_ui::fonts::install(&creation.egui_ctx);
            creation
                .egui_ctx
                .add_plugin(telefs_ui::copy::CopySelected::new(|_| {}));
            creation.egui_ctx.add_plugin(Spy(seen.clone()));
            let ctx = creation.egui_ctx.clone();
            std::thread::spawn(move || {
                let mut failures = Vec::new();
                for (arriving, tremor, other) in [
                    (false, false, false),
                    (true, false, false),
                    (false, true, false),
                    (true, true, true),
                ] {
                    receiving.store(arriving, Ordering::SeqCst);
                    other_setup.store(other, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_secs(2));
                    let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
                    // SAFETY: the title is NUL-terminated and alive during the lookup, and the
                    // handle it returns is only passed back to Windows.
                    unsafe {
                        let window = FindWindowW(std::ptr::null(), wide.as_ptr());
                        SetForegroundWindow(window);
                    }
                    if !wait_for(&seen, |s| !s.bars.is_empty() && s.origin.is_some()) {
                        failures.push("no bar was painted".to_owned());
                        break;
                    }
                    if let Some(failure) = rest_on_a_bar(&seen, tremor) {
                        failures.push(format!(
                            "file arriving {arriving}, tremor {tremor}, other setup {other}: {failure}"
                        ));
                    }
                }
                let _ = report.send(failures);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            });
            Ok(Box::new(Window {
                model: window_model(),
                cache: ViewCache::default(),
                receiving: app_receiving,
                other_setup: app_other_setup,
                fed: Instant::now(),
            }))
        }),
    )
    .expect("the probe window runs");

    let failures = reports.recv().expect("the watcher reports");
    assert!(failures.is_empty(), "no speed on screen: {failures:#?}");
}
