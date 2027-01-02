//! The window must not reserve graphics memory it will never use: the drawing library's defaults
//! commit hundreds of MiB for an app that draws a few widgets. Only a real device can say what was
//! asked of it, so this opens one with the app's own options.
#![cfg(windows)]

use eframe::egui;
use std::sync::mpsc;

struct Probe {
    frames: u32,
    report: mpsc::Sender<(u32, Option<u64>)>,
}

impl eframe::App for Probe {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        ui.label("TeleFS");
        self.frames += 1;
        // a few frames, so the renderer has made the allocations drawing needs
        if self.frames == 3
            && let Some(state) = frame.wgpu_render_state()
        {
            let _ = self.report.send((
                state.device.limits().max_non_sampler_bindings,
                state
                    .device
                    .generate_allocator_report()
                    .map(|report| report.total_reserved_bytes),
            ));
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui.ctx().request_repaint();
    }
}

#[test]
fn the_window_reserves_little_graphics_memory() {
    let (report, reports) = mpsc::channel();
    let mut options = telefs_ui::window::native_options();
    options.event_loop_builder = Some(Box::new(|builder| {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }));
    eframe::run_native(
        "TeleFS memory probe",
        options,
        Box::new(move |_| Ok(Box::new(Probe { frames: 0, report }))),
    )
    .expect("the probe window runs");

    let (descriptors, reserved) = reports.recv().expect("the probe window drew");
    assert_eq!(descriptors, 65_536, "resource descriptors asked for");
    let reserved = reserved.expect("Direct3D 12 reports its allocator");
    assert!(
        reserved <= 64 << 20,
        "{} MiB reserved for drawing",
        reserved >> 20
    );
}
