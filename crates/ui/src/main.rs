#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let command_line = std::env::args_os().nth(1).is_some_and(|arg| {
        arg.to_str().is_some_and(|arg| {
            arg == "--shutdown"
                || arg == "--set-installer-preferences"
                || arg == "--get-effective-write-buffer-mb"
        })
    });
    if command_line {
        // Installer commands: errors go to the exit code, never to a window.
        return run(false);
    }
    // The window has no console: a failure to start is logged and shown, not swallowed. When the
    // Direct3D 12 / Vulkan path fails (old integrated GPUs), the app restarts once with OpenGL.
    let on_opengl = telefs_ui::crash::use_opengl();
    let fail = move |error: &str| {
        if telefs_ui::crash::should_fall_back_to_opengl(error, on_opengl)
            && telefs_ui::crash::restart_with_opengl()
        {
            std::process::exit(0);
        }
        telefs_ui::crash::report(error);
    };
    std::panic::set_hook(Box::new(move |info| fail(&info.to_string())));
    if let Err(error) = run(on_opengl) {
        fail(&error.to_string());
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(windows)]
fn run(on_opengl: bool) -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;
    use telefs_ipc::pipe::default_pipe_name;
    use telefs_ipc::protocol::WriteMode;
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
            "--get-effective-write-buffer-mb" if args.len() == 2 => {
                let prefs = PrefsFile::default_location().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "the per-user settings directory is unavailable",
                    )
                })?;
                // fails the installer's read instead of handing it another size to save
                let prefs = prefs.try_load()?;
                std::fs::write(&args[1], prefs.write_buffer_mb.to_string())?;
                return Ok(());
            }
            "--get-effective-write-buffer-mb" => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "--get-effective-write-buffer-mb needs an output file path",
                )
                .into());
            }
            "--set-installer-preferences" if args.len() == 3 || args.len() == 4 => {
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
                if args.len() == 4 {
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
                    prefs.set_installer_preferences(language, start_with_windows, mode)?;
                } else {
                    prefs.set_distribution_preferences(language, start_with_windows)?;
                }
                return Ok(());
            }
            _ => {}
        }
    }

    // A copy restarted with OpenGL waits for the failed one to let go of the single instance.
    let attempts = if std::env::var_os(telefs_ui::crash::RESTARTED_ENV).is_some() {
        50
    } else {
        1
    };
    let mut instance = None;
    for attempt in 0..attempts {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        instance = DesktopInstance::claim().map_err(std::io::Error::other)?;
        if instance.is_some() {
            break;
        }
    }
    let Some(instance) = instance else {
        return Ok(());
    };
    let pipe_name = default_pipe_name()?;
    // Started by Windows at sign-in: stay hidden, with only the tray icon.
    let background = args
        .first()
        .and_then(|arg| arg.to_str())
        .is_some_and(|arg| arg == telefs_ui::startup::BACKGROUND_ARG);
    telefs_ui::platform::refresh_autostart_command();
    let mut options = telefs_ui::window::native_options();
    options.viewport = options.viewport.with_visible(!background);
    if on_opengl {
        options.renderer = eframe::Renderer::Glow;
    }

    // memprobe (measurement branch, never merged): change only the size of wgpu's memory blocks.
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        let base = setup.device_descriptor.clone();
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut descriptor = base(adapter);
            match std::env::var("TELEFS_PROBE_MEM").as_deref() {
                Ok("low") => descriptor.memory_hints = eframe::wgpu::MemoryHints::MemoryUsage,
                Ok("big") => {
                    descriptor.memory_hints = eframe::wgpu::MemoryHints::Manual {
                        suballocated_device_memory_block_size: (256 << 20)..(256 << 20),
                    }
                }
                _ => {}
            }
            if std::env::var_os("TELEFS_PROBE_HEAP").is_some() {
                descriptor.required_limits.max_non_sampler_bindings = 65_536;
            }
            descriptor
        });
    }

    eframe::run_native(
        "TeleFS",
        options,
        Box::new(move |creation| {
            fonts::install(&creation.egui_ctx);
            if let (Some(path), Some(state)) = (
                std::env::var_os("TELEFS_PROBE_REPORT"),
                creation.wgpu_render_state.as_ref(),
            ) {
                let (device, info) = (state.device.clone(), state.adapter.get_info());
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(40));
                    let report = device.generate_allocator_report();
                    let _ = std::fs::write(path, format!("{info:#?}\n{report:#?}\n"));
                });
            }
            creation
                .egui_ctx
                .add_plugin(telefs_ui::copy::CopySelected::new(
                    telefs_ui::platform::copy_to_system_clipboard,
                ));
            let platform = PlatformRuntime::new(creation.egui_ctx.clone(), instance)
                .map_err(std::io::Error::other)?;
            let prefs = platform.load_prefs()?;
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
            let mut model = Model::new(prefs, environment, now, unix_now);
            model.group_small_files = platform.group_small_files();
            model.set_window_visible(!background);
            Ok(Box::new(DesktopApp::new(
                model,
                backend,
                platform,
                !background,
            )))
        }),
    )?;
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("TeleFS desktop is currently available on Windows only.");
}
