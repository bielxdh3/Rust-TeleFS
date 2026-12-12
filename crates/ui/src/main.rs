#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;
    use telefs_ipc::pipe::default_pipe_name;
    use telefs_ui::{
        fonts,
        model::Model,
        platform::{DesktopInstance, PlatformRuntime},
        view::DesktopApp,
        worker::{PipeConnector, WorkerBackend},
    };

    let Some(instance) = DesktopInstance::claim().map_err(std::io::Error::other)? else {
        return Ok(());
    };
    let pipe_name = default_pipe_name()?;
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("TeleFS")
            .with_inner_size([1160.0, 780.0])
            .with_min_inner_size([860.0, 620.0]),
        ..Default::default()
    };

    eframe::run_native(
        "TeleFS",
        options,
        Box::new(move |creation| {
            fonts::install(&creation.egui_ctx);
            let platform = PlatformRuntime::new(creation.egui_ctx.clone(), instance)
                .map_err(std::io::Error::other)?;
            let prefs = platform.load_prefs();
            let environment = platform.environment();
            let wake_context = creation.egui_ctx.clone();
            let backend = WorkerBackend::spawn(
                PipeConnector { name: pipe_name },
                Arc::new(move || wake_context.request_repaint()),
            )?;
            let now = std::time::Instant::now();
            let unix_now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs() as i64);
            let model = Model::new(prefs, environment, now, unix_now);
            Ok(Box::new(DesktopApp::new(model, backend, platform)))
        }),
    )?;
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("TeleFS desktop is currently available on Windows only.");
}
