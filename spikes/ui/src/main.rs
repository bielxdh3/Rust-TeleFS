//! Spike: minimal eframe window + tray + single instance + autostart.
//! `spike-ui --selftest` opens, measures idle behaviour, and closes by itself.

use std::time::{Duration, Instant};
use eframe::egui;

mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, GetProcessTimes};

    pub fn w(s: &str) -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() }

    /// Single instance: named mutex in the per-session namespace. Keep the guard alive for the process lifetime.
    pub struct Guard(HANDLE);
    impl Drop for Guard { fn drop(&mut self) { unsafe { CloseHandle(self.0); } } }
    pub fn single_instance(name: &str) -> Option<Guard> {
        // SAFETY: valid NUL-terminated name; null security attributes.
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, w(name).as_ptr());
            if h.is_null() { return None; }
            if GetLastError() == ERROR_ALREADY_EXISTS { CloseHandle(h); return None; }
            Some(Guard(h))
        }
    }

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    pub fn set_autostart(name: &str, cmd: &str) -> bool {
        let c = w(cmd);
        // SAFETY: strings are NUL-terminated; byte length includes the terminator as REG_SZ requires.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, w(RUN).as_ptr(), w(name).as_ptr(), REG_SZ, c.as_ptr().cast(), (c.len() * 2) as u32) == 0 }
    }
    pub fn get_autostart(name: &str) -> Option<String> {
        let mut buf = [0u16; 512];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: buffer/len valid.
        let rc = unsafe { RegGetValueW(HKEY_CURRENT_USER, w(RUN).as_ptr(), w(name).as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
        (rc == 0).then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
    }
    pub fn clear_autostart(name: &str) -> bool {
        // SAFETY: valid strings.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, w(RUN).as_ptr(), w(name).as_ptr()) == 0 }
    }

    /// Process CPU time (kernel+user) in ms.
    pub fn cpu_ms() -> u64 {
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        // SAFETY: out params are valid.
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
        let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) / 10_000;
        t(k) + t(u)
    }
}

struct App {
    selftest: bool,
    start: Instant,
    frames: u64,
    mark: Option<(u64, u64, Instant)>, // frames, cpu_ms, time at idle window start
    _tray: Option<tray_icon::TrayIcon>,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _f: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        self.frames += 1;
        {
            ui.heading("Rust-TeleFS UI spike");
            ui.label(format!("frames drawn: {}", self.frames));
            ui.label(format!("pixels_per_point: {:.2}", ctx.pixels_per_point()));
            ui.label(format!("theme: {:?}", ctx.theme()));
            let _ = ui.button("Mount");
        }
        if self.selftest {
            let n = self.frames;
            if n == 30 && self.mark.is_none() {
                self.mark = Some((n, win::cpu_ms(), Instant::now()));
                ctx.request_repaint_after(Duration::from_millis(3000)); // idle window: no input, no animation
            } else if let Some((f0, c0, t0)) = self.mark {
                if t0.elapsed() >= Duration::from_millis(2900) {
                    println!("idle window {:.1}s: frames={} cpu={}ms ppp={:.2} theme={:?} total_startup_to_idle={:.2}s",
                        t0.elapsed().as_secs_f32(), n - f0, win::cpu_ms() - c0, ctx.pixels_per_point(), ctx.theme(),
                        self.start.elapsed().as_secs_f32());
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    ctx.request_repaint_after(Duration::from_millis(500));
                }
            } else if n < 30 {
                ctx.request_repaint(); // warm-up frames only
            }
        }
    }
}

fn tray() -> Option<tray_icon::TrayIcon> {
    let rgba: Vec<u8> = (0..16 * 16).flat_map(|_| [0x2a, 0x7f, 0xff, 0xff]).collect();
    let icon = tray_icon::Icon::from_rgba(rgba, 16, 16).ok()?;
    tray_icon::TrayIconBuilder::new().with_tooltip("TeleFS spike").with_icon(icon).build().ok()
}

fn main() -> eframe::Result {
    let selftest = std::env::args().any(|a| a == "--selftest");
    let Some(_guard) = win::single_instance("Local\\RustTeleFS-spike-ui") else {
        println!("another instance is already running");
        return Ok(());
    };
    if selftest {
        let second = win::single_instance("Local\\RustTeleFS-spike-ui");
        println!("single-instance second attempt blocked: {}", second.is_none());
        let n = "TeleFSSpikeAutostartTest";
        let ok = win::set_autostart(n, "\"C:\\nonexistent\\spike.exe\" --minimized");
        println!("autostart set={ok} read={:?}", win::get_autostart(n));
        println!("autostart cleared={} readback={:?}", win::clear_autostart(n), win::get_autostart(n));
    }
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([420.0, 240.0]).with_title("Rust-TeleFS spike"),
        ..Default::default()
    };
    eframe::run_native("Rust-TeleFS spike", opts, Box::new(move |_cc| {
        let t = tray();
        if selftest { println!("tray icon created: {}", t.is_some()); }
        Ok(Box::new(App { selftest, start: Instant::now(), frames: 0, mark: None, _tray: t }))
    }))
}
