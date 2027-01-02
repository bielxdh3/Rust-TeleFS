//! Native window options for `telefs.exe`.

/// Options for the desktop window.
///
/// The renderer is `wgpu` (Direct3D 12 / Vulkan), never OpenGL: on a real Windows PC (RTX 3070 Ti
/// with a virtual display adapter) the OpenGL path opened a window that stayed completely white
/// while the UI logic kept running. `wgpu` draws correctly on the same machine.
pub fn native_options() -> eframe::NativeOptions {
    let mut options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("TeleFS")
            .with_inner_size([1160.0, 780.0])
            .with_min_inner_size([860.0, 620.0])
            .with_icon(std::sync::Arc::new(app_icon())),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    // The defaults commit about 240 MiB for drawing this window never does: large memory blocks
    // and a table for a million resource descriptors.
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        let default_descriptor = setup.device_descriptor.clone();
        setup.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut descriptor = default_descriptor(adapter);
            descriptor.memory_hints = eframe::wgpu::MemoryHints::MemoryUsage;
            descriptor.required_limits.max_non_sampler_bindings = 65_536;
            descriptor
        });
    }
    options
}

const APP_ICON_PNG: &[u8] = include_bytes!("../../../distribution/icons/telefs-256.png");
const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../distribution/icons/telefs-32.png");

/// The TeleFS logo for the window title bar and taskbar (256 x 256).
pub fn app_icon() -> eframe::egui::IconData {
    eframe::icon_data::from_png_bytes(APP_ICON_PNG).expect("the bundled TeleFS logo is a valid PNG")
}

/// The TeleFS logo for the notification area (32 x 32).
pub fn tray_icon_data() -> eframe::egui::IconData {
    eframe::icon_data::from_png_bytes(TRAY_ICON_PNG)
        .expect("the bundled TeleFS logo is a valid PNG")
}

/// Keeps a window that starts in the tray hidden after eframe's first paint.
///
/// eframe creates every window hidden and then shows it after the first frame it paints, whatever
/// the viewport asked for (`epi_integration.rs`, `post_rendering`). Any repaint request before that
/// frame runs the first pass, so a tray click, a menu item or a worker event could show the window.
/// Queuing the hide from that first pass puts it after eframe's show.
#[derive(Debug)]
pub struct FirstFrameVisibility {
    hide_on_first_frame: bool,
}

impl FirstFrameVisibility {
    pub fn new(start_visible: bool) -> Self {
        Self {
            hide_on_first_frame: !start_visible,
        }
    }

    /// Queues the hide for the first pass only; later passes queue nothing.
    pub fn apply(&mut self, ctx: &eframe::egui::Context) {
        if let Some(command) = self.take_command() {
            ctx.send_viewport_cmd(command);
        }
    }

