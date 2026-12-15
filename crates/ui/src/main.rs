#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;
    use telefs_ipc::pipe::default_pipe_name;
    use telefs_ipc::protocol::{MAX_WRITE_BUFFER_MB, MIN_WRITE_BUFFER_MB, WriteMode};
    use telefs_ui::{
        fonts,
        i18n::Lang,
        model::Model,
        platform::{DesktopInstance, PlatformRuntime},
        settings::PrefsFile,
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
            "--set-installer-preferences" if args.len() == 3 || args.len() == 5 => {
                let Some(language) = args[1].to_str().and_then(Lang::from_code) else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "language must be en-US or pt-BR",
                    )
                    .into());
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
                if args.len() == 5 {
                    let mode = match args[3].to_str() {
                        Some("save_ssd") => WriteMode::SaveSsd,
                        Some("safer_power_loss") => WriteMode::SaferPowerLoss,
                        _ => {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "write mode must be save_ssd or safer_power_loss",
                            )
                            .into());
                        }
                    };
                    let buffer_limit_mb = args[4]
                        .to_str()
                        .and_then(|s| s.parse::<u16>().ok())
                        .filter(|mb| (MIN_WRITE_BUFFER_MB..=MAX_WRITE_BUFFER_MB).contains(mb))
                        .ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "RAM write buffer must be between 8 and 256 MB",
                            )
                        })?;
                    prefs.set_installer_preferences(
                        language,
                        start_with_windows,
                        mode,
                        buffer_limit_mb,
                    )?;
                } else {
                    prefs.set_distribution_preferences(language, start_with_windows)?;
                }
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
