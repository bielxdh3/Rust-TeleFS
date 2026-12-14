#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;
    use telefs_ipc::pipe::default_pipe_name;
    use telefs_ui::{
        fonts,
        model::Model,
        platform::{DesktopInstance, PlatformRuntime},
        settings::{LanguageChoice, PrefsFile},
        view::DesktopApp,
        worker::{PipeConnector, WorkerBackend},
    };

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let Some(command) = args.first().and_then(|arg| arg.to_str()) {
        match command {
            "--shutdown" if args.len() == 1 => {
                DesktopInstance::request_shutdown().map_err(std::io::Error::other)?;
                return Ok(());
            }
            "--set-installer-preferences" if args.len() == 3 => {
                let language = match args[1].to_str() {
                    Some("en-US") => LanguageChoice::EnglishUnitedStates,
                    Some("pt-BR") => LanguageChoice::PortugueseBrazil,
                    _ => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "language must be en-US or pt-BR",
                        )
                        .into());
                    }
                };
                let start_with_windows = match args[2].to_str() {
                    Some("true") => true,
                    Some("false") => false,
                    _ => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "startup preference must be true or false",
                        )
                        .into());
                    }
                };
                let prefs = PrefsFile::default_location().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "the per-user settings directory is unavailable",
                    )
                })?;
                prefs.set_distribution_preferences(language, start_with_windows)?;
                return Ok(());
            }
            _ => {}
        }
    }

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