    fn take_command(&mut self) -> Option<eframe::egui::ViewportCommand> {
        std::mem::take(&mut self.hide_on_first_frame)
            .then_some(eframe::egui::ViewportCommand::Visible(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_uses_wgpu_not_opengl() {
        assert_eq!(format!("{:?}", native_options().renderer), "Wgpu");
    }

    #[test]
    fn window_uses_the_telefs_logo_as_its_icon() {
        let icon = native_options()
            .viewport
            .icon
            .expect("the window has the TeleFS logo");
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(*icon, app_icon());
    }

    #[test]
    fn tray_icon_is_the_32_pixel_telefs_logo() {
        let icon = tray_icon_data();
        assert_eq!((icon.width, icon.height), (32, 32));
        assert_eq!(icon.rgba.len(), 32 * 32 * 4);
        let pixel = |x: usize, y: usize| &icon.rgba[(y * 32 + x) * 4..(y * 32 + x) * 4 + 4];
        assert_eq!(pixel(0, 0)[3], 0, "rounded corner is transparent");
        let background = pixel(2, 16);
        assert!(
            background[..3].iter().all(|&c| c < 40) && background[3] == 255,
            "dark background, got {background:?}"
        );
        let plane = pixel(16, 16);
        assert!(
            plane[2] > 180 && plane[2] > plane[0] + 100,
            "blue paper plane in the middle, got {plane:?}"
        );
    }

    #[test]
    fn window_keeps_title_and_minimum_size() {
        let options = native_options();
        assert_eq!(options.viewport.title.as_deref(), Some("TeleFS"));
        assert_eq!(options.viewport.min_inner_size, Some([860.0, 620.0].into()));
    }
}

#[cfg(test)]
mod first_frame_tests {
    use super::FirstFrameVisibility;
    use eframe::egui::{Context, RawInput, ViewportCommand, ViewportId};

    /// The commands one egui pass queues for the root viewport, as eframe would receive them.
    fn root_commands_of_one_pass(visibility: &mut FirstFrameVisibility) -> Vec<ViewportCommand> {
        let ctx = Context::default();
        let mut output = ctx.run_pass(RawInput::default(), |ctx| visibility.apply(ctx));
        let commands = output
            .viewport_output
            .get(&ViewportId::ROOT)
            .map(|viewport| viewport.commands.clone())
            .unwrap_or_default();
        // No painter runs here, so the font upload is discarded on purpose; epaint's drop check
        // rejects an unhandled texture delta.
        output.textures_delta.clear();
        commands
    }

    /// Only the commands that show, hide or focus the window. egui also queues its own
    /// bookkeeping for the root viewport on every pass, which is not part of this contract.
    fn shows_or_hides(commands: &[ViewportCommand]) -> Vec<ViewportCommand> {
        commands
            .iter()
            .filter(|command| {
                matches!(
                    command,
                    ViewportCommand::Visible(_) | ViewportCommand::Focus
                )
            })
            .cloned()
            .collect()
    }

    #[test]
    fn a_window_that_starts_hidden_is_hidden_again_in_its_first_pass() {
        let mut visibility = FirstFrameVisibility::new(false);
        let first = shows_or_hides(&root_commands_of_one_pass(&mut visibility));
        assert!(
            matches!(first.as_slice(), [ViewportCommand::Visible(false)]),
            "first pass sent {first:?}"
        );
        let later = shows_or_hides(&root_commands_of_one_pass(&mut visibility));
        assert!(later.is_empty(), "later pass sent {later:?}");
    }

    #[test]
    fn a_window_that_starts_visible_is_left_alone() {
        let commands = root_commands_of_one_pass(&mut FirstFrameVisibility::new(true));
        let sent = shows_or_hides(&commands);
        assert!(sent.is_empty(), "visible start sent {sent:?}");
    }
}

/// Runs a real eframe window. Only eframe's own first-frame show can prove that a window started
/// in the tray stays hidden, so this test cannot be replaced by a model. A watcher thread stands in
/// for the tray, menu or worker wake that runs that first pass.
#[cfg(all(test, windows))]
mod real_window_tests {
    use super::FirstFrameVisibility;
    use eframe::egui;
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc,
    };
    use std::time::{Duration, Instant};
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindowVisible};

    struct Probe {
        visibility: FirstFrameVisibility,
        frames: Arc<AtomicU32>,
    }

    impl eframe::App for Probe {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            self.visibility.apply(ui.ctx());
            self.frames.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// `Some(visible)` for the top-level window with this title, `None` when there is none.
    fn window_is_visible(title: &str) -> Option<bool> {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: the title is NUL-terminated and alive for the duration of the lookup.
        let window = unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) };
        if window.is_null() {
            return None;
        }
        // SAFETY: FindWindowW returned a live top-level window handle.
        Some(unsafe { IsWindowVisible(window) } != 0)
    }

    #[test]
    fn a_window_started_in_the_tray_is_still_hidden_after_its_first_frame() {
        let title = format!("TeleFS first frame probe {}", std::process::id());
        let frames = Arc::new(AtomicU32::new(0));
        let (report, reports) = mpsc::channel();
        let event_loop_builder: eframe::EventLoopBuilderHook = Box::new(|builder| {
            use winit::platform::windows::EventLoopBuilderExtWindows;
            builder.with_any_thread(true);
        });
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title(title.clone())
                .with_visible(false),
            renderer: eframe::Renderer::Wgpu,
            event_loop_builder: Some(event_loop_builder),
            ..Default::default()
        };
        let app_frames = frames.clone();
        eframe::run_native(
            "TeleFS first frame probe",
            options,
            Box::new(move |creation| {
                let ctx = creation.egui_ctx.clone();
                let watched_frames = frames.clone();
                let watched_title = title.clone();
                std::thread::spawn(move || {
                    let deadline = Instant::now() + Duration::from_secs(15);
                    while watched_frames.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
                        ctx.request_repaint();
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    // Give the first frame time to finish, eframe's own show included.
                    std::thread::sleep(Duration::from_millis(300));
                    let frames_seen = watched_frames.load(Ordering::SeqCst);
                    let _ = report.send((frames_seen, window_is_visible(&watched_title)));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    ctx.request_repaint();
                });
                Ok(Box::new(Probe {
                    visibility: FirstFrameVisibility::new(false),
                    frames: app_frames,
                }))
            }),
        )
        .expect("the probe window runs");

        let (frames_seen, visible) = reports.recv().expect("the watcher reports");
        assert!(frames_seen >= 1, "the probe window never painted a frame");
        assert_eq!(
            visible,
            Some(false),
            "eframe showed a window that was started in the tray"
        );
    }
}
