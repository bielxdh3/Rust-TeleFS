//! Native eframe presentation for the TeleFS desktop app.
//!
//! Rendering translates the model into egui controls and returns user actions. Agent work stays
//! behind `Controller` and `Backend`; this module never talks to Telegram, WinFsp, or the pipe.

use crate::i18n::{tr, trf};
use crate::model::{
    Action, Busy, Connection, Controller, Dialog, ImportPeriod, LoginMethod, LoginStep, Model,
    Page, Screen, ToastKind, TrayEntry, WinFsp, has_password,
};
use crate::tf;
use crate::{
    format, forms,
    platform::PlatformRuntime,
    settings::{AccentChoice, ThemeChoice},
    theme, widgets,
    worker::WorkerBackend,
};
use egui::{Align, Align2, Color32, FontId, Id, Layout, RichText, Sense, Stroke, vec2};
use qrcodegen::{QrCode, QrCodeEcc};
use std::hash::{Hash, Hasher};
use telefs_ipc::protocol::SyncStatus;
use telefs_ipc::protocol::{
    CacheRetention, MAX_RETENTION_AMOUNT, MAX_SNAPSHOT_INTERVAL_SECS, MAX_TRASH_LISTED,
    RetentionUnit,
};
use telefs_ipc::protocol::{ChatKind, CodeVia, DriveInfo, DriveState, FolderSyncState};

/// Ephemeral presentation data. The QR URL is never retained: only a non-reversible hash and its
/// rendered texture remain while the token is current. Clearing the login step drops the texture.
#[derive(Default)]
pub struct ViewCache {
    qr_hash: Option<u64>,
    qr_texture: Option<egui::TextureHandle>,
    theme: Option<ThemeChoice>,
    accent: Option<AccentChoice>,
    zoom: Option<f32>,
}

impl ViewCache {
    fn update_qr(&mut self, ctx: &egui::Context, url: Option<&str>) {
        let Some(url) = url else {
            self.qr_hash = None;
            self.qr_texture = None;
            return;
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        url.hash(&mut hasher);
        let hash = hasher.finish();
        if self.qr_hash == Some(hash) {
            return;
        }
        self.qr_hash = Some(hash);
        self.qr_texture = QrCode::encode_text(url, QrCodeEcc::Medium).ok().map(|qr| {
            let quiet = 4_usize;
            let side = qr.size() as usize + quiet * 2;
            let mut pixels = Vec::with_capacity(side * side);
            for y in 0..side {
                for x in 0..side {
                    let dark = x >= quiet
                        && y >= quiet
                        && x < side - quiet
                        && y < side - quiet
                        && qr.get_module((x - quiet) as i32, (y - quiet) as i32);
                    pixels.push(if dark { Color32::BLACK } else { Color32::WHITE });
                }
            }
            let image = egui::ColorImage::new([side, side], pixels);
            ctx.load_texture("telefs-login-qr", image, egui::TextureOptions::NEAREST)
        });
    }
}

/// Render one frame and return the actions the controller should dispatch after rendering.
pub fn render(ui: &mut egui::Ui, model: &mut Model, cache: &mut ViewCache) -> Vec<Action> {
    let ctx = ui.ctx().clone();
    crate::i18n::set_lang(model.lang());
    if cache.theme != Some(model.prefs.theme)
        || cache.accent != Some(model.prefs.accent)
        || cache.zoom != Some(model.prefs.zoom)
    {
        theme::set_accent(&ctx, model.prefs.accent);
        theme::apply(&ctx, model.prefs.theme, model.prefs.zoom);
        cache.theme = Some(model.prefs.theme);
        cache.accent = Some(model.prefs.accent);
        cache.zoom = Some(model.prefs.zoom);
    }
    cache.update_qr(&ctx, model.qr().map(|(url, _)| url));
    let mut actions = Vec::new();

    if let Some(current_step) = setup_progress_step(model) {
        setup_progress(ui, current_step);
    }

    // Language is chosen on the welcome screen and in Settings; there is no global picker bar.
    match model.screen() {
        Screen::Welcome => render_welcome(ui, model, &mut actions),
        Screen::Connecting => render_connection(ui, model, &mut actions, false),
        Screen::Offline => render_connection(ui, model, &mut actions, true),
        Screen::Loading => render_loading(ui, model, &mut actions),
        Screen::Login(step) => render_login(ui, model, cache, step, &mut actions),
        Screen::Main => {
            // not behind a dialog: it belongs to the screen it was opened on
            if model.dialog.is_none() {
                mouse_history(&ctx, &mut actions);
            }
            render_main(ui, model, &mut actions);
        }
    }

    render_dialog(&ctx, model, &mut actions);
    render_toasts(&ctx, model, &mut actions);
    actions
}

/// The back and forward buttons on the side of the mouse.
fn mouse_history(ctx: &egui::Context, actions: &mut Vec<Action>) {
    ctx.input(|input| {
        for event in &input.events {
            if let egui::Event::PointerButton {
                button,
                pressed: true,
                ..
            } = event
            {
                match button {
                    egui::PointerButton::Extra1 => actions.push(Action::GoBack),
                    egui::PointerButton::Extra2 => actions.push(Action::GoForward),
                    _ => {}
                }
            }
        }
    });
}

const SETUP_STEPS: [&str; 4] = [
    "Language",
    "Start with Windows",
    "Sign in to Telegram",
    "Create your first drive",
];

fn setup_progress_step(model: &Model) -> Option<usize> {
    if model.prefs.first_drive_created || (model.prefs.setup_done && !model.drives.is_empty()) {
        return None;
    }
    Some(match model.screen() {
        Screen::Welcome if model.prefs.lang.is_none() => 0,
        Screen::Welcome => 1,
        Screen::Connecting | Screen::Offline | Screen::Loading | Screen::Login(_) => 2,
        Screen::Main => 3,
    })
}

fn setup_progress(ui: &mut egui::Ui, current_step: usize) {
    let visuals = ui.visuals().clone();
    // Explicit columns: a wrapped row cannot move a whole step down, so the last one was
    // squeezed into a sliver on narrow windows (200% scaling).
    let per_row = if ui.available_width() < 720.0 { 2 } else { 4 };
    ui.columns(per_row, |columns| {
        for (index, step) in SETUP_STEPS.iter().enumerate() {
            let ui = &mut columns[index % per_row];
            let status = if index < current_step {
                "Completed"
            } else if index == current_step {
                "Current"
            } else {
                "Next"
            };
            let title = tr(step).into_owned();
            let number = (index + 1).to_string();
            let accessible = trf(
                "Step {} of 4: {} · {}",
                &[number.clone(), title.clone(), tr(status).into_owned()],
            );
            let item = ui.horizontal(|ui| {
                let (marker, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                let painter = ui.painter();
                match status {
                    "Completed" => {
                        painter.circle_filled(
                            marker.center(),
                            12.0,
                            visuals.widgets.inactive.bg_fill,
                        );
                        painter.text(
                            marker.center(),
                            Align2::CENTER_CENTER,
                            widgets::icon::DONE,
                            widgets::icon_font(13.0),
                            visuals.widgets.inactive.fg_stroke.color,
                        );
                    }
                    "Current" => {
                        painter.circle_filled(marker.center(), 12.0, visuals.selection.bg_fill);
                        painter.text(
                            marker.center(),
                            Align2::CENTER_CENTER,
                            &number,
                            FontId::proportional(12.0),
                            visuals.selection.stroke.color,
                        );
                    }
                    _ => {
                        painter.circle_stroke(
                            marker.center(),
                            11.0,
                            visuals.widgets.noninteractive.bg_stroke,
                        );
                        painter.text(
                            marker.center(),
                            Align2::CENTER_CENTER,
                            &number,
                            FontId::proportional(12.0),
                            visuals.weak_text_color(),
                        );
                    }
                }
                ui.add_space(theme::space::XS);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(format!("{}/4", index + 1))
                            .size(12.0)
                            .color(visuals.weak_text_color()),
                    );
                    let color = if status == "Current" {
                        visuals.text_color()
                    } else {
                        visuals.weak_text_color()
                    };
                    ui.add(
                        egui::Label::new(RichText::new(&title).size(14.0).color(color))
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                });
            });
            item.response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::accesskit::Role::Label, true, &accessible)
            });
            ui.add_space(theme::space::M);
        }
    });
    ui.add_space(theme::space::M);
}

/// A language picker: one button per language, each named in its own language.
fn language_buttons(ui: &mut egui::Ui, current: crate::i18n::Lang, actions: &mut Vec<Action>) {
    language_row(ui, current, actions, false);
}

/// The same picker, centered in its row (welcome screen).
fn centered_language_buttons(
    ui: &mut egui::Ui,
    current: crate::i18n::Lang,
    actions: &mut Vec<Action>,
) {
    language_row(ui, current, actions, true);
}

fn language_row(
    ui: &mut egui::Ui,
    current: crate::i18n::Lang,
    actions: &mut Vec<Action>,
    centered: bool,
) {
    ui.horizontal(|ui| {
        if centered {
            let font = egui::TextStyle::Button.resolve(ui.style());
            let padding = ui.spacing().button_padding.x * 2.0;
            let gaps = ui.spacing().item_spacing.x * (crate::i18n::Lang::ALL.len() - 1) as f32;
            let buttons: f32 = crate::i18n::Lang::ALL
                .iter()
                .map(|lang| {
                    let text = lang.native_name().to_owned();
                    let galley =
                        ui.painter()
                            .layout_no_wrap(text, font.clone(), egui::Color32::WHITE);
                    galley.size().x + padding
                })
                .sum();
            ui.add_space(((ui.available_width() - buttons - gaps) / 2.0).max(0.0));
        }
        for lang in crate::i18n::Lang::ALL {
            let response = ui.selectable_label(lang == current, lang.native_name());
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::accesskit::Role::RadioButton,
                    true,
                    lang == current,
                    lang.native_name(),
                )
            });
            if response.clicked() && lang != current {
                actions.push(Action::SetLanguage(lang));
            }
        }
    });
}

/// The button that turns start-with-Windows off for good (or back on, after an opt-out).
fn autostart_choice(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    if !model.prefs.start_with_windows {
        if widgets::button(
            ui,
            widgets::Kind::Secondary,
            None,
            "Start with Windows",
            true,
        )
        .clicked()
        {
            actions.push(Action::SetAutostart(true));
        }
    } else if widgets::button(
        ui,
        widgets::Kind::Secondary,
        None,
        "Don't start with Windows",
        true,
    )
    .clicked()
    {
        actions.push(Action::DeclineAutostart);
    }
}

fn render_welcome(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.08).max(20.0));
        widgets::brand_mark(ui, 56.0);
        ui.add_space(theme::space::M);
        widgets::title(ui, "Welcome to TeleFS", 26.0);
        ui.add_space(theme::space::L);
        ui.scope(|ui| {
            ui.set_max_width(560.0);
            widgets::card(ui, |ui| {
                widgets::title(ui, "Choose your language", 18.0);
                ui.add_space(theme::space::S);
                centered_language_buttons(ui, model.lang(), actions);
                ui.add_space(theme::space::XS);
            });
            ui.add_space(theme::space::M);
            widgets::card(ui, |ui| {
                widgets::title(ui, "Start with Windows", 18.0);
                ui.add_space(theme::space::M);
                autostart_choice(ui, model, actions);
            });
        });
        ui.add_space(theme::space::L);
        if widgets::button(ui, widgets::Kind::Primary, None, "Get started", true).clicked() {
            actions.push(Action::FinishSetup);
        }
    });
}

fn render_connection(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>, offline: bool) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.20).max(32.0));
        widgets::brand_mark(ui, 72.0);
        ui.add_space(theme::space::L);
        widgets::title(ui, "TeleFS", 30.0);
        ui.add_space(theme::space::S);
        if offline {
            widgets::badge(ui, "Agent unavailable", widgets::Tone::Warning);
            if has_uncovered_restore_uncertainty(model) {
                ui.add_space(theme::space::M);
                restore_outcome_banner(ui);
            }
            ui.add_space(theme::space::L);
            ui.scope(|ui| {
                ui.set_max_width(500.0);
                widgets::card(ui, |ui| {
                    widgets::title(ui, "Your drives stay with the agent", 18.0);
                    ui.add_space(theme::space::XS);
                    let reason = match &model.connection {
                        Connection::Offline { reason } => short_error(reason),
                        _ => "The local agent is not responding.".to_owned(),
                    };
                    widgets::muted(ui, reason);
                    if let Some(error) = model.start_error() {
                        ui.add_space(theme::space::S);
                        widgets::small_muted(ui, "Why the agent could not start");
                        match crate::start_error::friendly(&error.code) {
                            Some(text) => {
                                widgets::muted(ui, text);
                                if !error.detail.is_empty() {
                                    advanced(ui, |ui| {
                                        widgets::small_muted(
                                            ui,
                                            format!(
                                                "{}: {}",
                                                crate::i18n::tr("Details"),
                                                error.detail
                                            ),
                                        );
                                    });
                                }
                            }
                            None => {
                                widgets::muted(ui, short_error(&error.detail));
                            }
                        }
                    }
                    ui.add_space(theme::space::M);
                    ui.vertical_centered(|ui| {
                        if widgets::button(
                            ui,
                            widgets::Kind::Primary,
                            Some(widgets::icon::REFRESH),
                            "Try again",
                            true,
                        )
                        .clicked()
                        {
                            actions.push(Action::Reconnect);
                        }
                        if model.env.can_start_agent
                            && widgets::button(
                                ui,
                                widgets::Kind::Secondary,
                                Some(widgets::icon::PLAY),
                                "Start agent",
                                true,
                            )
                            .clicked()
                        {
                            actions.push(Action::StartAgent);
                        }
                    });
                });
            });
        } else {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new());
                widgets::muted(ui, "Connecting to your local agent…");
            });
        }
        ui.add_space(theme::space::L);
    });
}

fn render_loading(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    // a saved login waits here while Telegram cannot be reached: the proxy is set from here
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.32).max(32.0));
            ui.add(egui::Spinner::new());
            ui.add_space(theme::space::M);
            widgets::title(ui, "Starting the agent and connecting to Telegram...", 20.0);
            ui.add_space(theme::space::L);
            ui.scope(|ui| {
                ui.set_max_width(640.0);
                if !crate::proxy::panel(ui, model, actions) {
                    crate::proxy::link(ui, model, actions);
                }
            });
        });
    });
}

fn render_login(
    ui: &mut egui::Ui,
    model: &mut Model,
    cache: &ViewCache,
    step: LoginStep,
    actions: &mut Vec<Action>,
) {
    // with the proxy recommendation, or its card, taller than the smallest window
    egui::ScrollArea::vertical().show(ui, |ui| {
        login_page(ui, model, cache, step, actions);
    });
}

fn login_page(
    ui: &mut egui::Ui,
    model: &mut Model,
    cache: &ViewCache,
    step: LoginStep,
    actions: &mut Vec<Action>,
) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.ctx().content_rect().height() * 0.08).max(20.0));
        widgets::brand_mark(ui, 56.0);
        ui.add_space(theme::space::M);
        widgets::title(ui, "Connect your Telegram account", 26.0);
        ui.add_space(theme::space::XL);

        ui.scope(|ui| {
            ui.set_max_width(640.0);
            if model.proxy_panel && model.proxy.is_some() {
                crate::proxy::panel(ui, model, actions);
                return;
            }
            crate::proxy::recommend(ui, model, actions);
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    let qr_selected = model.login.method == LoginMethod::Qr;
                    if login_method_button(ui, "Scan a QR code", qr_selected) {
                        actions.push(Action::SetLoginMethod(LoginMethod::Qr));
                    }
                    let phone_selected = model.login.method == LoginMethod::Phone;
                    if login_method_button(ui, "Use phone number", phone_selected) {
                        actions.push(Action::SetLoginMethod(LoginMethod::Phone));
                    }
                });
                ui.add_space(theme::space::M);
                match step {
                    LoginStep::Qr => render_qr_step(ui, model, cache, actions),
                    LoginStep::Phone => render_phone_step(ui, model, actions),
                    LoginStep::Code => render_code_step(ui, model, actions),
                    LoginStep::Password { hint } => render_password_step(ui, model, hint, actions),
                }
            });
            ui.add_space(theme::space::M);
            crate::proxy::link(ui, model, actions);
        });
    });
}

fn login_method_button(ui: &mut egui::Ui, label: &str, selected: bool) -> bool {
    let label = tr(label);
    let response = ui.selectable_label(selected, label.as_ref());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::accesskit::Role::Tab, true, selected, label.as_ref())
    });
    response.clicked()
}

fn render_qr_step(ui: &mut egui::Ui, model: &Model, cache: &ViewCache, actions: &mut Vec<Action>) {
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            widgets::title(ui, "Scan with Telegram", 18.0);
            ui.add_space(theme::space::XS);
            widgets::muted(
                ui,
                "Open Telegram on your phone, then scan this one-time code.",
            );
            ui.add_space(theme::space::M);
            if let Some((_, seconds)) = model.qr() {
                widgets::badge(
                    ui,
                    &tf!("Expires in {}", format::duration_secs(seconds as u64)),
                    widgets::Tone::Warning,
                );
                if seconds == 0 || model.qr_stale() {
                    ui.add_space(theme::space::M);
                    if widgets::button(
                        ui,
                        widgets::Kind::Secondary,
                        Some(widgets::icon::REFRESH),
                        "Refresh code",
                        true,
                    )
                    .clicked()
                    {
                        actions.push(Action::RefreshQr);
                    }
                }
            } else if model.qr_stale() {
                ui.add_space(theme::space::M);
                if widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::REFRESH),
                    "Refresh code",
                    true,
                )
                .clicked()
                {
                    actions.push(Action::RefreshQr);
                }
            } else if model.is_busy(&Busy::Login) {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    widgets::muted(ui, "Preparing a secure QR code…");
                });
            } else {
                widgets::muted(ui, "Requesting a one-time code from Telegram…");
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            if let Some(texture) = &cache.qr_texture {
                ui.add(
                    egui::Image::new((texture.id(), vec2(192.0, 192.0)))
                        .alt_text("One-time Telegram sign-in QR code")
                        .sense(Sense::hover()),
                );
            } else {
                ui.allocate_ui(vec2(192.0, 192.0), |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.add(egui::Spinner::new());
                    });
                });
            }
        });
    });
    if let Some(error) = &model.login.error {
        ui.add_space(theme::space::M);
        error_message(ui, error);
    }
}

fn render_phone_step(ui: &mut egui::Ui, model: &mut Model, actions: &mut Vec<Action>) {
    widgets::title(ui, "Sign in with your phone", 18.0);
    ui.add_space(theme::space::M);
    widgets::field(
        ui,
        "Phone number",
        &mut model.login.phone.0,
        "+1 415 555 0100",
        false,
        32,
    );
    if let Some(error) = &model.login.error {
        ui.add_space(theme::space::XS);
        error_message(ui, error);
    }
    ui.add_space(theme::space::M);
    let busy = model.is_busy(&Busy::Login);
    if widgets::button(
        ui,
        widgets::Kind::Primary,
        Some(widgets::icon::PHONE),
        if busy {
            "Sending…"
        } else {
            "Send sign-in code"
        },
        !busy,
    )
    .clicked()
    {
        actions.push(Action::SubmitPhone);
    }
}

fn render_code_step(ui: &mut egui::Ui, model: &mut Model, actions: &mut Vec<Action>) {
    let delivery = model.login.code_delivery.map(|(d, _)| d);
    let by_email = delivery.is_some_and(|d| {
        matches!(
            d.via,
            CodeVia::Email | CodeVia::EmailSetup | CodeVia::EmailSetupSent
        )
    });
    if !by_email {
        widgets::title(ui, "Enter the Telegram code", 18.0);
        if let Some(phone) = model.login.code_sent_to.as_ref() {
            widgets::muted(ui, tf!("We sent a code to {}.", mask_phone(&phone.0)));
        }
    }
    let sent = delivery.and_then(|d| match d.via {
        CodeVia::App => Some("Sent to your Telegram app."),
        CodeVia::Sms => Some("Sent by SMS."),
        CodeVia::Call => Some("Told in a phone call."),
        CodeVia::Email => Some("Sent to your login e-mail."),
        CodeVia::EmailSetupSent => Some("Check your e-mail for the code."),
        CodeVia::EmailSetup | CodeVia::Other => None,
    });
    if let Some(sent) = sent {
        widgets::small_muted(ui, sent);
    }
    // Telegram sends no code until the account has a login e-mail.
    if delivery.is_some_and(|d| d.via == CodeVia::EmailSetup) {
        ui.add_space(theme::space::M);
        widgets::field(
            ui,
            "Login e-mail",
            &mut model.login.email.0,
            "you@example.com",
            false,
            254,
        );
        if let Some(error) = &model.login.error {
            error_message(ui, error);
        }
        ui.add_space(theme::space::M);
        let enabled = !model.is_busy(&Busy::Login);
        if widgets::button(ui, widgets::Kind::Primary, None, "Send code", enabled).clicked() {
            actions.push(Action::SubmitLoginEmail);
        }
        if widgets::button(ui, widgets::Kind::Ghost, None, "Start over", true).clicked() {
            actions.push(Action::RestartLogin);
        }
        return;
    }
    if let Some(wait) = model.resend_wait_secs() {
        let label = tr(match delivery.and_then(|d| d.next) {
            Some(CodeVia::Call) => "Call me",
            Some(CodeVia::Sms) => "Send by SMS",
            _ => "Send again",
        });
        let label = if wait > 0 {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
            format!("{label} ({wait} s)")
        } else {
            label.into_owned()
        };
        let enabled = wait == 0 && !model.is_busy(&Busy::Login);
        if widgets::button(ui, widgets::Kind::Ghost, None, &label, enabled).clicked() {
            actions.push(Action::ResendCode);
        }
    }
    ui.add_space(theme::space::M);
    widgets::field(
        ui,
        "Sign-in code",
        &mut model.login.code.0,
        "Digits from Telegram",
        true,
        forms::MAX_CODE_PASTE,
    );
    // A pasted Telegram message keeps only its code.
    let code = forms::clean_code(&model.login.code.0);
    if code != model.login.code.0 {
        model.login.code.0 = code;
    }
    if let Some(error) = &model.login.error {
        ui.add_space(theme::space::XS);
        error_message(ui, error);
    }
    ui.add_space(theme::space::M);
    let busy = model.is_busy(&Busy::Login);
    ui.horizontal(|ui| {
        if widgets::button(
            ui,
            widgets::Kind::Primary,
            Some(widgets::icon::DONE),
            if busy { "Checking…" } else { "Continue" },
            !busy,
        )
        .clicked()
        {
            actions.push(Action::SubmitCode);
        }
        if widgets::button(ui, widgets::Kind::Ghost, None, "Start over", !busy).clicked() {
            actions.push(Action::RestartLogin);
        }
    });
}

/// Its own string: it is the part of the removal's warning that may change.
const PASSWORD_GONE_FOR_GOOD: &str = "A password cannot be set on this drive again.";

/// The hint the person wrote for this drive's password, where the password is asked.
fn saved_hint(ui: &mut egui::Ui, drives: &[telefs_ipc::protocol::DriveInfo], id: &str) {
    if let Some(hint) = (drives.iter().find(|d| d.id == id && !d.password_removed))
        .and_then(|d| d.password_hint.as_ref())
    {
        widgets::small_muted(ui, tf!("Password hint: {}", hint));
    }
}

fn hint_field(ui: &mut egui::Ui, value: &mut String) {
    widgets::field(
        ui,
        "Password hint (optional)",
        value,
        "Not the password itself",
        false,
        telefs_core::crypto::MAX_HINT_CHARS,
    );
}

fn render_password_step(
    ui: &mut egui::Ui,
    model: &mut Model,
    hint: Option<String>,
    actions: &mut Vec<Action>,
) {
    widgets::title(ui, "Two-step verification", 18.0);
    if let Some(hint) = hint.filter(|h| !h.trim().is_empty()) {
        ui.add_space(theme::space::XS);
        widgets::small_muted(ui, tf!("Telegram password hint: {}", short_error(&hint)));
    }
    ui.add_space(theme::space::M);
    widgets::field(
        ui,
        "Telegram password",
        &mut model.login.password.0,
        "Password",
        true,
        256,
    );
    if let Some(error) = &model.login.error {
        ui.add_space(theme::space::XS);
        error_message(ui, error);
    }
    ui.add_space(theme::space::M);
    let busy = model.is_busy(&Busy::Login);
    ui.horizontal(|ui| {
        if widgets::button(
            ui,
            widgets::Kind::Primary,
            Some(widgets::icon::LOCK),
            if busy { "Verifying…" } else { "Sign in" },
            !busy,
        )
        .clicked()
        {
            actions.push(Action::SubmitPassword);
        }
        if widgets::button(ui, widgets::Kind::Ghost, None, "Start over", !busy).clicked() {
            actions.push(Action::RestartLogin);
        }
    });
}

fn mask_phone(phone: &str) -> String {
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 5 {
        return "your phone".into();
    }
    tf!("phone ending in {}", &digits[digits.len() - 4..])
}

fn short_error(message: &str) -> String {
    message
        .chars()
        .filter(|c| !c.is_control())
        .take(240)
        .collect()
}

fn error_message(ui: &mut egui::Ui, message: &str) {
    error_banner(ui, message, |_| {});
}

fn closable_error(ui: &mut egui::Ui, drive: &str, message: &str, actions: &mut Vec<Action>) {
    error_banner(ui, message, |ui| {
        if widgets::icon_button(ui, widgets::icon::CLOSE, "Dismiss notification", true).clicked() {
            actions.push(Action::DismissCardError(drive.into()));
        }
    });
}

fn error_banner(ui: &mut egui::Ui, message: &str, actions: impl FnOnce(&mut egui::Ui)) {
    widgets::banner(
        ui,
        widgets::Tone::Danger,
        widgets::icon::ERROR,
        "There was a problem",
        &short_error(&crate::model::localized_message(message)),
        actions,
    );
}

fn render_main(ui: &mut egui::Ui, model: &mut Model, actions: &mut Vec<Action>) {
    let palette = *theme::Palette::current(ui.ctx());
    let available = ui.available_size();
    let gaps = theme::space::M + ui.spacing().item_spacing.x * 2.0;
    let content_width = (available.x - 220.0 - gaps).max(200.0);
    egui::Frame::new().fill(palette.bg).show(ui, |ui| {
        ui.set_min_size(available);
        ui.vertical(|ui| {
            render_topbar(ui, model, actions);
            if has_uncovered_restore_uncertainty(model) {
                ui.add_space(theme::space::S);
                restore_outcome_banner(ui);
            }
            lost_files_banners(ui, model, actions);
            if model.telegram_unreachable && model.page != Page::Settings {
                ui.add_space(theme::space::S);
                crate::proxy::recommend(ui, model, actions);
            }
            ui.add_space(theme::space::S);
            let content_height = ui.available_height();
            ui.horizontal(|ui| {
                render_sidebar(ui, model, actions, content_height);
                ui.add_space(theme::space::M);
                ui.allocate_ui_with_layout(
                    vec2(content_width, content_height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt(("main-content", model.page))
                            .max_width(content_width)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                // A right gutter keeps the cards off the scrollbar.
                                egui::Frame::new()
                                    .inner_margin(egui::Margin {
                                        right: theme::space::M as i8,
                                        ..egui::Margin::ZERO
                                    })
                                    .show(ui, |ui| {
                                        // The uploads page sets its own top padding.
                                        if model.page != Page::Uploads {
                                            ui.add_space(theme::space::L);
                                        }
                                        match model.page {
                                            Page::Drives => drives_page(ui, model, actions),
                                            Page::Uploads => {
                                                let totals = model.total_transfers();
                                                let asked = crate::uploads::render(
                                                    ui,
                                                    &mut model.uploads,
                                                    &model.drives,
                                                    model.unix_now.saturating_mul(1_000),
                                                    totals.failed,
                                                    totals.failed_bytes,
                                                    model.prefs.write_mode,
                                                );
                                                // Cancelling removes the file, so it asks first.
                                                actions.extend(asked.into_iter().map(|action| {
                                                    match action {
                                                        Action::CancelUploadExact {
                                                            drive,
                                                            node,
                                                            path,
                                                            publication_id,
                                                        } => Action::AskCancelUpload {
                                                            drive,
                                                            node,
                                                            path,
                                                            publication_id,
                                                        },
                                                        other => other,
                                                    }
                                                }));
                                                ui.add_space(theme::space::XL);
                                                transfer_cards(ui, model, actions);
                                            }
                                            Page::Backup => backup_page(ui, model, actions),
                                            Page::Settings => settings_page(ui, model, actions),
                                            Page::About => about_page(ui, model, actions),
                                        }
                                        ui.add_space(theme::space::XXL);
                                    });
                            });
                    },
                );
            });
        });
    });
}

fn restore_outcome_banner(ui: &mut egui::Ui) {
    widgets::banner(
        ui,
        widgets::Tone::Warning,
        widgets::icon::WARNING,
        "Restore result not confirmed",
        "The agent may still be processing this restore or may have completed it. Wait for its reply and check the drive before trying again.",
        |_| {},
    );
}

fn lost_files_banners(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    for drive in model.drives.iter().filter(|d| d.lost.total > 0) {
        ui.add_space(theme::space::S);
        let body = tf!(
            "{}: {} files were only in memory when TeleFS stopped.",
            drive.name,
            drive.lost.total
        );
        widgets::banner(
            ui,
            widgets::Tone::Danger,
            widgets::icon::WARNING,
            "Copy these files again",
            &body,
            |ui| {
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(("lost-files", &drive.id))
                        .max_height(96.0)
                        .show(ui, |ui| {
                            for path in &drive.lost.paths {
                                widgets::small_muted(ui, path);
                            }
                            let more = drive.lost.total - drive.lost.paths.len() as u64;
                            if more > 0 {
                                widgets::small_muted(ui, tf!("and {} more", more));
                            }
                        });
                    if widgets::button(ui, widgets::Kind::Ghost, None, "Dismiss", true).clicked() {
                        actions.push(Action::DismissLostFiles(drive.id.clone()));
                    }
                });
            },
        );
    }
}

fn has_uncovered_restore_uncertainty(model: &Model) -> bool {
    model.restore_uncertain.iter().any(|drive| {
        !matches!(
            &model.dialog,
            Some(Dialog::Restore {
                drive: dialog_drive,
                ..
            }) if dialog_drive == drive
        )
    })
}

fn render_topbar(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    egui::Frame::new()
        .fill(theme::Palette::current(ui.ctx()).surface)
        .inner_margin(egui::Margin::symmetric(20, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                widgets::brand_mark(ui, 34.0);
                ui.vertical(|ui| {
                    widgets::title(ui, "TeleFS", 17.0);
                    widgets::small_muted(ui, "Your Telegram-backed drives");
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::button(
                        ui,
                        widgets::Kind::Ghost,
                        Some(widgets::icon::POWER),
                        "Quit",
                        true,
                    )
                    .clicked()
                    {
                        actions.push(Action::Quit);
                    }
                    ui.add_space(theme::space::M);
                    widgets::badge(ui, "Telegram connected", widgets::Tone::Success);
                    if model.env.winfsp == WinFsp::Missing {
                        ui.add_space(theme::space::S);
                        widgets::badge(ui, "WinFsp needed", widgets::Tone::Warning);
                    }
                });
            });
        });
}

fn render_sidebar(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>, height: f32) {
    let size = vec2(220.0, height);
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
        egui::Frame::new()
            .fill(theme::Palette::current(ui.ctx()).surface)
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                ui.set_min_height(ui.available_height());
                egui::ScrollArea::vertical()
                    .id_salt("sidebar")
                    .scroll_source(
                        egui::scroll_area::ScrollSource::MOUSE_WHEEL
                            | egui::scroll_area::ScrollSource::SCROLL_BAR,
                    )
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(theme::space::S);
                        widgets::small_muted(ui, "WORKSPACE");
                        ui.add_space(theme::space::S);
                        for page in Page::ALL {
                            let selected = model.page == page;
                            if widgets::button(
                                ui,
                                if selected {
                                    widgets::Kind::Secondary
                                } else {
                                    widgets::Kind::Ghost
                                },
                                Some(page_icon(page)),
                                page.title(),
                                true,
                            )
                            .clicked()
                            {
                                actions.push(Action::Navigate(page));
                            }
                            ui.add_space(2.0);
                        }
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.add_space(theme::space::S);
                            widgets::small_muted(
                                ui,
                                tf!(
                                    "Agent {}",
                                    model
                                        .agent
                                        .as_ref()
                                        .map_or(tr("starting").into_owned(), |a| a
                                            .agent_version
                                            .clone())
                                ),
                            );
                            ui.horizontal(|ui| {
                                widgets::badge(ui, "Online", widgets::Tone::Success);
                                widgets::small_muted(
                                    ui,
                                    tf!(
                                        "{} drive{}",
                                        model.drives.len(),
                                        if model.drives.len() == 1 { "" } else { "s" }
                                    ),
                                );
                            });
                            ui.separator();
                            if widgets::button(
                                ui,
                                widgets::Kind::Ghost,
                                Some(widgets::icon::ACCOUNT),
                                "Sign out…",
                                true,
                            )
                            .clicked()
                            {
                                actions.push(Action::AskLogout);
                            }
                        });
                    });
            });
    });
}

fn page_icon(page: Page) -> &'static str {
    match page {
        Page::Drives => widgets::icon::DRIVE,
        Page::Uploads => widgets::icon::UPLOAD,
        Page::Backup => widgets::icon::HISTORY,
        Page::Settings => widgets::icon::SETTINGS,
        Page::About => widgets::icon::INFO,
    }
}

fn page_heading(ui: &mut egui::Ui, title: &str) {
    widgets::title(ui, title, 28.0);
    ui.add_space(theme::space::L);
}

/// Width of one of `count` summary cards sharing a row; never narrower than a readable card.
fn summary_card_width(ui: &egui::Ui, count: usize) -> f32 {
    let gap = ui.spacing().item_spacing.x;
    let share = (ui.available_width() - gap * (count as f32 - 1.0)) / count as f32;
    // One pixel of slack: rounding must not push the last card onto a new row.
    (share - 1.0).max(170.0)
}

fn summary_card(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    value: impl Into<String>,
    detail: impl Into<String>,
    tone: widgets::Tone,
) {
    let detail = detail.into();
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        widgets::card(ui, |ui| {
            widgets::small_muted(ui, label);
            ui.add_space(theme::space::XS);
            widgets::title(ui, &value.into(), 22.0);
            ui.add_space(theme::space::XS);
            widgets::badge(ui, &detail, tone);
        });
    });
}

fn drives_page(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| page_heading(ui, "Drives"));
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            if widgets::button(
                ui,
                widgets::Kind::Primary,
                Some(widgets::icon::ADD),
                "Add drive",
                true,
            )
            .clicked()
            {
                actions.push(Action::OpenAddDrive);
            }
        });
    });

    if model.env.winfsp == WinFsp::Missing {
        widgets::banner(
            ui,
            widgets::Tone::Warning,
            widgets::icon::WARNING,
            "Install WinFsp to mount drives in Explorer",
            "",
            |ui| {
                if widgets::button(
                    ui,
                    widgets::Kind::Primary,
                    Some(widgets::icon::LINK),
                    "Get WinFsp",
                    true,
                )
                .clicked()
                {
                    actions.push(Action::GetWinFsp);
                }
                if widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::REFRESH),
                    "Check again",
                    true,
                )
                .clicked()
                {
                    actions.push(Action::CheckWinFsp);
                }
            },
        );
        ui.add_space(theme::space::L);
    }

    let total = model.total_transfers();
    let card_width = summary_card_width(ui, 3);
    ui.with_layout(
        Layout::left_to_right(Align::Min).with_main_wrap(true),
        |ui| {
            summary_card(
                ui,
                card_width,
                "DRIVES",
                model.drives.len().to_string(),
                "Configured",
                widgets::Tone::Accent,
            );
            summary_card(
                ui,
                card_width,
                "MOUNTED",
                model
                    .drives
                    .iter()
                    .filter(|d| d.state == DriveState::Mounted)
                    .count()
                    .to_string(),
                "In Explorer",
                widgets::Tone::Success,
            );
            summary_card(
                ui,
                card_width,
                "PENDING UPLOAD",
                format::bytes(total.pending_bytes),
                "Bytes to confirm",
                if total.pending_bytes > 0 {
                    widgets::Tone::Warning
                } else {
                    widgets::Tone::Neutral
                },
            );
        },
    );
    ui.add_space(theme::space::L);

    if model.drives.is_empty() {
        widgets::card(ui, |ui| {
            ui.vertical_centered(|ui| {
                widgets::brand_mark(ui, 48.0);
                ui.add_space(theme::space::S);
                widgets::title(ui, "Create your first drive", 20.0);
                ui.add_space(theme::space::M);
                if widgets::button(
                    ui,
                    widgets::Kind::Primary,
                    Some(widgets::icon::ADD),
                    "Add a drive",
                    true,
                )
                .clicked()
                {
                    actions.push(Action::OpenAddDrive);
                }
            });
        });
    } else {
        for drive in &model.drives {
            drive_card(ui, drive, model, actions);
            ui.add_space(theme::space::M);
        }
    }
}

mod versions;

/// Technical settings, closed until asked for.
fn advanced(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    // a fixed id: a change of language must not close an open section
    egui::CollapsingHeader::new(tr("Advanced").into_owned())
        .id_salt("advanced")
        .show(ui, add);
}

/// A number that is only typed: it never drags. `unit`, when there is one, stays beside it.
/// Returns the box and the number it holds now.
fn number_box(
    ui: &mut egui::Ui,
    value: f64,
    range: std::ops::RangeInclusive<f64>,
    decimals: usize,
    unit: &str,
) -> (egui::Response, f64) {
    let id = ui.next_auto_id();
    // what is being typed; without focus the box shows the value
    let draft = ui.data(|data| data.get_temp::<String>(id));
    let mut text = draft.unwrap_or_else(|| format::localized(&format!("{value:.decimals$}")));
    let response = ui.add(egui::TextEdit::singleline(&mut text).desired_width(56.0));
    // a whole number takes digits only, so "1.000" is a thousand and not one
    if decimals == 0 {
        text.retain(|c| c.is_ascii_digit());
    }
    let typed = text.trim().replace(',', ".").parse::<f64>().ok();
    let new = match typed {
        Some(typed) if response.lost_focus() => typed.clamp(*range.start(), *range.end()),
        Some(typed) if response.changed() && range.contains(&typed) => typed,
        _ => value,
    };
    // asked outside the closure: both take the context's lock
    let focused = response.has_focus();
    ui.data_mut(|data| {
        if focused {
            data.insert_temp(id, text);
        } else {
            data.remove_temp::<String>(id);
        }
    });
    if !unit.is_empty() {
        ui.label(unit);
    }
    (response, new)
}

/// A size in GB: a slider that drags and a box to type it, both named by `label`.
fn gb_row(ui: &mut egui::Ui, label: egui::Id, gb: &mut u32, range: std::ops::RangeInclusive<u32>) {
    ui.horizontal(|ui| {
        ui.add(egui::Slider::new(gb, range.clone()).show_value(false))
            .labelled_by(label);
        let limits = f64::from(*range.start())..=f64::from(*range.end());
        let (response, typed) = number_box(ui, f64::from(*gb), limits, 0, "GB");
        response.labelled_by(label);
        *gb = typed as u32;
    });
}

/// Size mode and size, shared by the add-drive and drive settings dialogs.
fn cache_limits(ui: &mut egui::Ui, gb: &mut u32, unlimited: &mut bool) {
    let title = ui.label(tr("Cache for opening files (on disk)"));
    widgets::small_muted(ui, "Not the RAM used to copy files to the drive.");
    ui.radio_value(unlimited, false, tr("Use a size limit"));
    ui.add_enabled_ui(!*unlimited, |ui| {
        gb_row(ui, title.id, gb, forms::CACHE_GB_RANGE);
    });
    ui.radio_value(unlimited, true, tr("Don't use a size limit"));
}

/// Age-based cleanup of the read cache.
fn cache_age(ui: &mut egui::Ui, retention: &mut CacheRetention) {
    let label = ui.label(tr("Remove from cache what has not been opened in"));
    ui.horizontal(|ui| {
        let range = 1.0..=f64::from(MAX_RETENTION_AMOUNT);
        let (response, typed) = number_box(ui, f64::from(retention.amount), range, 0, "");
        response.labelled_by(label.id);
        retention.amount = typed as _;
        egui::ComboBox::from_id_salt("cache_retention_unit")
            .selected_text(tr(unit_name(retention.unit)))
            .show_ui(ui, |ui| {
                for unit in [
                    RetentionUnit::Days,
                    RetentionUnit::Weeks,
                    RetentionUnit::Months,
                ] {
                    ui.selectable_value(&mut retention.unit, unit, tr(unit_name(unit)));
                }
            })
            .response
            .labelled_by(label.id);
    });
}

fn unit_name(unit: RetentionUnit) -> &'static str {
    match unit {
        RetentionUnit::Days => "days",
        RetentionUnit::Weeks => "weeks",
        RetentionUnit::Months => "months",
    }
}

fn partly_unmounted_notice(ui: &mut egui::Ui) {
    widgets::banner(
        ui,
        widgets::Tone::Warning,
        widgets::icon::WARNING,
        "Partly unmounted",
        "Syncing and backups are stopped. Unmount this drive again to finish, then mount it.",
        |_| {},
    );
}

fn drive_card(ui: &mut egui::Ui, drive: &DriveInfo, model: &Model, actions: &mut Vec<Action>) {
    let id = drive.id.clone();
    let busy = model.is_busy(&Busy::Drive(id.clone()));
    let transfer = model.transfers.get(&id).copied().unwrap_or_default();
    let cache_limit = if transfer.cache_limit > 0 {
        transfer.cache_limit
    } else {
        drive.options.cache_limit
    };
    let (state, tone) = match drive.state {
        DriveState::Stopped => ("Stopped", widgets::Tone::Neutral),
        DriveState::Locked => ("Locked", widgets::Tone::Warning),
        DriveState::Mounted => ("Mounted", widgets::Tone::Success),
        DriveState::Error => ("Needs attention", widgets::Tone::Danger),
    };

    widgets::card(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    widgets::title(ui, &drive.name, 19.0);
                    widgets::badge(ui, state, tone);
                    if has_password(drive) {
                        widgets::badge(ui, "Encrypted", widgets::Tone::Accent);
                    }
                });
                let mount = drive
                    .mounted_at
                    .as_deref()
                    .unwrap_or(&drive.options.mount_point);
                widgets::small_muted(ui, tf!("{}  ·  {}", mount, drive.options.label));
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if widgets::button(
                    ui,
                    widgets::Kind::Ghost,
                    Some(widgets::icon::SETTINGS),
                    "Drive settings",
                    !busy,
                )
                .clicked()
                {
                    actions.push(Action::OpenDriveSettings(id.clone()));
                }
            });
        });
        if drive.partly_unmounted {
            ui.add_space(theme::space::XS);
            partly_unmounted_notice(ui);
        }
        // the drive's own error is its state and stays; a reported one can be closed
        if let Some(error) = &drive.last_error {
            ui.add_space(theme::space::XS);
            error_message(ui, error);
        } else if let Some(error) = model.card_errors.get(&id) {
            ui.add_space(theme::space::XS);
            closable_error(ui, &id, error, actions);
        }
        ui.add_space(theme::space::M);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                widgets::small_muted(ui, "LOCAL STAGING CACHE");
                widgets::meter(
                    ui,
                    if drive.options.cache_unlimited {
                        0.0
                    } else {
                        format::ratio(transfer.cache_used, cache_limit)
                    },
                    widgets::Tone::Accent,
                    240.0,
                    "Local cache usage",
                );
            });
            ui.vertical(|ui| {
                widgets::muted(
                    ui,
                    if drive.options.cache_unlimited {
                        tf!("{} used, no size limit", format::bytes(transfer.cache_used))
                    } else {
                        tf!(
                            "{} of {} used",
                            format::bytes(transfer.cache_used),
                            format::bytes(cache_limit)
                        )
                    },
                );
                if transfer.cache_dirty_bytes > 0 {
                    widgets::small_muted(
                        ui,
                        tf!(
                            "{} awaiting remote confirmation",
                            format::bytes(transfer.cache_dirty_bytes)
                        ),
                    );
                }
            });
        });
        ui.add_space(theme::space::M);
        ui.horizontal_wrapped(|ui| {
            match drive.state {
                DriveState::Mounted => {
                    if widgets::button(
                        ui,
                        widgets::Kind::Primary,
                        Some(widgets::icon::FOLDER_OPEN),
                        "Open in Explorer",
                        !busy,
                    )
                    .clicked()
                    {
                        actions.push(Action::OpenDrive(id.clone()));
                    }
                    if widgets::button(
                        ui,
                        widgets::Kind::Secondary,
                        Some(widgets::icon::STOP),
                        "Unmount",
                        !busy,
                    )
                    .clicked()
                    {
                        actions.push(Action::Unmount(id.clone()));
                    }
                }
                DriveState::Locked => {
                    if widgets::button(
                        ui,
                        widgets::Kind::Primary,
                        Some(widgets::icon::UNLOCK),
                        "Unlock",
                        !busy,
                    )
                    .clicked()
                    {
                        actions.push(Action::AskUnlock(id.clone()));
                    }
                }
                DriveState::Error if drive.partly_unmounted => {
                    if widgets::button(
                        ui,
                        widgets::Kind::Primary,
                        Some(widgets::icon::STOP),
                        "Unmount",
                        !busy,
                    )
                    .clicked()
                    {
                        actions.push(Action::Unmount(id.clone()));
                    }
                    // files that did not upload may have to be copied out first
                    if drive.mounted_at.is_some()
                        && widgets::button(
                            ui,
                            widgets::Kind::Secondary,
                            Some(widgets::icon::FOLDER_OPEN),
                            "Open in Explorer",
                            !busy,
                        )
                        .clicked()
                    {
                        actions.push(Action::OpenDrive(id.clone()));
                    }
                }
                DriveState::Stopped | DriveState::Error => {
                    if widgets::button(
                        ui,
                        widgets::Kind::Primary,
                        Some(widgets::icon::PLAY),
                        "Mount",
                        !busy && model.env.winfsp != WinFsp::Missing,
                    )
                    .clicked()
                    {
                        actions.push(Action::Mount(id.clone()));
                    }
                }
            }
            if drive.password_removed {
                // no password here, and none can be set again
            } else if drive.encrypted {
                if widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::KEY),
                    "Change password",
                    !busy,
                )
                .clicked()
                {
                    actions.push(Action::AskChangePassword(id.clone()));
                }
                // the agent takes a password off a mounted drive only
                if drive.state == DriveState::Mounted
                    && widgets::button(
                        ui,
                        widgets::Kind::Secondary,
                        Some(widgets::icon::UNLOCK),
                        "Remove password",
                        !busy,
                    )
                    .clicked()
                {
                    actions.push(Action::AskRemovePassword(id.clone()));
                }
                // set up on a mounted drive: this PC publishes it with the drive's file list
                if drive.state == DriveState::Mounted
                    && widgets::button(
                        ui,
                        widgets::Kind::Secondary,
                        Some(widgets::icon::SHIELD),
                        "Password recovery",
                        !busy,
                    )
                    .clicked()
                {
                    actions.push(Action::AskRecovery(id.clone()));
                }
                if widgets::button(
                    ui,
                    widgets::Kind::Ghost,
                    Some(widgets::icon::LOCK),
                    "Turn encryption off",
                    !busy,
                )
                .clicked()
                {
                    actions.push(Action::AskDisableEncryption(id.clone()));
                }
            } else if widgets::button(
                ui,
                widgets::Kind::Secondary,
                Some(widgets::icon::SHIELD),
                "Turn encryption on",
                !busy,
            )
            .clicked()
            {
                actions.push(Action::AskEnableEncryption(id.clone()));
            }
            if drive.state == DriveState::Mounted
                && widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::HISTORY),
                    "Recycle bin",
                    !busy,
                )
                .clicked()
            {
                actions.push(Action::OpenTrash(id.clone()));
            }
            if drive.state == DriveState::Mounted
                && widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::DOCUMENT),
                    "Versions",
                    !busy,
                )
                .clicked()
            {
                actions.push(Action::OpenVersions(id.clone()));
            }
            if widgets::button(
                ui,
                widgets::Kind::Danger,
                Some(widgets::icon::DELETE),
                "Remove from this PC",
                !busy,
            )
            .clicked()
            {
                actions.push(Action::AskRemove(id.clone()));
            }
            if widgets::button(
                ui,
                widgets::Kind::Danger,
                Some(widgets::icon::DELETE),
                "Delete from Telegram",
                !busy,
            )
            .clicked()
            {
                actions.push(Action::AskDelete(id.clone()));
            }
        });
        if drive.state != DriveState::Mounted && model.env.winfsp == WinFsp::Missing {
            widgets::small_muted(ui, "Mounting is unavailable until WinFsp is installed.");
        }
    });
}

/// Per-drive transfer and disk-write cards, shown under the uploads screen on the same page.
fn transfer_cards(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    for drive in &model.drives {
        let id = drive.id.clone();
        let stats = model.transfers.get(&id).copied().unwrap_or_default();
        widgets::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                widgets::title(ui, &drive.name, 18.0);
                widgets::badge(
                    ui,
                    tf!("{} pending", stats.staged + stats.queued + stats.uploading).as_str(),
                    if stats.uploading > 0 {
                        widgets::Tone::Accent
                    } else {
                        widgets::Tone::Neutral
                    },
                );
                let written = stats.local_write_staging_bytes + stats.local_write_read_cache_bytes;
                let mut numbers = vec![
                    ("Sent since the start", format::bytes(stats.confirmed_bytes)),
                    ("Written to SSD", format::bytes(written)),
                ];
                if stats.failed > 0 {
                    let failed =
                        format!("{} · {}", stats.failed, format::bytes(stats.failed_bytes));
                    numbers.push(("Failed", failed));
                }
                for (name, value) in numbers {
                    ui.add_space(theme::space::M);
                    widgets::small_muted(ui, name);
                    ui.label(value);
                }
            });
            let paths = model.unverified.get(&id);
            if let Some(paths) = paths {
                if paths.is_empty() {
                    widgets::small_muted(ui, "No recovered unverified files.");
                } else {
                    widgets::title(ui, "Recovered files", 15.0);
                    for path in paths {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(path).monospace());
                            if widgets::button(
                                ui,
                                widgets::Kind::Primary,
                                Some(widgets::icon::UPLOAD),
                                "Queue upload",
                                true,
                            )
                            .clicked()
                            {
                                actions.push(Action::ResolveUnverified {
                                    drive: id.clone(),
                                    path: path.clone(),
                                    keep: true,
                                });
                            }
                            if widgets::button(
                                ui,
                                widgets::Kind::Danger,
                                Some(widgets::icon::DELETE),
                                "Discard recovered changes",
                                true,
                            )
                            .clicked()
                            {
                                actions.push(Action::ResolveUnverified {
                                    drive: id.clone(),
                                    path: path.clone(),
                                    keep: false,
                                });
                            }
                        });
                    }
                }
            } else if stats.unverified > 0
                && widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::REFRESH),
                    if model.is_busy(&Busy::Unverified(id.clone())) {
                        "Checking…"
                    } else {
                        "Check recovered files"
                    },
                    !model.is_busy(&Busy::Unverified(id.clone())),
                )
                .clicked()
            {
                actions.push(Action::LoadUnverified(id.clone()));
            }
        });
        ui.add_space(theme::space::M);
    }
    if model.drives.is_empty() {
        widgets::card(ui, |ui| {
            widgets::muted(ui, "Create a drive to see its transfer activity here.")
        });
    }
}

fn metric_inline(ui: &mut egui::Ui, label: &str, value: String) {
    ui.vertical(|ui| {
        widgets::small_muted(ui, label);
        widgets::title(ui, &value, 15.0);
    });
    ui.add_space(theme::space::M);
}

fn backup_page(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    page_heading(ui, "Sync & backup");
    ui.horizontal_wrapped(|ui| {
        widgets::title(ui, "Conversation imports", 19.0);
        if widgets::button(
            ui,
            widgets::Kind::Secondary,
            Some(widgets::icon::SYNC),
            "Refresh chats and folder destinations",
            !model.is_busy(&Busy::AvailableChats) && !model.is_busy(&Busy::ImportedChats),
        )
        .clicked()
        {
            actions.push(Action::RefreshSyncData);
        }
    });
    ui.add_space(theme::space::S);
    widgets::card(ui, |ui| {
        widgets::title(ui, "Import selected conversations", 16.0);
        ui.add_space(theme::space::XS);
        ui.add_space(theme::space::M);
        if let Some(error) = &model.available_chats_error {
            error_message(ui, error);
            ui.add_space(theme::space::S);
            if widgets::button(
                ui,
                widgets::Kind::Secondary,
                Some(widgets::icon::REFRESH),
                "Retry conversation list",
                !model.is_busy(&Busy::AvailableChats),
            )
            .clicked()
            {
                actions.push(Action::RefreshSyncData);
            }
            ui.add_space(theme::space::S);
        }
        if model.is_busy(&Busy::AvailableChats) {
            widgets::small_muted(ui, "Loading Telegram chats…");
        } else if model.available_chats.is_empty() {
            widgets::small_muted(ui, "No chat choices are loaded. Refresh to try again.");
        } else {
            let mut filter = model.conversation_filter.clone();
            if widgets::field(
                ui,
                "Filter conversations",
                &mut filter,
                "Search titles or chat type",
                false,
                120,
            )
            .changed()
            {
                actions.push(Action::SetConversationFilter(filter));
            }
            let filtered: Vec<_> = model
                .filtered_available_chats()
                .into_iter()
                .cloned()
                .collect();
            ui.horizontal_wrapped(|ui| {
                if widgets::button(
                    ui,
                    widgets::Kind::Ghost,
                    None,
                    "Select visible",
                    !filtered.is_empty(),
                )
                .clicked()
                {
                    actions.push(Action::SelectAllFilteredChats);
                }
                if widgets::button(
                    ui,
                    widgets::Kind::Ghost,
                    None,
                    "Clear selection",
                    !model.selected_import_chats.is_empty(),
                )
                .clicked()
                {
                    actions.push(Action::ClearSelectedChats);
                }
                widgets::small_muted(ui, tf!("{} selected", model.selected_import_chats.len()));
            });
            // About five rows stay visible even low on the page (the page scrolls instead).
            egui::ScrollArea::vertical()
                .min_scrolled_height(200.0)
                .max_height(220.0)
                .show(ui, |ui| {
                    for chat in &filtered {
                        let already_imported =
                            model.imported_chats.iter().any(|saved| saved.id == chat.id);
                        let busy = model.is_busy(&Busy::ChatImport(chat.id));
                        let mut selected = model.selected_import_chats.contains(&chat.id);
                        let label = tf!("{} ({})", chat.title, tr(chat_kind_label(chat.kind)));
                        ui.add_enabled_ui(!already_imported && !busy, |ui| {
                            if ui.checkbox(&mut selected, label).changed() {
                                actions.push(Action::SetImportChatSelected {
                                    chat_id: chat.id,
                                    selected,
                                });
                            }
                        });
                        if already_imported {
                            widgets::small_muted(ui, "Already imported as a read-only listing.");
                        } else if busy {
                            widgets::small_muted(ui, "Importing this chat…");
                        }
                    }
                    if filtered.is_empty() {
                        widgets::small_muted(ui, "No conversations match this filter.");
                    }
                });
            ui.add_space(theme::space::S);
            import_choice(ui, model, actions);
            let importable: Vec<_> = model
                .selected_import_chats
                .iter()
                .filter(|id| !model.imported_chats.iter().any(|chat| chat.id == **id))
                .copied()
                .collect();
            let import_busy = importable
                .iter()
                .any(|id| model.is_busy(&Busy::ChatImport(*id)));
            if widgets::button(
                ui,
                widgets::Kind::Primary,
                Some(widgets::icon::ADD),
                if import_busy {
                    "Importing selected chats…"
                } else {
                    "Import selected chats"
                },
                !importable.is_empty() && !import_busy && model.import_options().is_some(),
            )
            .clicked()
            {
                actions.push(Action::ImportSelectedChats);
            }
        }
    });
    ui.add_space(theme::space::M);

    if model.imported_chats.is_empty() && model.is_busy(&Busy::ImportedChats) {
        widgets::small_muted(ui, "Loading imported chat listings…");
    }
    for chat in &model.imported_chats {
        let id = chat.id;
        widgets::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                widgets::title(ui, &chat.title, 16.0);
                widgets::badge(ui, "READ ONLY", widgets::Tone::Neutral);
                widgets::small_muted(ui, chat_kind_label(chat.kind));
                if widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::DOCUMENT),
                    if model.is_busy(&Busy::ChatDocuments(id)) {
                        "Loading files…"
                    } else {
                        "List remote files"
                    },
                    !model.is_busy(&Busy::ChatDocuments(id)),
                )
                .clicked()
                {
                    actions.push(Action::LoadChatDocuments(id));
                }
                let removing = model.is_busy(&Busy::ChatRemoval(id));
                if widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    None,
                    if removing {
                        "Removing…"
                    } else {
                        "Remove from this PC"
                    },
                    !removing,
                )
                .clicked()
                {
                    actions.push(Action::RemoveImportedChat(id));
                }
            });
            if let Some(documents) = model.chat_documents.get(&id) {
                ui.add_space(theme::space::S);
                if documents.is_empty() {
                    widgets::small_muted(ui, "No remote documents were returned for this chat.");
                } else {
                    if model.chat_documents_truncated.contains(&id) {
                        widgets::small_muted(
                            ui,
                            tf!("Showing the {} most recent files.", documents.len()),
                        );
                    }
                    // Only the rows in view are laid out, so a chat with thousands of files
                    // stays smooth.
                    let row_height =
                        ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y;
                    egui::ScrollArea::vertical()
                        .id_salt(("chat-files", id))
                        .max_height(320.0)
                        .show_rows(ui, row_height, documents.len(), |ui, rows| {
                            for document in &documents[rows] {
                                ui.horizontal(|ui| {
                                    widgets::muted(ui, &document.name);
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        widgets::small_muted(ui, format::bytes(document.size));
                                    });
                                });
                            }
                        });
                }
            }
            if let Some(error) = model.chat_documents_error.get(&id) {
                ui.add_space(theme::space::S);
                error_message(ui, error);
            }
        });
        ui.add_space(theme::space::S);
    }

    ui.add_space(theme::space::M);
    widgets::title(ui, "File list backups and folder destinations", 19.0);
    ui.add_space(theme::space::S);

    if model.drives.is_empty() {
        widgets::card(ui, |ui| {
            widgets::muted(
                ui,
                "Add a drive to set up file list backups and folder destinations.",
            )
        });
    }
    for drive in &model.drives {
        let id = drive.id.clone();
        let snapshot_busy = model.is_busy(&Busy::Snapshot(id.clone()));
        let restore_busy = model.is_busy(&Busy::Restore(id.clone()));
        let interval_busy = model.is_busy(&Busy::SnapshotInterval(id.clone()));
        widgets::card(ui, |ui| {
            ui.horizontal(|ui| {
                widgets::title(ui, &drive.name, 18.0);
                widgets::badge(ui, drive_state_label(drive.state), drive_tone(drive.state));
            });
            ui.add_space(theme::space::S);
            if drive.partly_unmounted {
                partly_unmounted_notice(ui);
                ui.add_space(theme::space::S);
            }
            widgets::title(ui, "Automatic file list backup", 15.0);
            ui.add_space(theme::space::S);
            ui.horizontal_wrapped(|ui| {
                let mut interval = drive.snapshot_interval_secs;
                ui.add_enabled_ui(!interval_busy, |ui| {
                    let mut daily = drive.snapshot_daily_at.is_some();
                    let chosen = ui
                        .radio_value(&mut daily, false, tr("Every so often"))
                        .changed()
                        | ui.radio_value(&mut daily, true, tr("Once a day at a set time"))
                            .changed();
                    if chosen {
                        actions.push(Action::SetSnapshotInterval {
                            drive: id.clone(),
                            interval_secs: drive.snapshot_interval_secs,
                            daily_at: daily.then_some(DEFAULT_DAILY_AT),
                        });
                    }
                    if let Some(at) = drive.snapshot_daily_at {
                        // Its own line: the fields do not break apart from the choices.
                        ui.end_row();
                        daily_time(ui, id.as_str(), at, |minute| {
                            actions.push(Action::SetSnapshotInterval {
                                drive: id.clone(),
                                interval_secs: drive.snapshot_interval_secs,
                                daily_at: Some(minute),
                            });
                        });
                        return;
                    }
                    ui.end_row();
                    interval = backup_every(ui, id.as_str(), interval);
                });
                if interval != drive.snapshot_interval_secs {
                    actions.push(Action::SetSnapshotInterval {
                        drive: id.clone(),
                        interval_secs: interval,
                        daily_at: None,
                    });
                }
            });
            ui.add_space(theme::space::M);
            if drive.sync_setting_damaged {
                damaged_sync_section(ui, &id, actions);
                ui.add_space(theme::space::M);
            } else if let Some(status) = model.sync.get(&id) {
                let checking = model.sync_unchecked.contains(&status.drive);
                sync_section(ui, status, checking, actions);
                ui.add_space(theme::space::M);
            }
            if let Some(status) = snapshot_backup_status(drive.last_snapshot_at_ms) {
                widgets::muted(ui, status);
                ui.add_space(theme::space::M);
            }

            ui.horizontal_wrapped(|ui| {
                widgets::title(ui, "Folder destinations", 15.0);
                if widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::ADD),
                    "Add folder destination",
                    !model.is_busy(&Busy::FolderChannels(id.clone()))
                        && !model.is_busy(&Busy::FolderRoute(id.clone()))
                        && !model.is_busy(&Busy::AvailableChats),
                )
                .clicked()
                {
                    actions.push(Action::OpenFolderMapping {
                        drive: id.clone(),
                        folder: None,
                    });
                }
            });
            match model.folder_channels.get(&id) {
                Some(routes) if routes.is_empty() => {
                    widgets::small_muted(ui, "New files use the drive's primary Telegram channel.");
                }
                Some(routes) => {
                    for route in routes {
                        ui.horizontal(|ui| {
                            let channel_name = model
                                .available_chats
                                .iter()
                                .find(|chat| chat.id == route.chat_id)
                                .map(|chat| chat.title.clone())
                                .unwrap_or_else(|| route.channel_id.to_string());
                            // Syncing is the agent's default for a drive it is not running.
                            let stopped = drive.partly_unmounted
                                || (drive.state != DriveState::Mounted
                                    && route.sync_state == FolderSyncState::Syncing);
                            let text = tf!(
                                "Folder {} · Channel {} · {} files · {}",
                                route.folder,
                                channel_name,
                                route.remote_file_count,
                                tr(if stopped {
                                    "Stopped"
                                } else {
                                    folder_sync_state_label(route.sync_state)
                                })
                            );
                            // The sentence wraps in what is left, so Edit stays beside it.
                            ui.vertical(|ui| {
                                ui.set_max_width((ui.available_width() - 100.0).max(0.0));
                                widgets::muted(ui, text);
                            });
                            if widgets::button(
                                ui,
                                widgets::Kind::Ghost,
                                None,
                                "Edit",
                                !model.is_busy(&Busy::FolderRoute(id.clone()))
                                    && !model.is_busy(&Busy::AvailableChats),
                            )
                            .clicked()
                            {
                                actions.push(Action::OpenFolderMapping {
                                    drive: id.clone(),
                                    folder: Some(route.folder.clone()),
                                });
                            }
                        });
                    }
                }
                None if model.is_busy(&Busy::FolderChannels(id.clone())) => {
                    widgets::small_muted(ui, "Loading saved folder destinations…");
                }
                None => {
                    widgets::small_muted(ui, "Folder destinations have not been loaded yet.");
                }
            }
            if let Some(error) = model.card_errors.get(&id) {
                closable_error(ui, &id, error, actions);
            }
            ui.add_space(theme::space::M);
            ui.horizontal_wrapped(|ui| {
                if widgets::button(
                    ui,
                    widgets::Kind::Primary,
                    Some(widgets::icon::SYNC),
                    if snapshot_busy {
                        "Backing up…"
                    } else {
                        "Back up now"
                    },
                    drive.state == DriveState::Mounted && !snapshot_busy,
                )
                .clicked()
                {
                    actions.push(Action::SnapshotNow(id.clone()));
                }
                if widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::HISTORY),
                    if restore_busy {
                        "Restoring backup…"
                    } else {
                        "Restore last backup"
                    },
                    matches!(drive.state, DriveState::Stopped | DriveState::Mounted)
                        && !restore_busy,
                )
                .clicked()
                {
                    actions.push(Action::AskRestore(id.clone()));
                }
            });
            let hint = match drive.state {
                DriveState::Locked => {
                    Some(tf!("Unlock {} before restoring its backup.", drive.name))
                }
                DriveState::Error => Some(tf!(
                    "Fix the issue with {} before restoring its backup.",
                    drive.name
                )),
                DriveState::Stopped | DriveState::Mounted => None,
            };
            if let Some(hint) = hint {
                widgets::small_muted(ui, &hint);
            }
        });
        ui.add_space(theme::space::M);
    }
}

/// "What to bring" and the period of the next import.
fn import_choice(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    let mut choice = model.import_choice.clone();
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("What to bring"));
        ui.checkbox(&mut choice.photos, tr("Photos"));
        ui.checkbox(&mut choice.videos, tr("Videos"));
        ui.checkbox(&mut choice.other, tr("Other files"));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("From:"));
        for (period, label) in [
            (ImportPeriod::All, "Always"),
            (ImportPeriod::LastMonth, "Last 30 days"),
            (ImportPeriod::LastYear, "Last year"),
            (ImportPeriod::FromDate, "A date"),
        ] {
            ui.radio_value(&mut choice.period, period, tr(label));
        }
    });
    if choice.period == ImportPeriod::FromDate {
        widgets::field(ui, "Date", &mut choice.date, "yyyy-mm-dd", false, 10);
    }
    if choice != model.import_choice {
        actions.push(Action::SetImportChoice(choice));
    }
    ui.add_space(theme::space::S);
}

fn chat_kind_label(kind: ChatKind) -> &'static str {
    match kind {
        ChatKind::SavedMessages => "Saved messages",
        ChatKind::Group => "Group",
        ChatKind::Channel => "Channel",
    }
}

/// 03:00, the time a new daily sync starts with.
const DEFAULT_DAILY_AT: u16 = 3 * 60;

/// Removing a synced PC takes two clicks: it may not be able to open its files afterwards.
fn forget_device(ui: &mut egui::Ui, drive: &str, device: &str, actions: &mut Vec<Action>) {
    let asked_id = ui.scope_id().with(("forget-device", drive, device));
    if !ui.data(|data| data.get_temp::<bool>(asked_id).unwrap_or(false)) {
        if ui.button(tf!("Remove {}", device)).clicked() {
            ui.data_mut(|data| data.insert_temp(asked_id, true));
        }
        return;
    }
    widgets::small_muted(
        ui,
        "Only for a PC that will not come back: files it has not caught up with may stop opening there.",
    );
    ui.horizontal_wrapped(|ui| {
        if ui.button(tf!("Remove {} for good", device)).clicked() {
            actions.push(Action::ForgetSyncDevice {
                drive: drive.to_owned(),
                device: device.to_owned(),
            });
            ui.data_mut(|data| data.remove_temp::<bool>(asked_id));
        }
        if ui.button(tr("Keep it")).clicked() {
            ui.data_mut(|data| data.remove_temp::<bool>(asked_id));
        }
    });
}

/// Keeping a mounted drive in step with other PCs: the switch, then where it stands in words.
/// The saved setting holds neither on nor off; the switch stays, because turning it off is what
/// removes the file.
fn damaged_sync_section(ui: &mut egui::Ui, drive: &str, actions: &mut Vec<Action>) {
    let mut on = true;
    if ui
        .checkbox(&mut on, tr("Keep this drive in step with my other PCs"))
        .changed()
    {
        actions.push(Action::SetDriveSync {
            drive: drive.to_owned(),
            enabled: false,
        });
    }
    widgets::muted(
        ui,
        tr(
            "The sync setting of this drive is damaged. Turn sync off here, then you can turn it on again.",
        ),
    );
}

fn sync_section(ui: &mut egui::Ui, status: &SyncStatus, checking: bool, actions: &mut Vec<Action>) {
    let mut on = status.on;
    let mut switch = ui.checkbox(&mut on, tr("Keep this drive in step with my other PCs"));
    if !status.on {
        switch = switch.on_hover_text(tr("Turn it on here first, then on the other PC."));
    }
    if switch.changed() {
        actions.push(Action::SetDriveSync {
            drive: status.drive.clone(),
            enabled: on,
        });
    }
    if !status.on {
        return;
    }
    if checking {
        widgets::muted(ui, tr("Checking for changes from other PCs…"));
    }
    if status.remote_check_succeeded && status.pending == 0 && status.waiting == 0 {
        widgets::muted(ui, tr("Up to date"));
    }
    if status.pending > 0 {
        widgets::muted(ui, tf!("Changes still to send: {}", status.pending));
    }
    if status.waiting > 0 {
        widgets::muted(ui, tf!("Files waiting to upload: {}", status.waiting));
    }
    if !checking && !status.remote_check_succeeded {
        widgets::muted(ui, tr("Could not check changes from other PCs"));
    }
    if status.conflicts > 0 {
        widgets::muted(
            ui,
            tf!("Conflicting copies to review: {}", status.conflicts),
        );
    }
    for device in &status.devices {
        forget_device(ui, &status.drive, device, actions);
    }
}

/// Hour and minute fields; the change is sent when a field is left, not on every key.
fn daily_time(ui: &mut egui::Ui, drive: &str, saved: u16, mut apply: impl FnMut(u16)) {
    let pending_id = ui.scope_id().with(("daily-sync-pending", drive));
    // an edit belongs to the time it started from: another saved time replaces it
    let mut minute_of_day = ui
        .data(|data| data.get_temp::<(u16, u16)>(pending_id))
        .filter(|(from, _)| *from == saved)
        .map_or(saved, |(_, edit)| edit);
    ui.horizontal(|ui| {
        let (mut hour, mut minute) = (minute_of_day / 60, minute_of_day % 60);
        let label = ui.label(tr("Hour"));
        let (response, typed) = number_box(ui, f64::from(hour), 0.0..=23.0, 0, "");
        let mut left = response.lost_focus();
        response.labelled_by(label.id);
        hour = typed as u16;
        let label = ui.label(tr("Minute"));
        let (response, typed) = number_box(ui, f64::from(minute), 0.0..=59.0, 0, "");
        left |= response.lost_focus();
        response.labelled_by(label.id);
        minute = typed as u16;
        minute_of_day = hour * 60 + minute;
        // egui says a field was left on two frames in a row: send once
        let sent = pending_id.with("sent");
        if !left {
            ui.data_mut(|data| data.remove_temp::<u16>(sent));
        } else if minute_of_day != saved
            && ui.data(|data| data.get_temp::<u16>(sent)) != Some(minute_of_day)
        {
            ui.data_mut(|data| data.insert_temp(sent, minute_of_day));
            apply(minute_of_day);
        }
    });
    ui.data_mut(|data| data.insert_temp(pending_id, (saved, minute_of_day)));
}

const HOUR: u64 = 3_600;
const INTERVAL_UNITS: [(u64, &str); 3] =
    [(HOUR, "Hours"), (24 * HOUR, "Days"), (168 * HOUR, "Weeks")];

/// The backup interval as a number and its unit. The number counts once it is typed whole;
/// choosing another unit only converts what is shown.
fn backup_every(ui: &mut egui::Ui, drive: &str, saved: u64) -> u64 {
    let [hour, day, week] = INTERVAL_UNITS.map(|(seconds, _)| seconds);
    let chosen = ui.scope_id().with(("snapshot-unit-chosen", drive));
    let mut unit =
        ui.data(|data| data.get_temp::<u64>(chosen))
            .unwrap_or(if saved.is_multiple_of(week) {
                week
            } else if saved.is_multiple_of(day) {
                day
            } else {
                hour
            });
    let mut interval = saved;
    let label = ui.label(tr("Automatic backup frequency"));
    // two decimals are enough to show any whole number of hours in days or weeks
    let amount = (saved as f64 / unit as f64 * 100.0).round() / 100.0;
    let decimals = if amount.fract() == 0.0 { 0 } else { 2 };
    let range = hour as f64 / unit as f64..=MAX_SNAPSHOT_INTERVAL_SECS as f64 / unit as f64;
    let (response, typed) = number_box(ui, amount, range, decimals, "");
    if response.labelled_by(label.id).lost_focus() && typed != amount {
        interval = ((typed * unit as f64 / hour as f64).round() as u64).max(1) * hour;
    }
    let before = unit;
    egui::ComboBox::from_id_salt(("snapshot-unit", drive))
        .selected_text(tr(unit_name_of(unit, amount == 1.0)))
        .show_ui(ui, |ui| {
            for (seconds, name) in INTERVAL_UNITS {
                ui.selectable_value(&mut unit, seconds, tr(name));
            }
        })
        .response
        .labelled_by(label.id);
    if unit != before {
        ui.data_mut(|data| data.insert_temp(chosen, unit));
        ui.ctx().request_repaint();
    }
    interval
}

fn unit_name_of(seconds: u64, one: bool) -> &'static str {
    match (seconds / HOUR, one) {
        (24, false) => "Days",
        (24, true) => "Day",
        (168, false) => "Weeks",
        (168, true) => "Week",
        (_, false) => "Hours",
        (_, true) => "Hour",
    }
}

fn folder_sync_state_label(state: FolderSyncState) -> &'static str {
    match state {
        FolderSyncState::Syncing => "Syncing",
        FolderSyncState::Synced => "Synced",
        FolderSyncState::Error => "Error",
    }
}

fn snapshot_backup_status(last_snapshot_at_ms: Option<i64>) -> Option<String> {
    let last_snapshot_at_ms = last_snapshot_at_ms.filter(|value| *value > 0)?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            duration.as_millis().min(i64::MAX as u128) as i64
        });
    let age_secs = now_ms.saturating_sub(last_snapshot_at_ms).max(0) as u64 / 1_000;
    let age = if age_secs < 60 {
        tr("Just now").into_owned()
    } else if age_secs < 3_600 {
        let minutes = age_secs / 60;
        if minutes == 1 {
            tf!("{} minute ago", minutes)
        } else {
            tf!("{} minutes ago", minutes)
        }
    } else if age_secs < 86_400 {
        let hours = age_secs / 3_600;
        if hours == 1 {
            tf!("{} hour ago", hours)
        } else {
            tf!("{} hours ago", hours)
        }
    } else {
        let days = age_secs / 86_400;
        if days == 1 {
            tf!("{} day ago", days)
        } else {
            tf!("{} days ago", days)
        }
    };
    Some(tf!("Last backup: {} · saved to Telegram", age))
}

fn drive_state_label(state: DriveState) -> &'static str {
    match state {
        DriveState::Stopped => "Stopped",
        DriveState::Locked => "Locked",
        DriveState::Mounted => "Mounted",
        DriveState::Error => "Needs attention",
    }
}

fn drive_tone(state: DriveState) -> widgets::Tone {
    match state {
        DriveState::Stopped => widgets::Tone::Neutral,
        DriveState::Locked => widgets::Tone::Warning,
        DriveState::Mounted => widgets::Tone::Success,
        DriveState::Error => widgets::Tone::Danger,
    }
}

fn settings_page(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    let checking = model.is_busy(&Busy::UpdateCheck);
    let preparing = model.is_busy(&Busy::PrepareUpdate);
    ui.horizontal_wrapped(|ui| {
        widgets::title(ui, "Settings", 28.0);
        if widgets::button(
            ui,
            widgets::Kind::Secondary,
            Some(widgets::icon::REFRESH),
            if checking {
                "Checking for updates…"
            } else {
                "Check for updates"
            },
            !checking && !preparing,
        )
        .clicked()
        {
            actions.push(Action::CheckForUpdates);
        }
    });
    ui.add_space(theme::space::XS);
    ui.add_space(theme::space::L);

    if model.telegram_unreachable {
        crate::proxy::recommend(ui, model, actions);
        crate::proxy::card(ui, model, actions);
    }

    if let Some(error) = &model.update_error {
        widgets::card(ui, |ui| error_message(ui, error));
        ui.add_space(theme::space::M);
    }
    if let Some(info) = &model.update_info {
        widgets::card(ui, |ui| {
            widgets::small_muted(ui, tf!("Current version: {}", info.current_version));
            if let Some(update) = &info.available {
                widgets::muted(ui, tf!("Version {} is available.", update.version));
                if !update.release_notes.trim().is_empty() {
                    ui.add_space(theme::space::XS);
                    widgets::small_muted(ui, "Release notes");
                    egui::ScrollArea::vertical()
                        .max_height(130.0)
                        .id_salt("update-release-notes")
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(&update.release_notes)
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        });
                }
                ui.add_space(theme::space::S);
                if widgets::button(
                    ui,
                    widgets::Kind::Primary,
                    Some(widgets::icon::SYNC),
                    if preparing {
                        "Downloading and verifying the installer…"
                    } else {
                        "Download and install"
                    },
                    !checking && !preparing,
                )
                .clicked()
                {
                    actions.push(Action::PrepareUpdate(update.version.clone()));
                }
            } else {
                widgets::muted(ui, "You're using the latest version.");
            }
        });
        ui.add_space(theme::space::M);
    }

    widgets::card(ui, |ui| {
        widgets::title(ui, "Appearance", 18.0);
        ui.add_space(theme::space::M);
        ui.horizontal(|ui| {
            let mut selected = model.prefs.theme;
            egui::ComboBox::from_label(tr("Theme"))
                .selected_text(tr(theme_label(selected)))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut selected, ThemeChoice::System, tr("System"));
                    ui.selectable_value(&mut selected, ThemeChoice::Light, tr("Light"));
                    ui.selectable_value(&mut selected, ThemeChoice::Dark, tr("Dark"));
                });
            if selected != model.prefs.theme {
                actions.push(Action::SetTheme(selected));
            }
        });
        ui.horizontal(|ui| {
            let mut selected = model.prefs.accent;
            egui::ComboBox::from_label(tr("Accent colour"))
                .selected_text(tr(accent_label(selected)))
                .show_ui(ui, |ui| {
                    for accent in [
                        AccentChoice::Blue,
                        AccentChoice::Green,
                        AccentChoice::Purple,
                        AccentChoice::Orange,
                    ] {
                        ui.selectable_value(&mut selected, accent, tr(accent_label(accent)));
                    }
                });
            if selected != model.prefs.accent {
                actions.push(Action::SetAccent(selected));
            }
        });
        ui.add_space(theme::space::S);
        widgets::small_muted(ui, "Language");
        language_buttons(ui, model.lang(), actions);
        ui.add_space(theme::space::S);
        let mut zoom = model.prefs.zoom;
        let range = crate::settings::ZOOM_RANGE;
        ui.horizontal(|ui| {
            let label = ui.label(tr("Interface size"));
            let slider = ui
                .add(egui::Slider::new(&mut zoom, range.clone()).show_value(false))
                .labelled_by(label.id);
            let limits = f64::from(*range.start())..=f64::from(*range.end());
            let (response, typed) = number_box(ui, f64::from(zoom), limits, 2, "×");
            let response = response.labelled_by(label.id);
            // typing resizes the window only when it is done
            if response.lost_focus() {
                zoom = typed as f32;
            }
            if (slider.changed() || response.lost_focus()) && zoom != model.prefs.zoom {
                actions.push(Action::SetZoom(zoom));
            }
        });
    });
    ui.add_space(theme::space::M);

    widgets::card(ui, |ui| {
        widgets::title(ui, "Startup and window", 18.0);
        ui.add_space(theme::space::M);
        let mut close_to_tray = model.prefs.close_to_tray;
        if widgets::toggle(
            ui,
            &mut close_to_tray,
            "Keep TeleFS in the notification area",
            None,
        )
        .changed()
        {
            actions.push(Action::SetCloseToTray(close_to_tray));
        }
        ui.add_space(theme::space::S);
        let mut notify = model.prefs.notify_upload_failures;
        if widgets::toggle(ui, &mut notify, "Notify me when an upload fails", None).changed() {
            actions.push(Action::SetNotifyUploadFailures(notify));
        }
        ui.add_space(theme::space::S);
        let mut autostart = model.env.autostart;
        if widgets::toggle(
            ui,
            &mut autostart,
            "Start TeleFS when I sign in to Windows",
            None,
        )
        .changed()
        {
            actions.push(Action::SetAutostart(autostart));
        }
        ui.add_space(theme::space::S);
        autostart_choice(ui, model, actions);
    });
    ui.add_space(theme::space::M);

    widgets::card(ui, |ui| {
        widgets::title(ui, "Drive cache and encryption", 18.0);
        ui.add_space(theme::space::S);
        if model.drives.is_empty() {
            widgets::small_muted(
                ui,
                "Add a drive to configure its read cache, cache location and encryption key.",
            );
        } else {
            for drive in &model.drives {
                ui.horizontal(|ui| {
                    ui.label(&drive.name);
                    // removed: its old files are still sealed, yet anyone with the channel opens
                    // them, so neither word is true
                    if !drive.password_removed {
                        widgets::badge(
                            ui,
                            if drive.encrypted {
                                "Encrypted"
                            } else {
                                "Not encrypted"
                            },
                            if drive.encrypted {
                                widgets::Tone::Accent
                            } else {
                                widgets::Tone::Neutral
                            },
                        );
                    }
                    if widgets::button(
                        ui,
                        widgets::Kind::Ghost,
                        Some(widgets::icon::SETTINGS),
                        "Configure cache",
                        !model.is_busy(&Busy::Drive(drive.id.clone())),
                    )
                    .clicked()
                    {
                        actions.push(Action::OpenDriveSettings(drive.id.clone()));
                    }
                });
            }
        }
        ui.add_space(theme::space::S);
    });
    ui.add_space(theme::space::M);

    if !model.telegram_unreachable {
        crate::proxy::card(ui, model, actions);
    }

    crate::speed::card(ui, model, actions);

    widgets::card(ui, |ui| {
        widgets::title(ui, "How file copies are saved", 18.0);
        ui.add_space(theme::space::M);
        let mut mode = model.prefs.write_mode;
        let enabled = !model.is_busy(&Busy::WriteMode);
        let palette = theme::Palette::current(ui.ctx());
        ui.add_enabled_ui(enabled, |ui| {
            ui.radio_value(
                &mut mode,
                telefs_ipc::protocol::WriteMode::SaveSsd,
                tr("Save my SSD: your drive lasts longer."),
            );
            ui.indent("save-ssd-details", |ui| {
                ui.label(
                    egui::RichText::new(tr(
                        "If power goes out during a copy, you must copy it again.",
                    ))
                    .color(palette.danger)
                    .strong(),
                );
            });
            ui.add_space(theme::space::S);
            ui.radio_value(
                &mut mode,
                telefs_ipc::protocol::WriteMode::SaferPowerLoss,
                tr("Safer if power fails"),
            );
        });
        if mode != model.prefs.write_mode {
            actions.push(Action::SetWriteMode(mode));
        }
    });
    ui.add_space(theme::space::M);

    widgets::card(ui, |ui| {
        let mut folder = model.trash_folder;
        let label = "Show the recycle bin folder in the drive";
        if widgets::toggle(ui, &mut folder, label, None).changed() {
            actions.push(Action::SetTrashFolder(folder));
        }
        ui.add_space(theme::space::M);
        let mut folder = model.versions_folder;
        let label = "Show the earlier versions folder in the drive";
        if widgets::toggle(ui, &mut folder, label, None).changed() {
            actions.push(Action::SetVersionsFolder(folder));
        }
    });
    ui.add_space(theme::space::M);

    widgets::card(ui, |ui| {
        advanced(ui, |ui| {
            if model.prefs.write_mode == telefs_ipc::protocol::WriteMode::SaveSsd {
                let mut buffer_limit_mb = model.prefs.write_buffer_mb;
                ui.add_enabled_ui(!model.is_busy(&Busy::WriteMode), |ui| {
                    egui::ComboBox::from_label(tr("RAM buffer limit"))
                        .selected_text(format!("{buffer_limit_mb} MB"))
                        .show_ui(ui, |ui| {
                            for mb in
                                crate::settings::write_buffer_choices(model.write_buffer_cap_mb())
                            {
                                ui.selectable_value(&mut buffer_limit_mb, mb, format!("{mb} MB"));
                            }
                        });
                });
                let limit = telefs_ipc::write_buffer::warning_mb(model.write_buffer_cap_mb());
                if model.write_buffers_mb(None) > u32::from(limit) {
                    error_message(ui, tr(ABOVE_MEMORY_SHARE).as_ref());
                }
                if buffer_limit_mb != model.prefs.write_buffer_mb {
                    actions.push(Action::SetWriteBufferMb(buffer_limit_mb));
                }
                ui.add_space(theme::space::M);
            }
            let mut check = model.verify_uploads;
            let label = "Check uploads (downloads each file again)";
            if widgets::toggle(ui, &mut check, label, None).changed() {
                actions.push(Action::SetVerifyUploads(check));
            }
            ui.add_space(theme::space::M);
            let mut group = model.group_small_files;
            if widgets::toggle(ui, &mut group, "Group small files into one upload", None)
                .on_hover_text(tr("Experimental"))
                .changed()
            {
                actions.push(Action::SetGroupSmallFiles(group));
            }
            ui.add_space(theme::space::S);
            let mut auto_start_agent = model.prefs.start_agent;
            if widgets::toggle(
                ui,
                &mut auto_start_agent,
                "Start the agent when it is unavailable",
                None,
            )
            .changed()
            {
                actions.push(Action::SetStartAgent(auto_start_agent));
            }
            if let WinFsp::Installed { dir } = &model.env.winfsp {
                metric_inline(ui, "WinFsp", dir.clone());
            }
        });
    });
    ui.add_space(theme::space::M);

    widgets::card(ui, |ui| {
        widgets::title(ui, "Windows file-system driver", 18.0);
        match &model.env.winfsp {
            WinFsp::Installed { .. } => {
                widgets::badge(ui, "WinFsp ready", widgets::Tone::Success);
            }
            WinFsp::Missing => {
                widgets::badge(ui, "WinFsp not found", widgets::Tone::Warning);
                ui.horizontal(|ui| {
                    if widgets::button(
                        ui,
                        widgets::Kind::Primary,
                        Some(widgets::icon::LINK),
                        "Download WinFsp",
                        true,
                    )
                    .clicked()
                    {
                        actions.push(Action::GetWinFsp);
                    }
                    if widgets::button(
                        ui,
                        widgets::Kind::Secondary,
                        Some(widgets::icon::REFRESH),
                        "Check again",
                        true,
                    )
                    .clicked()
                    {
                        actions.push(Action::CheckWinFsp);
                    }
                });
            }
            WinFsp::Unknown => {
                widgets::muted(ui, "Checking whether the required driver is installed…");
                if widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::REFRESH),
                    "Check now",
                    true,
                )
                .clicked()
                {
                    actions.push(Action::CheckWinFsp);
                }
            }
        }
    });
    ui.add_space(theme::space::M);
    widgets::card(ui, |ui| {
        widgets::title(ui, "Account", 18.0);
        ui.add_space(theme::space::S);
        if widgets::button(
            ui,
            widgets::Kind::Danger,
            Some(widgets::icon::ACCOUNT),
            "Sign out…",
            !model.is_busy(&Busy::Logout),
        )
        .clicked()
        {
            actions.push(Action::AskLogout);
        }
        if widgets::button(
            ui,
            widgets::Kind::Ghost,
            Some(widgets::icon::POWER),
            "Stop agent…",
            !model.is_busy(&Busy::Shutdown),
        )
        .clicked()
        {
            actions.push(Action::AskStopAgent);
        }
    });
}

/// Window height the log leaves to the top bar and its own card heading.
const LOG_CHROME: f32 = 260.0;
const LOG_MIN_HEIGHT: f32 = 360.0;

fn accent_label(accent: AccentChoice) -> &'static str {
    match accent {
        AccentChoice::Blue => "Blue",
        AccentChoice::Green => "Green",
        AccentChoice::Purple => "Purple",
        AccentChoice::Orange => "Orange",
    }
}

fn theme_label(theme: ThemeChoice) -> &'static str {
    match theme {
        ThemeChoice::System => "System",
        ThemeChoice::Light => "Light",
        ThemeChoice::Dark => "Dark",
    }
}

fn about_page(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    page_heading(ui, "Diagnostics");
    widgets::card(ui, |ui| {
        widgets::title(ui, "System status", 18.0);
        ui.add_space(theme::space::S);
        let version = model
            .agent
            .as_ref()
            .map_or("Waiting for agent".to_owned(), |a| {
                tf!("{} · protocol {}", a.agent_version, a.protocol)
            });
        metric_inline(ui, "Agent", version);
        if let Some(agent) = &model.agent {
            metric_inline(ui, "Uptime", format::duration_secs(agent.uptime_secs));
            let (mounted, drives) = model.drive_counts();
            metric_inline(ui, "Mounts", tf!("{} of {} drives", mounted, drives));
        }
        ui.horizontal(|ui| {
            widgets::small_muted(ui, "WinFsp");
            match &model.env.winfsp {
                WinFsp::Installed { dir } => {
                    widgets::badge(ui, "Installed", widgets::Tone::Success);
                    widgets::small_muted(ui, dir);
                }
                WinFsp::Missing => {
                    widgets::badge(ui, "Missing", widgets::Tone::Warning);
                }
                WinFsp::Unknown => {
                    widgets::badge(ui, "Not checked", widgets::Tone::Neutral);
                }
            }
            if widgets::button(
                ui,
                widgets::Kind::Ghost,
                Some(widgets::icon::REFRESH),
                "Check again",
                true,
            )
            .clicked()
            {
                actions.push(Action::CheckWinFsp);
            }
        });
        ui.add_space(theme::space::S);
        if model.env.winfsp == WinFsp::Missing
            && widgets::button(
                ui,
                widgets::Kind::Secondary,
                Some(widgets::icon::LINK),
                "Open WinFsp download page",
                true,
            )
            .clicked()
        {
            actions.push(Action::GetWinFsp);
        }
    });
    ui.add_space(theme::space::M);

    widgets::card(ui, |ui| {
        ui.horizontal(|ui| {
            widgets::title(ui, "Recent agent log", 18.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button(
                    ui,
                    widgets::Kind::Secondary,
                    Some(widgets::icon::REFRESH),
                    if model.is_busy(&Busy::Logs) {
                        "Loading…"
                    } else {
                        "Refresh"
                    },
                    !model.is_busy(&Busy::Logs),
                )
                .clicked()
                {
                    actions.push(Action::LoadLogs);
                }
                if widgets::button(
                    ui,
                    widgets::Kind::Ghost,
                    Some(widgets::icon::COPY),
                    "Copy log",
                    !model.logs.is_empty(),
                )
                .clicked()
                {
                    actions.push(Action::CopyLogs);
                }
                if model.log_copy_confirmation_visible() {
                    widgets::small_muted(ui, "Copied");
                }
                if widgets::button(
                    ui,
                    widgets::Kind::Ghost,
                    Some(widgets::icon::DELETE),
                    "Clear logs",
                    !model.logs.is_empty(),
                )
                .clicked()
                {
                    actions.push(Action::ClearLogs);
                }
            });
        });
        ui.add_space(theme::space::S);
        let mut at_newest = true;
        let log = ui.scope(|ui| {
            // Sized from the window, not from what is left of the page: the page itself
            // scrolls, so the space left under the cards above can be a couple of lines.
            let height = (ui.ctx().content_rect().height() - LOG_CHROME).max(LOG_MIN_HEIGHT);
            let shown = egui::ScrollArea::vertical()
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if model.logs.is_empty() {
                        widgets::muted(ui, "No log lines loaded.");
                    } else {
                        for line in &model.logs {
                            let line: String = line.chars().filter(|c| !c.is_control()).collect();
                            ui.add(
                                egui::Label::new(RichText::new(line).font(FontId::monospace(12.5)))
                                    .wrap(),
                            );
                        }
                    }
                });
            at_newest = shown.state.clamped_offset().y + shown.inner_rect.height()
                >= shown.content_size.y - 1.0;
        });
        // new lines would move what is being read, and drop a selection
        let selecting = ui
            .ctx()
            .plugin::<egui::text_selection::LabelSelectionState>()
            .lock()
            .has_selection();
        let held = selecting || !at_newest;
        if held != model.logs_held {
            actions.push(Action::HoldLogs(held));
        }
        log.response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::accesskit::Role::Group, true, tr("Agent log lines"))
        });
    });
}

const ABOVE_MEMORY_SHARE: &str =
    "Above 20% of this PC's memory: the computer may get slow or freeze.";

fn render_dialog(ctx: &egui::Context, model: &mut Model, actions: &mut Vec<Action>) {
    let free_letters = model.env.free_letters.clone();
    let drive_settings_mounted = model.dialog.as_ref().is_some_and(|dialog| {
        let Dialog::DriveSettings { drive, .. } = dialog else {
            return false;
        };
        model
            .drives
            .iter()
            .any(|d| d.id == *drive && d.state == DriveState::Mounted)
    });
    let available_channels: Vec<_> = model
        .available_chats
        .iter()
        .filter(|chat| chat.kind == ChatKind::Channel)
        .cloned()
        .collect();
    let buffer_cap = model.write_buffer_cap_mb();
    let on_hard_disk = model.on_hard_disk;
    let buffer_automatic = model.drive_buffer_mb(None);
    let other_buffers = match &model.dialog {
        Some(Dialog::DriveSettings { drive, .. }) => model.write_buffers_mb(Some(drive)),
        _ => 0,
    };
    let current_name = match &model.dialog {
        Some(Dialog::DriveSettings { drive, .. }) => model
            .drives
            .iter()
            .find(|d| d.id == *drive)
            .map(|d| d.name.clone()),
        _ => None,
    };
    let encrypted = match &model.dialog {
        Some(Dialog::DriveSettings { drive, .. }) => model
            .drives
            .iter()
            .any(|d| d.id == *drive && has_password(d)),
        _ => false,
    };
    // the state of the drive whose password is being removed: it may have been unmounted since
    let removing = match &model.dialog {
        Some(Dialog::RemovePassword { drive, .. }) => (model.drives.iter())
            .find(|d| d.id == *drive)
            .map(|d| d.state),
        _ => None,
    };
    let in_memory = model.total_transfers().ram_only_files;
    let recoverable = match &model.dialog {
        Some(Dialog::Unlock { drive, .. } | Dialog::EnableEncryption { drive, .. }) => {
            model.offered_recovery(drive).is_some()
        }
        _ => false,
    };
    let show_change = matches!(
        &model.dialog,
        Some(Dialog::Versions(view)) if model.prefs.versions_show_change.contains(&view.drive)
    );
    // removing the drive forgets this PC's half of a required pair
    let holds_half = match &model.dialog {
        Some(Dialog::RemoveDrive { drive, .. }) => model
            .offered_recovery(drive)
            .is_some_and(|info| info.both && info.this_pc),
        _ => false,
    };
    let delete_wait = model.delete_wait();
    let Some(dialog) = model.dialog.as_mut() else {
        return;
    };
    let unwritten = matches!(dialog, Dialog::RecoveryKey { written: false, .. });
    let busy = dialog_is_busy(dialog, &model.busy);
    let title = dialog_title(dialog);
    egui::Modal::new(Id::unique("telefs-dialog"))
        .frame(
            egui::Frame::popup(&ctx.style_of(ctx.theme()))
                .fill(theme::Palette::current(ctx).surface)
                .stroke(Stroke::new(1.0, theme::Palette::current(ctx).border))
                .corner_radius(egui::CornerRadius::same(theme::CARD_RADIUS))
                .inner_margin(egui::Margin::same(24)),
        )
        .show(ctx, |ui| {
            ui.set_min_width(460.0);
            ui.set_max_width(560.0);
            ui.horizontal(|ui| {
                widgets::title(ui, title, 20.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let closable = !busy && !unwritten;
                    if widgets::icon_button(ui, widgets::icon::CLOSE, "Close dialog", closable).clicked() {
                        actions.push(Action::CloseDialog);
                    }
                });
            });
            ui.add_space(theme::space::M);
            // As tall as the content, up to the window minus the frame, title and a margin; it
            // scrolls only when the window is really too small.
            let body_height = (ctx.content_rect().height() - 160.0).clamp(160.0, 900.0);
            egui::ScrollArea::vertical()
                .content_margin(egui::Margin {
                    right: theme::space::M as i8,
                    ..egui::Margin::ZERO
                })
                .max_height(body_height)
                .min_scrolled_height(body_height)
                .show(ui, |ui| {
                match dialog {
                    Dialog::AddDrive(form) => add_drive_dialog(ui, form, &free_letters, busy, actions),
                    Dialog::RemoveDrive { name, .. } => {
                        widgets::muted(ui, tf!("Remove {} from this computer?", name));
                        ui.add_space(theme::space::S);
                        widgets::small_muted(ui, "Only this computer is affected: the drive leaves this list and its local cache is deleted. Files on Telegram stay, and you can import the drive again.");
                        if holds_half {
                            ui.add_space(theme::space::S);
                            widgets::banner(
                                ui,
                                widgets::Tone::Danger,
                                widgets::icon::WARNING,
                                "This PC holds half of the password recovery",
                                "Removing the drive destroys it, and a forgotten password can no longer be recovered.",
                                |_| {},
                            );
                        }
                        dialog_buttons(ui, actions, Action::ConfirmRemove, "Remove drive", busy, true);
                    }
                    Dialog::DeleteDrive {
                        name,
                        typed,
                        info,
                        error,
                        ..
                    } => {
                        delete_drive_dialog(ui, name, typed, info.as_ref(), error.as_deref(), delete_wait, busy, actions);
                    }
                    Dialog::ClearCache { name, .. } => {
                        widgets::muted(ui, tf!("Clear the cache of {}?", name));
                        ui.add_space(theme::space::S);
                        widgets::small_muted(ui, "Files already on Telegram are removed from this computer and downloaded again when opened. Files still waiting to upload are kept.");
                        dialog_buttons(ui, actions, Action::ConfirmClearCache, "Clear cache", busy, true);
                    }
                    Dialog::WatchFolder {
                        path,
                        remove,
                        watching,
                        ..
                    } => {
                        widgets::field(ui, "Folder on this PC", path, r"C:\Users\you\Pictures", false, 4096);
                        let chosen = std::path::Path::new(path.trim().trim_matches('"'));
                        if let Some(name) = chosen.file_name() {
                            widgets::small_muted(ui, tf!("Files go to /Backup/{} on the drive.", name.to_string_lossy()));
                        }
                        ui.add_space(theme::space::S);
                        ui.checkbox(remove, tr("Move: delete from this PC once it is on the drive"));
                        // the risk is said when it is chosen
                        if *remove {
                            widgets::small_muted(ui, "The originals are deleted from this PC.");
                        }
                        if *watching {
                            ui.add_space(theme::space::S);
                            if widgets::button(ui, widgets::Kind::Ghost, None, "Stop watching", !busy).clicked() {
                                actions.push(Action::StopWatchFolder);
                            }
                        }
                        dialog_buttons(ui, actions, Action::SubmitWatchFolder, "Watch this folder", busy, false);
                    }
                    Dialog::KeepOffline { drive, path, .. } => {
                        widgets::field(ui, "File or folder on the drive", path, "/Photos", false, 4096);
                        ui.add_space(theme::space::S);
                        if widgets::button(ui, widgets::Kind::Primary, None, "Keep offline", !path.trim().is_empty()).clicked() {
                            actions.push(Action::SetKeepOffline { path: path.clone(), keep: true });
                        }
                        ui.add_space(theme::space::M);
                        for kept in model.keep_offline.get(drive.as_str()).into_iter().flatten() {
                            let mut on = true;
                            if widgets::toggle(ui, &mut on, kept, None).changed() {
                                actions.push(Action::SetKeepOffline { path: kept.clone(), keep: false });
                            }
                        }
                        advanced(ui, |ui| {
                            let mut on = model.compress_offline.contains(drive.as_str());
                            if widgets::toggle(ui, &mut on, "Compress offline copies", None).changed() {
                                actions.push(Action::SetCompressOffline(on));
                            }
                        });
                    }
                    Dialog::Trash { drive, confirm_empty, .. } => {
                        let entries = model.trash.get(drive.as_str());
                        match entries {
                            None => {
                                widgets::muted(ui, "Loading…");
                            }
                            Some(entries) if entries.is_empty() => {
                                widgets::muted(ui, "The recycle bin is empty.");
                            }
                            Some(entries) => {
                                if entries.len() >= MAX_TRASH_LISTED {
                                    widgets::small_muted(ui, tf!("Showing the {} most recently deleted files.", MAX_TRASH_LISTED));
                                    ui.add_space(theme::space::S);
                                }
                                for entry in entries {
                                    let days = (model.unix_now - entry.deleted_ms / 1000).max(0) / 86_400;
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new(&entry.path).monospace());
                                        // 0: deleted on another PC, at a time not known here.
                                        if entry.deleted_ms == 0 {
                                            widgets::small_muted(ui, format::bytes(entry.size));
                                        } else {
                                            widgets::small_muted(ui, tf!("{} · deleted {} days ago", format::bytes(entry.size), days));
                                        }
                                        if widgets::button(ui, widgets::Kind::Secondary, Some(widgets::icon::HISTORY), "Restore", !busy).clicked() {
                                            actions.push(Action::RestoreTrash { drive: drive.clone(), id: entry.id });
                                        }
                                    });
                                }
                                ui.add_space(theme::space::L);
                                if *confirm_empty {
                                    widgets::small_muted(ui, "Everything in the recycle bin is deleted for good. This cannot be undone.");
                                    if widgets::button(ui, widgets::Kind::Danger, Some(widgets::icon::DELETE), "Delete for good", !busy).clicked() {
                                        actions.push(Action::ConfirmEmptyTrash);
                                    }
                                } else if widgets::button(ui, widgets::Kind::Danger, Some(widgets::icon::DELETE), "Empty recycle bin", !busy).clicked() {
                                    actions.push(Action::AskEmptyTrash);
                                }
                            }
                        }
                    }
                    Dialog::Versions(view) => {
                        versions::dialog(ui, view, busy, show_change, actions);
                    }
                    Dialog::DriveSettings {
                        drive,
                        name,
                        cache_gb,
                        size,
                        preview_gb,
                        read_cache,
                        cache_dir,
                        unlimited,
                        retention,
                        write_buffer_mb,
                        remember_password,
                        error,
                    } => {
                        widgets::field(ui, "Drive name", name, "e.g. Archive", false, forms::MAX_NAME);
                        if drive_settings_mounted && current_name.as_deref() != Some(name.trim()) {
                            widgets::small_muted(ui, "Explorer shows the new name after the next mount.");
                        }
                        ui.add_space(theme::space::M);
                        drive_size_field(ui, size);
                        ui.add_space(theme::space::M);
                        ui.add_enabled_ui(*read_cache, |ui| cache_limits(ui, cache_gb, unlimited));
                        if encrypted {
                            ui.add_space(theme::space::S);
                            ui.checkbox(remember_password, tr("Remember the password on this PC"));
                            // the risk is said when it is chosen
                            if *remember_password {
                                widgets::small_muted(
                                    ui,
                                    "Anyone using this Windows account can then open the drive. It is saved the next time you unlock it.",
                                );
                            }
                        }
                        ui.add_space(theme::space::S);
                        if drive_settings_mounted && widgets::button(ui, widgets::Kind::Secondary, None, "Keep offline", !busy).clicked() {
                            actions.push(Action::ShowKeepOffline(drive.clone()));
                        }
                        if drive_settings_mounted && widgets::button(ui, widgets::Kind::Secondary, None, "Watched folder", !busy).clicked() {
                            actions.push(Action::ShowWatchFolder(drive.clone()));
                        }
                        advanced(ui, |ui| {
                            ui.add_enabled_ui(*read_cache, |ui| {
                                cache_age(ui, retention);
                                ui.add_space(theme::space::S);
                                let label = ui.label(tr("Thumbnail and icon cache"));
                                gb_row(ui, label.id, preview_gb, 0..=forms::MAX_PREVIEW_GB);
                            });
                            ui.add_space(theme::space::S);
                            ui.checkbox(read_cache, tr("Use cache"));
                            if !*read_cache {
                                widgets::small_muted(
                                    ui,
                                    "Without the cache, opening files, even frequent ones, is slower.",
                                );
                            }
                            ui.add_enabled_ui(*read_cache, |ui| {
                                widgets::field(
                                    ui,
                                    "Cache folder",
                                    cache_dir,
                                    r"D:\TeleFS\Cache",
                                    false,
                                    4096,
                                );
                                if on_hard_disk(cache_dir.trim()) {
                                    widgets::small_muted(
                                        ui,
                                        "That folder is on a hard disk (HD): opening files is slower.",
                                    );
                                }
                            });
                            if drive_settings_mounted {
                                ui.add_space(theme::space::S);
                                if widgets::button(ui, widgets::Kind::Ghost, None, "Clear cache", !busy).clicked() {
                                    actions.push(Action::AskClearCache(drive.clone()));
                                }
                            }
                            ui.add_space(theme::space::S);
                            let automatic = tf!("Automatic ({} MB)", buffer_automatic);
                            egui::ComboBox::from_label(tr("RAM buffer for this drive"))
                                .selected_text(match write_buffer_mb {
                                    Some(mb) => format!("{mb} MB"),
                                    None => automatic.clone(),
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(write_buffer_mb, None, automatic.clone());
                                    for mb in crate::settings::write_buffer_choices(buffer_cap) {
                                        ui.selectable_value(write_buffer_mb, Some(mb), format!("{mb} MB"));
                                    }
                                });
                            let total = other_buffers
                                + u32::from(write_buffer_mb.unwrap_or(buffer_automatic));
                            if total > u32::from(telefs_ipc::write_buffer::warning_mb(buffer_cap)) {
                                error_message(ui, tr(ABOVE_MEMORY_SHARE).as_ref());
                            }
                        });
                        if let Some(error) = error { error_message(ui, error); }
                        dialog_buttons(ui, actions, Action::SubmitDriveSettings, "Save settings", busy, false);
                    }
                    Dialog::Unlock { drive, password, error } => {
                        ui.add_space(theme::space::M);
                        saved_hint(ui, &model.drives, drive);
                        widgets::field(ui, "Drive password", &mut password.0, "Password", true, 256);
                        forgot_password(ui, recoverable, drive, actions);
                        if let Some(error) = error { error_message(ui, error); }
                        dialog_buttons(ui, actions, Action::SubmitUnlock, "Unlock drive", busy, false);
                    }
                    Dialog::EnableEncryption { drive, password, confirm, hint, understood, error } => {
                        widgets::banner(ui, widgets::Tone::Warning, widgets::icon::WARNING, "Keep this password safe", "The agent cannot recover an encryption password. Existing uploaded blocks will not be converted by this setting.", |_| {});
                        ui.add_space(theme::space::M);
                        widgets::field(ui, "New encryption password", &mut password.0, &forms::password_hint(), true, 256);
                        widgets::field(ui, "Confirm password", &mut confirm.0, "Enter it again", true, 256);
                        forgot_password(ui, recoverable, drive, actions);
                        saved_hint(ui, &model.drives, drive);
                        hint_field(ui, &mut hint.0);
                        ui.checkbox(understood, tr("I understand that losing this password can make encrypted files unreadable."));
                        if let Some(error) = error { error_message(ui, error); }
                        dialog_buttons(ui, actions, Action::SubmitEnableEncryption, "Enable encryption", busy, false);
                    }
                    Dialog::DisableEncryption { .. } => {
                        widgets::muted(ui, "New uploads will no longer be encrypted. Existing encrypted blocks remain encrypted and are not rewritten.");
                        ui.add_space(theme::space::M);
                        if let Some(note) = &model.encrypted_files_note {
                            error_message(ui, note);
                            if widgets::button(ui, widgets::Kind::Danger, Some(widgets::icon::DELETE), "Delete these files and turn encryption off", !busy).clicked() {
                                actions.push(Action::ConfirmRemoveEncryptedFiles);
                            }
                            ui.add_space(theme::space::S);
                        }
                        dialog_buttons(ui, actions, Action::ConfirmDisableEncryption, "Turn encryption off", busy, true);
                    }
                    Dialog::ChangePassword { old, new, confirm, hint, error, .. } => {
                        widgets::field(ui, "Current password", &mut old.0, "Current password", true, 256);
                        widgets::field(ui, "New password", &mut new.0, &forms::password_hint(), true, 256);
                        widgets::field(ui, "Confirm new password", &mut confirm.0, "Enter it again", true, 256);
                        hint_field(ui, &mut hint.0);
                        if let Some(error) = error { error_message(ui, error); }
                        dialog_buttons(ui, actions, Action::SubmitChangePassword, "Change password", busy, false);
                    }
                    Dialog::RemovePassword { drive, password, error } => {
                        widgets::muted(ui, "Whoever can read the drive's channel will be able to read all its files, old and new. Nothing is uploaded again.");
                        ui.add_space(theme::space::S);
                        widgets::muted(ui, PASSWORD_GONE_FOR_GOOD);
                        ui.add_space(theme::space::M);
                        widgets::field(ui, "Current password", &mut password.0, "Current password", true, 256);
                        if let Some(error) = error { error_message(ui, error); }
                        let mount = match removing {
                            Some(DriveState::Stopped) => Some(("Mount the drive", Action::Mount(drive.clone()))),
                            Some(DriveState::Locked) => Some(("Unlock the drive", Action::AskUnlock(drive.clone()))),
                            _ => None,
                        };
                        if let Some((label, action)) = mount
                            && widgets::button(ui, widgets::Kind::Secondary, None, label, !busy).clicked()
                        {
                            actions.push(action);
                        }
                        dialog_buttons(ui, actions, Action::SubmitRemovePassword, "Yes, remove the password", busy, true);
                    }
                    Dialog::Recovery { info, password, ask_both, error, .. } => {
                        match info {
                            Some(info) => recovery_settings(ui, *info, &mut password.0, *ask_both, busy, actions),
                            None => { widgets::muted(ui, "Loading…"); }
                        }
                        if let Some(error) = error { error_message(ui, error); }
                        ui.add_space(theme::space::L);
                        if widgets::button(ui, widgets::Kind::Ghost, None, "Close", !busy).clicked() {
                            actions.push(Action::CloseDialog);
                        }
                    }
                    Dialog::RecoveryKey { key, written, .. } => {
                        widgets::banner(ui, widgets::Tone::Warning, widgets::icon::WARNING, "Write it down now", "It is shown only this once.", |_| {});
                        ui.add_space(theme::space::M);
                        // group by group, so a narrow window never splits one
                        ui.horizontal_wrapped(|ui| {
                            for group in key.expose().split('-') {
                                ui.label(egui::RichText::new(group).monospace().size(18.0));
                                ui.add_space(theme::space::S);
                            }
                        });
                        ui.add_space(theme::space::S);
                        if widgets::button(ui, widgets::Kind::Secondary, None, "Copy", true).clicked() {
                            actions.push(Action::CopyRecoveryKey);
                        }
                        ui.add_space(theme::space::M);
                        ui.checkbox(written, tr("I wrote it down"));
                        ui.add_space(theme::space::L);
                        if widgets::button(ui, widgets::Kind::Primary, None, "Done", *written).clicked() {
                            actions.push(Action::CloseDialog);
                        }
                    }
                    Dialog::Recover { info, key, new, confirm, error, .. } => {
                        if info.both && !info.this_pc {
                            error_message(ui, tr("This drive also needs the PC that was set up for it.").as_ref());
                        }
                        if info.key {
                            let hint = if info.this_pc && !info.both {
                                "Leave empty to use this PC"
                            } else {
                                "14 groups of 4 characters"
                            };
                            widgets::field(ui, "Recovery key", &mut key.0, hint, false, 256);
                        } else {
                            widgets::muted(ui, "This PC sets the new password.");
                        }
                        widgets::field(ui, "New password", &mut new.0, &forms::password_hint(), true, 256);
                        widgets::field(ui, "Confirm new password", &mut confirm.0, "Enter it again", true, 256);
                        if let Some(error) = error { error_message(ui, error); }
                        dialog_buttons(ui, actions, Action::SubmitRecover, "Set a new password", busy, false);
                    }
                    Dialog::Restore { drive, name } => {
                        widgets::muted(ui, tf!("Restore the latest backup of {}?", name));
                        ui.add_space(theme::space::S);
                        widgets::small_muted(ui, "This replaces the saved file list on this PC. Files waiting to upload are kept for recovery.");
                        let uncertain = model.restore_uncertain.contains(drive.as_str());
                        if uncertain {
                            ui.add_space(theme::space::M);
                            restore_outcome_banner(ui);
                            ui.add_space(theme::space::M);
                        }
                        dialog_buttons(
                            ui,
                            actions,
                            Action::ConfirmRestore,
                            if uncertain { "Retry restore" } else { "Restore backup" },
                            busy,
                            true,
                        );
                    }
                    Dialog::UnmountBeforeRestore { name, error, .. } => {
                        widgets::muted(ui, tf!("To restore the latest backup, {} must be unmounted first.", name));
                        ui.add_space(theme::space::S);
                        if let Some(error) = error {
                            ui.add_space(theme::space::M);
                            error_message(ui, error);
                        }
                        dialog_buttons(
                            ui,
                            actions,
                            Action::ConfirmUnmountForRestore,
                            "Unmount drive",
                            busy,
                            false,
                        );
                    }
                    Dialog::FolderMapping {
                        drive,
                        folder,
                        chat_id,
                        error,
                    } => {
                        widgets::field(
                            ui,
                            "Folder to send to another channel",
                            folder,
                            "/Archive",
                            false,
                            80,
                        );
                        ui.add_space(theme::space::S);
                        let selected_channel = chat_id
                            .map(|id| {
                                available_channels
                                    .iter()
                                    .find(|chat| chat.id == id)
                                    .map(|chat| chat.title.clone())
                                    .unwrap_or_else(|| tf!("Unavailable channel {}", id))
                            })
                            .unwrap_or_else(|| tr("Drive primary channel").into_owned());
                        egui::ComboBox::new(("folder-route-channel", drive.clone()), tr("Upload channel"))
                            .selected_text(selected_channel)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(chat_id, None, tr("Drive primary channel"));
                                for chat in &available_channels {
                                    ui.selectable_value(chat_id, Some(chat.id), &chat.title);
                                }
                            });
                        if let Some(error) = error {
                            error_message(ui, error);
                        }
                        let folder = folder.trim().to_owned();
                        dialog_buttons(
                            ui,
                            actions,
                            Action::SetFolderChannel {
                                drive: drive.clone(),
                                folder,
                                chat_id: *chat_id,
                            },
                            "Save destination",
                            busy,
                            false,
                        );
                    }
                    Dialog::CancelAll { files, .. } => {
                        widgets::muted(ui, tf!("Files to cancel: {}", files));
                        ui.add_space(theme::space::S);
                        widgets::small_muted(ui, "What was not sent leaves the drive. Files already sent stay.");
                        ui.add_space(theme::space::L);
                        ui.horizontal_wrapped(|ui| {
                            if widgets::button(ui, widgets::Kind::Ghost, None, "Keep uploading", true).clicked() {
                                actions.push(Action::CloseDialog);
                            }
                            if widgets::button(ui, widgets::Kind::Danger, None, "Cancel all uploads", true).clicked() {
                                actions.push(Action::ConfirmCancelAll);
                            }
                        });
                    }
                    Dialog::CancelUpload { path, .. } => {
                        widgets::muted(ui, tf!("Stop uploading {}?", path));
                        ui.add_space(theme::space::S);
                        widgets::small_muted(ui, "The file is removed from the drive and TeleFS deletes its copy of it. This cannot be undone. To stop for now, pause the upload instead.");
                        ui.add_space(theme::space::L);
                        ui.horizontal_wrapped(|ui| {
                            if widgets::button(ui, widgets::Kind::Ghost, None, "Keep the file", true).clicked() {
                                actions.push(Action::CloseDialog);
                            }
                            if widgets::button(ui, widgets::Kind::Danger, None, "Cancel and remove the file", true).clicked() {
                                actions.push(Action::ConfirmCancelUpload);
                            }
                        });
                    }
                    Dialog::Logout => {
                        widgets::muted(ui, "Sign out of Telegram on this agent? You will need to authenticate again before mounting drives.");
                        ui.add_space(theme::space::S);
                        widgets::small_muted(ui, "This does not delete drive contents or remote messages.");
                        dialog_buttons(ui, actions, Action::ConfirmLogout, "Sign out", busy, true);
                    }
                    Dialog::StopAgent { pending_files, pending_bytes } => {
                        widgets::muted(ui, "Stop the background agent? The desktop window will close after the request completes.");
                        if *pending_files > 0 || in_memory > 0 {
                            ui.add_space(theme::space::S);
                            let body = if in_memory > 0 {
                                tf!("{} files are only in memory and are lost if the PC shuts down. Wait for the upload to finish.", in_memory)
                            } else {
                                tf!("{} files · {} not yet confirmed", pending_files, format::bytes(*pending_bytes))
                            };
                            widgets::banner(ui, widgets::Tone::Danger, widgets::icon::WARNING, "Uploads are still pending", &body, |_| {});
                        }
                        dialog_buttons(ui, actions, Action::ConfirmStopAgent, "Stop agent", busy, true);
                    }
                    Dialog::CloseHint => {
                        widgets::muted(ui, "Closing this window keeps TeleFS in the notification area. Your agent and transfers will continue.");
                        ui.add_space(theme::space::M);
                        dialog_buttons(ui, actions, Action::ConfirmCloseHint, "Hide window", false, false);
                    }
                }
            });
        });
}

/// Where a drive's password is asked for, and only when something is set up to recover it.
fn forgot_password(ui: &mut egui::Ui, offered: bool, drive: &str, actions: &mut Vec<Action>) {
    if offered && widgets::link(ui, "Forgot the password?").clicked() {
        actions.push(Action::AskRecover(drive.into()));
    }
}

/// The ways to set a new password without the old one, each behind the current password.
fn recovery_settings(
    ui: &mut egui::Ui,
    info: telefs_ipc::protocol::RecoveryInfo,
    password: &mut String,
    ask_both: bool,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    use telefs_ipc::protocol::RecoveryChange;
    let mut change = |change| actions.push(Action::SubmitRecovery(change));
    widgets::field(
        ui,
        "Current password",
        password,
        "Current password",
        true,
        256,
    );
    ui.add_space(theme::space::S);
    widgets::muted(
        ui,
        if info.key {
            "A recovery key is set up."
        } else {
            "No recovery key."
        },
    );
    if info.unconfirmed {
        widgets::banner(
            ui,
            widgets::Tone::Warning,
            widgets::icon::WARNING,
            "The recovery key was never confirmed as written down",
            "If you do not have it, replace it.",
            |_| {},
        );
    }
    ui.horizontal_wrapped(|ui| {
        let label = if info.key {
            "Replace recovery key"
        } else {
            "Create recovery key"
        };
        let key = Some(widgets::icon::KEY);
        if widgets::button(ui, widgets::Kind::Secondary, key, label, !busy).clicked() {
            change(RecoveryChange::NewKey);
        }
        let remove = "Remove recovery key";
        if info.key
            && !info.both
            && widgets::button(ui, widgets::Kind::Ghost, None, remove, !busy).clicked()
        {
            change(RecoveryChange::RemoveKey);
        }
    });
    ui.add_space(theme::space::M);
    let mut this_pc = info.this_pc;
    ui.add_enabled_ui(!busy && !info.both, |ui| {
        let label = "This PC can set a new password";
        if widgets::toggle(ui, &mut this_pc, label, None).changed() {
            change(RecoveryChange::TrustThisPc(this_pc));
        }
    });
    ui.add_space(theme::space::S);
    let mut both = info.both;
    ui.add_enabled_ui(!busy, |ui| {
        let label = "Require the key and this PC together";
        if widgets::toggle(ui, &mut both, label, None).changed() {
            change(RecoveryChange::RequireBoth(both));
        }
    });
    if ask_both {
        ui.add_space(theme::space::S);
        widgets::banner(
            ui,
            widgets::Tone::Danger,
            widgets::icon::WARNING,
            "Recovery can be lost",
            "If this PC or the written key is lost, a forgotten password cannot be recovered.",
            |ui| {
                let confirm = "Require both";
                if widgets::button(ui, widgets::Kind::Danger, None, confirm, !busy).clicked() {
                    change(RecoveryChange::RequireBoth(true));
                }
            },
        );
    }
}

/// The size Windows shows for a drive: a typed number and its unit.
fn drive_size_field(ui: &mut egui::Ui, size: &mut forms::DriveSize) {
    ui.horizontal(|ui| {
        let label = ui.label(tr("Drive size shown by Windows"));
        let range = 1.0..=size.unit.max_value() as f64;
        let (response, typed) = number_box(ui, size.value as f64, range, 0, "");
        response.labelled_by(label.id);
        size.value = typed as _;
        let unit = egui::ComboBox::from_id_salt("drive_size_unit")
            .width(64.0)
            .selected_text(size.unit.label())
            .show_ui(ui, |ui| {
                for unit in forms::SizeUnit::ALL {
                    ui.selectable_value(&mut size.unit, unit, unit.label());
                }
            });
        unit.response.labelled_by(label.id);
        // the unit may have just changed under the number
        size.value = size.value.min(size.unit.max_value());
    });
}

fn add_drive_dialog(
    ui: &mut egui::Ui,
    form: &mut forms::AddDriveForm,
    free_letters: &[char],
    busy: bool,
    actions: &mut Vec<Action>,
) {
    widgets::field(
        ui,
        "Drive name",
        &mut form.name,
        "e.g. Archive",
        false,
        forms::MAX_NAME,
    );
    widgets::field(
        ui,
        "Explorer label",
        &mut form.label,
        "Same as the drive name",
        false,
        forms::MAX_LABEL,
    );
    ui.add_space(theme::space::S);
    widgets::small_muted(ui, "Mount location");
    ui.horizontal(|ui| {
        let letter_selected = matches!(form.target, forms::MountTarget::Letter(_));
        if ui
            .selectable_label(letter_selected, tr("Drive letter"))
            .clicked()
            && let Some(letter) =
                forms::suggest_letter(free_letters).or_else(|| form_letter(&form.target))
        {
            form.target = forms::MountTarget::Letter(letter);
        }
        let folder_selected = matches!(form.target, forms::MountTarget::Folder(_));
        if ui
            .selectable_label(folder_selected, tr("Empty folder"))
            .clicked()
        {
            form.target = forms::MountTarget::Folder(String::new());
        }
    });
    match &mut form.target {
        forms::MountTarget::Letter(letter) => {
            ui.horizontal(|ui| {
                egui::ComboBox::new("drive-letter", tr("Available drive letter"))
                    .selected_text(format!("{letter}:", letter = *letter))
                    .show_ui(ui, |ui| {
                        let current = *letter;
                        ui.selectable_value(letter, current, format!("{current}:"));
                        for available in free_letters
                            .iter()
                            .copied()
                            .filter(|candidate| *candidate != current)
                        {
                            ui.selectable_value(letter, available, format!("{available}:"));
                        }
                    });
            });
            if let Some(note) = forms::letter_note(free_letters, *letter) {
                widgets::small_muted(ui, note);
            }
            if free_letters.is_empty() {
                widgets::small_muted(
                    ui,
                    "No unused drive letters were found. Choose an empty folder instead.",
                );
            }
        }
        forms::MountTarget::Folder(path) => {
            let label = widgets::small_muted(ui, "Empty folder path");
            ui.horizontal(|ui| {
                let field_width = (ui.available_width() - 124.0).max(160.0);
                ui.add(
                    egui::TextEdit::singleline(path)
                        .hint_text(r"D:\TeleFS\Archive")
                        .char_limit(4096)
                        .desired_width(field_width)
                        .margin(egui::Margin::symmetric(10, 7)),
                )
                .labelled_by(label.id);
                if widgets::button(ui, widgets::Kind::Secondary, None, "Choose...", true).clicked()
                {
                    actions.push(Action::ChooseMountFolder);
                }
            });
        }
    }
    ui.add_space(theme::space::S);
    cache_limits(ui, &mut form.cache_gb, &mut form.cache_unlimited);
    ui.add_space(theme::space::S);
    drive_size_field(ui, &mut form.size);
    ui.checkbox(
        &mut form.auto_mount,
        tr("Mount automatically when the agent starts"),
    );
    if !form.auto_mount {
        widgets::banner(
            ui,
            widgets::Tone::Danger,
            widgets::icon::WARNING,
            "Automatic mounting is off",
            "Automatic mounting is off. After every restart your drive stays disconnected until you mount it by hand.",
            |_| {},
        );
    }
    advanced(ui, |ui| {
        cache_age(ui, &mut form.cache_retention);
        ui.checkbox(
            &mut form.use_existing_channel,
            tr("Use an existing marked channel"),
        )
        .on_hover_text(tr(
            "Reconnect from another PC or after reinstall with channel_id from drives.json.",
        ));
        if form.use_existing_channel {
            widgets::field(ui, "Channel ID", &mut form.channel_id, "-100…", false, 32);
        }
    });
    if let Some(error) = &form.error {
        ui.add_space(theme::space::S);
        error_message(ui, error);
    }
    dialog_buttons(
        ui,
        actions,
        Action::SubmitAddDrive,
        "Create drive",
        busy,
        false,
    );
}

fn form_letter(target: &forms::MountTarget) -> Option<char> {
    match target {
        forms::MountTarget::Letter(letter) => Some(*letter),
        forms::MountTarget::Folder(_) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn delete_drive_dialog(
    ui: &mut egui::Ui,
    name: &str,
    typed: &mut String,
    info: Option<&crate::model::DeleteInfo>,
    error: Option<&str>,
    wait: Option<u64>,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    widgets::muted(ui, tf!("Delete {}? There is no undo.", name));
    ui.add_space(theme::space::S);
    if let Some(info) = info {
        widgets::small_muted(
            ui,
            if info.synced {
                "This erases the drive on Telegram and for every device it is synced with."
            } else {
                "This erases the drive and all its files, on Telegram and on this computer."
            },
        );
        if info.unsent {
            widgets::small_muted(ui, "Files not sent yet are lost too.");
        }
        if !info.linked_folders.is_empty() {
            widgets::small_muted(
                ui,
                tf!(
                    "The channels linked to these folders stay on Telegram: {}",
                    info.linked_folders.join(", ")
                ),
            );
        }
        ui.add_space(theme::space::M);
        widgets::field(ui, "Type the drive's name", typed, name, false, 128);
    } else if error.is_none() {
        widgets::small_muted(ui, "Checking the drive…");
    }
    if let Some(error) = error {
        error_message(ui, error);
    }
    // the countdown has to move without the mouse doing so
    if wait.is_some_and(|secs| secs > 0) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(200));
    }
    let label = match wait {
        Some(secs) if secs > 0 => tf!("Delete drive ({})", secs),
        _ => tr("Delete drive").into_owned(),
    };
    let ready = wait == Some(0) && typed.trim() == name.trim() && !busy;
    ui.add_space(theme::space::L);
    ui.horizontal(|ui| {
        if widgets::button(ui, widgets::Kind::Ghost, None, "Cancel", !busy).clicked() {
            actions.push(Action::CloseDialog);
        }
        let label = if busy { "Working…" } else { &label };
        if widgets::button(ui, widgets::Kind::Danger, None, label, ready).clicked() {
            actions.push(Action::ConfirmDelete);
        }
    });
}

fn dialog_title(dialog: &Dialog) -> &'static str {
    match dialog {
        Dialog::AddDrive(_) => "Add a drive",
        Dialog::RemoveDrive { .. } => "Remove drive",
        Dialog::DeleteDrive { .. } => "Delete drive",
        Dialog::ClearCache { .. } => "Clear cache",
        Dialog::Trash { .. } => "Recycle bin",
        Dialog::Versions(_) => "Earlier versions",
        Dialog::KeepOffline { .. } => "Keep offline",
        Dialog::WatchFolder { .. } => "Watched folder",
        Dialog::DriveSettings { .. } => "Drive settings",
        Dialog::Unlock { .. } => "Unlock drive",
        Dialog::EnableEncryption { .. } => "Enable encryption",
        Dialog::DisableEncryption { .. } => "Turn encryption off?",
        Dialog::ChangePassword { .. } => "Change encryption password",
        Dialog::RemovePassword { .. } => "Remove password?",
        Dialog::Recovery { .. } => "Password recovery",
        Dialog::RecoveryKey { .. } => "Your recovery key",
        Dialog::Recover { .. } => "Set a new password",
        Dialog::Restore { .. } => "Restore from a backup?",
        Dialog::UnmountBeforeRestore { .. } => "Unmount before restore?",
        Dialog::FolderMapping { .. } => "Choose a channel for a folder",
        Dialog::CancelAll { .. } => "Cancel all uploads?",
        Dialog::CancelUpload { .. } => "Cancel this upload?",
        Dialog::Logout => "Sign out?",
        Dialog::StopAgent { .. } => "Stop the agent?",
        Dialog::CloseHint => "Keep running in the notification area",
    }
}

fn dialog_is_busy(dialog: &Dialog, busy: &std::collections::BTreeSet<Busy>) -> bool {
    let key = match dialog {
        Dialog::AddDrive(_) => Busy::AddDrive,
        Dialog::RemoveDrive { drive, .. }
        | Dialog::DeleteDrive { drive, .. }
        | Dialog::ClearCache { drive, .. }
        | Dialog::DriveSettings { drive, .. }
        | Dialog::Unlock { drive, .. }
        | Dialog::EnableEncryption { drive, .. }
        | Dialog::DisableEncryption { drive }
        | Dialog::ChangePassword { drive, .. }
        | Dialog::RemovePassword { drive, .. }
        | Dialog::Recovery { drive, .. }
        | Dialog::Recover { drive, .. }
        | Dialog::KeepOffline { drive, .. }
        | Dialog::WatchFolder { drive, .. } => Busy::Drive(drive.clone()),
        Dialog::UnmountBeforeRestore { drive, .. } => Busy::Drive(drive.clone()),
        Dialog::Trash { drive, .. } => Busy::Trash(drive.clone()),
        Dialog::Versions(view) => {
            return busy.contains(&Busy::Versions(view.drive.clone()))
                || busy.contains(&Busy::VersionSettings(view.drive.clone()));
        }
        Dialog::Restore { drive, .. } => Busy::Restore(drive.clone()),
        Dialog::FolderMapping { drive, .. } => Busy::FolderRoute(drive.clone()),
        Dialog::Logout => Busy::Logout,
        Dialog::StopAgent { .. } => Busy::Shutdown,
        Dialog::CancelAll { .. }
        | Dialog::CancelUpload { .. }
        | Dialog::CloseHint
        | Dialog::RecoveryKey { .. } => {
            return false;
        }
    };
    busy.contains(&key)
}

fn dialog_buttons(
    ui: &mut egui::Ui,
    actions: &mut Vec<Action>,
    confirm: Action,
    confirm_label: &str,
    busy: bool,
    danger: bool,
) {
    ui.add_space(theme::space::L);
    ui.horizontal(|ui| {
        if widgets::button(ui, widgets::Kind::Ghost, None, "Cancel", !busy).clicked() {
            actions.push(Action::CloseDialog);
        }
        if widgets::button(
            ui,
            if danger {
                widgets::Kind::Danger
            } else {
                widgets::Kind::Primary
            },
            None,
            if busy { "Working…" } else { confirm_label },
            !busy,
        )
        .clicked()
        {
            actions.push(confirm);
        }
    });
}

fn render_toasts(ctx: &egui::Context, model: &Model, actions: &mut Vec<Action>) {
    if model.toasts.is_empty() {
        return;
    }
    egui::Area::new(Id::unique("telefs-toasts"))
        .anchor(Align2::RIGHT_TOP, vec2(-20.0, 20.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.vertical(|ui| {
                for toast in &model.toasts {
                    let (tone, glyph) = match toast.kind {
                        ToastKind::Info => (widgets::Tone::Accent, widgets::icon::INFO),
                        ToastKind::Success => (widgets::Tone::Success, widgets::icon::DONE),
                        ToastKind::Error => (widgets::Tone::Danger, widgets::icon::ERROR),
                    };
                    widgets::card(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.label(
                                RichText::new(glyph)
                                    .font(widgets::icon_font(17.0))
                                    .color(tone.colors(theme::Palette::current(ctx)).0),
                            );
                            ui.label(short_error(&toast.text));
                            if widgets::icon_button(
                                ui,
                                widgets::icon::CLOSE,
                                "Dismiss notification",
                                true,
                            )
                            .clicked()
                            {
                                actions.push(Action::DismissToast(toast.id));
                            }
                        });
                    });
                    ui.add_space(theme::space::S);
                }
            });
        });
}

/// The production eframe application. It owns the model/controller and platform shell; the
/// `WorkerBackend` is the only component that can send requests to the agent.
pub struct DesktopApp {
    pub controller: Controller<WorkerBackend>,
    platform: PlatformRuntime,
    cache: ViewCache,
    tray_entries: Vec<TrayEntry>,
    shutdown_reason: Option<String>,
    first_frame: crate::window::FirstFrameVisibility,
}

impl DesktopApp {
    pub fn new(
        model: Model,
        backend: WorkerBackend,
        platform: PlatformRuntime,
        start_visible: bool,
    ) -> Self {
        Self {
            controller: Controller::new(model, backend),
            platform,
            cache: ViewCache::default(),
            tray_entries: Vec::new(),
            shutdown_reason: None,
            first_frame: crate::window::FirstFrameVisibility::new(start_visible),
        }
    }
}

impl eframe::App for DesktopApp {
    // Unlike `ui`, eframe also runs this while the window is minimized.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = std::time::Instant::now();
        let unix_now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs() as i64);
        self.controller.model.tick(now, unix_now);
        self.controller.pump();

        if self.platform.show_requested() {
            self.controller
                .act(Action::Tray(crate::model::TrayCommand::Show));
            // `ui` carries that out, and is not run until the window is no longer minimized.
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        let reason = self.controller.model.shutdown_block_reason();
        if self.shutdown_reason != reason {
            if let Err(error) = self.platform.sync_shutdown_block(reason.as_deref()) {
                self.controller
                    .model
                    .effect_failed("ask Windows to wait", &error);
            }
            self.shutdown_reason = reason;
        }

        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // First, so that a show this pass asks for (a tray Show) is queued after the hide.
        self.first_frame.apply(ui.ctx());
        if self.platform.shutdown_requested() && !self.controller.model.quitting {
            self.controller.model.quit_for_update();
        }
        let ctx = ui.ctx().clone();
        if ctx.input(|input| input.viewport().close_requested()) && !self.controller.model.quitting
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.controller.act(Action::CloseRequested);
        }

        for command in self.platform.tray_commands() {
            self.controller.act(Action::Tray(command));
        }
        if self.controller.model.screen() == Screen::Main
            && let Some(page) = requested_page(&ctx)
        {
            self.controller.act(Action::Navigate(page));
        }

        let actions = render(ui, &mut self.controller.model, &mut self.cache);
        crate::copy::menu(&ctx);
        for action in actions {
            self.controller.act(action);
        }

        let entries = self.controller.model.tray_menu();
        if self.tray_entries != entries {
            if let Err(error) = self.platform.sync_tray(&entries) {
                self.controller
                    .model
                    .effect_failed("update the notification-area menu", &error);
            }
            self.tray_entries = entries;
        }

        let effects = self.controller.model.take_effects();
        for effect in effects {
            if effect == crate::model::Effect::Reconnect {
                self.controller.backend.retry_now();
                continue;
            }
            let copying_logs = matches!(effect, crate::model::Effect::CopyText(_));
            let what = effect_name(&effect);
            let turned_off = effect == crate::model::Effect::DisableAutostart;
            let autostart_changed = turned_off
                || matches!(
                    effect,
                    crate::model::Effect::SetAutostart(_)
                        | crate::model::Effect::EnableAutostartByDefault
                );
            match self.platform.perform(effect) {
                Ok(Some(crate::platform::PlatformOutput::Environment(env))) => {
                    let still_on = env.autostart;
                    self.controller.model.set_environment(env);
                    if turned_off {
                        self.controller.model.autostart_off_checked(still_on);
                    }
                }
                Ok(Some(crate::platform::PlatformOutput::MountFolder(path))) => {
                    self.controller.model.act(Action::MountFolderPicked(path));
                    ctx.request_repaint();
                }
                Ok(None) => {
                    if copying_logs {
                        self.controller.model.log_copy_succeeded();
                        ctx.request_repaint();
                    }
                }
                Err(error) => {
                    if autostart_changed {
                        self.controller
                            .model
                            .set_environment(self.platform.environment());
                    }
                    self.controller.model.effect_failed(what, &error);
                }
            }
        }
    }
}

fn effect_name(effect: &crate::model::Effect) -> &'static str {
    match effect {
        crate::model::Effect::OpenPath(_) => "open the selected path",
        crate::model::Effect::OpenUrl(_) => "open the link",
        crate::model::Effect::PickMountFolder => "choose the mount folder",
        crate::model::Effect::CopyText(_) => "copy the diagnostics",
        crate::model::Effect::CopySecret(_) => "copy the recovery key",
        crate::model::Effect::ClearSecretCopy => "clear the clipboard",
        crate::model::Effect::SetAutostart(_) => "change Windows sign-in startup",
        crate::model::Effect::DisableAutostart => "turn off starting with Windows",
        crate::model::Effect::EnableAutostartByDefault => "change Windows sign-in startup",
        crate::model::Effect::SaveSettings(_)
        | crate::model::Effect::SaveGroupSmallFiles(_)
        | crate::model::Effect::SaveVerifyUploads(_)
        | crate::model::Effect::SaveTrashFolder(_)
        | crate::model::Effect::SaveVersionsFolder(_)
        | crate::model::Effect::NotifyUploadFailed(_) => "save window settings",
        crate::model::Effect::StartAgent => "start the background agent",
        crate::model::Effect::Reconnect => "reconnect to the agent",
        crate::model::Effect::CheckEnvironment => "check Windows components",
        crate::model::Effect::HideWindow => "hide the window",
        crate::model::Effect::ShowWindow => "show the window",
        crate::model::Effect::Quit => "close TeleFS",
    }
}

fn requested_page(ctx: &egui::Context) -> Option<Page> {
    ctx.input(|input| {
        input.events.iter().find_map(|event| match event {
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => shortcut_page(*key, *modifiers),
            _ => None,
        })
    })
}

fn shortcut_page(key: egui::Key, modifiers: egui::Modifiers) -> Option<Page> {
    if !(modifiers.ctrl || modifiers.command) || modifiers.shift || modifiers.alt {
        return None;
    }
    match key {
        egui::Key::Num1 => Some(Page::Drives),
        egui::Key::Num3 => Some(Page::Backup),
        egui::Key::Num4 => Some(Page::Settings),
        egui::Key::Num5 => Some(Page::About),
        egui::Key::Num6 => Some(Page::Uploads),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_unit_change_keeps_the_drive_size_within_what_the_unit_allows() {
        use crate::forms::{DriveSize, SizeUnit};
        let mut harness = Harness::new_ui_state(
            |ui, size: &mut DriveSize| super::drive_size_field(ui, size),
            DriveSize {
                value: 100,
                unit: SizeUnit::Gb,
            },
        );
        for (value, unit, kept) in [
            (100, SizeUnit::Pb, 8),
            (9000, SizeUnit::Tb, 8192),
            (100, SizeUnit::Tb, 100),
        ] {
            *harness.state_mut() = DriveSize { value, unit };
            harness.run();
            assert_eq!(harness.state().value, kept, "{value} {}", unit.label());
            assert!(harness.state().bytes().is_ok());
        }
    }

    use super::*;
    use crate::i18n::Lang;

    mod password_removal;
    use egui_kittest::{Harness, kittest::NodeT as _, kittest::Queryable as _};
    use telefs_ipc::protocol::{
        AuthInfo, AvailableUpdate, ChatDocumentInfo, ChatInfo, ChatKind,
        DEFAULT_SNAPSHOT_INTERVAL_SECS, DriveOptions, FolderChannelInfo, FolderSyncState,
        ImportedChatInfo, Secret, TransferInfo, UpdateInfo,
    };

    struct TestUi {
        model: Model,
        cache: ViewCache,
        actions: Vec<Action>,
    }

    fn logged_in_ui() -> TestUi {
        let now = std::time::Instant::now();
        let mut model = Model::new(
            crate::settings::UiPrefs::default(),
            Default::default(),
            now,
            1_800_000_000,
        );
        model.connection = Connection::Online;
        model.auth = Some(AuthInfo::LoggedIn);
        TestUi {
            model,
            cache: ViewCache::default(),
            actions: Vec::new(),
        }
    }

    #[test]
    fn the_phone_is_named_only_when_the_code_went_to_it() {
        use telefs_ipc::protocol::{CodeDelivery, CodeVia};
        for (via, on_phone) in [
            (None, true),
            (Some(CodeVia::App), true),
            (Some(CodeVia::Sms), true),
            (Some(CodeVia::Call), true),
            (Some(CodeVia::Other), true),
            (Some(CodeVia::Email), false),
            (Some(CodeVia::EmailSetup), false),
            (Some(CodeVia::EmailSetupSent), false),
        ] {
            let mut state = logged_in_ui();
            state.model.prefs.lang = Some(Lang::EnUs);
            state.model.auth = Some(AuthInfo::CodeSent);
            state.model.login.code_sent_to =
                Some(crate::model::SecretText("+5511912345678".into()));
            state.model.login.code_delivery = via.map(|via| {
                let delivery = CodeDelivery {
                    via,
                    next: None,
                    wait_secs: 0,
                };
                (delivery, std::time::Instant::now())
            });
            let harness = harness_for(state, vec2(860.0, 620.0));
            harness.get_by_label("Start over");
            assert_eq!(
                harness.query_by_label("Enter the Telegram code").is_some(),
                on_phone,
                "title for {via:?}"
            );
            assert_eq!(
                harness
                    .query_by_label_contains("We sent a code to")
                    .is_some(),
                on_phone,
                "phone line for {via:?}"
            );
        }
    }

    #[test]
    fn stopping_says_how_many_files_are_only_in_memory() {
        for (lang, words) in [
            (Lang::EnUs, "3 files are only in memory"),
            (Lang::PtBr, "3 arquivos estão só na memória"),
        ] {
            let mut state = logged_in_ui();
            state.model.prefs.lang = Some(lang);
            state.model.transfers.insert(
                "drive-1".into(),
                telefs_ipc::protocol::TransferInfo {
                    queued: 3,
                    ram_only_files: 3,
                    ..Default::default()
                },
            );
            state.model.dialog = Some(Dialog::StopAgent {
                pending_files: 3,
                pending_bytes: 512,
            });
            let harness = harness_for(state, vec2(1_080.0, 900.0));
            harness.get_by_label_contains(words);
        }
    }

    #[test]
    fn lost_files_are_named_on_screen_until_dismissed() {
        for (lang, title, button) in [
            (Lang::EnUs, "Copy these files again", "Dismiss"),
            (Lang::PtBr, "Copie estes arquivos novamente", "Dispensar"),
        ] {
            let mut state = logged_in_ui();
            state.model.prefs.lang = Some(lang);
            state.model.drives = vec![sample_drive("drive-1", DriveState::Mounted)];
            *state.model.drives[0].lost = telefs_ipc::protocol::LostFiles {
                paths: vec!["/photos/new.bin".into()],
                total: 3,
            };
            let id = "drive-1".to_string();
            let mut harness = harness_for(state, vec2(1_080.0, 900.0));
            assert!(harness.query_all_by_label_contains(title).next().is_some());
            harness.get_by_label_contains("/photos/new.bin");
            harness.get_by_label(button).click();
            harness.run_steps(3);
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&Action::DismissLostFiles(id))
            );
        }
    }

    #[test]
    fn no_language_bar_sits_above_the_app() {
        let mut state = logged_in_ui();
        state.model.connection = Connection::Offline {
            reason: "The local agent is not responding.".into(),
        };
        state.model.prefs.lang = Some(Lang::EnUs);
        let harness = harness_for(state, vec2(860.0, 620.0));
        assert!(harness.query_by_label("Language / Idioma").is_none());
    }

    #[test]
    fn startup_loading_screen_has_its_title_in_both_languages() {
        for (lang, title) in [
            (
                Lang::EnUs,
                "Starting the agent and connecting to Telegram...",
            ),
            (Lang::PtBr, "Iniciando o agente e conectando ao Telegram..."),
        ] {
            let mut state = logged_in_ui();
            state.model.auth = Some(AuthInfo::Checking);
            state.model.prefs.lang = Some(lang);
            let harness = harness_for(state, vec2(860.0, 620.0));
            harness.get_by_label(title);
        }
    }

    #[test]
    fn successful_log_copy_shows_the_portuguese_confirmation_next_to_its_button() {
        let mut state = logged_in_ui();
        state.model.page = Page::About;
        state.model.logs = vec!["synthetic diagnostic".into()];
        state.model.prefs.lang = Some(Lang::PtBr);
        state.model.log_copy_succeeded();

        let harness = harness_for(state, vec2(1_080.0, 900.0));
        let copy = harness.get_by_role_and_label(egui::accesskit::Role::Button, "Copiar o log");
        let copied = harness.get_by_label("Copiado");
        assert!(copied.rect().center().distance(copy.rect().center()) < 220.0);
    }

    #[test]
    fn updates_are_checked_only_after_a_manual_settings_click() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(Lang::EnUs);
        let mut harness = harness_for(state, vec2(1_080.0, 1_000.0));
        assert!(harness.state().actions.is_empty());
        assert!(
            !harness.state().model.is_busy(&Busy::UpdateCheck),
            "opening Settings must not start an update check"
        );

        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Check for updates")
            .click();
        harness.run_steps(2);
        assert!(harness.state().actions.contains(&Action::CheckForUpdates));
        assert!(harness.state().model.is_busy(&Busy::UpdateCheck));

        harness.state_mut().model.update_info = Some(UpdateInfo {
            current_version: "1.0.1".into(),
            available: Some(AvailableUpdate {
                version: "1.0.2".into(),
                release_notes: "Small fixes".into(),
            }),
        });
        harness.run_steps(2);
        harness.get_by_label("Version 1.0.2 is available.");
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Download and install");
        harness.state_mut().model.busy.remove(&Busy::UpdateCheck);
        harness.state_mut().model.prefs.lang = Some(Lang::PtBr);
        harness.run_steps(2);
        harness.get_by_label("A versão 1.0.2 está disponível.");
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Baixar e instalar");
    }

    fn qr_login_ui() -> TestUi {
        let now = std::time::Instant::now();
        let mut model = Model::new(
            crate::settings::UiPrefs::default(),
            Default::default(),
            now,
            1_800_000_000,
        );
        model.connection = Connection::Online;
        model.auth = Some(AuthInfo::QrPending {
            url: Secret::new("tg://login?token=synthetic-test-token"),
            expires: model.unix_now + 120,
        });
        TestUi {
            model,
            cache: ViewCache::default(),
            actions: Vec::new(),
        }
    }

    #[test]
    fn keyboard_shortcuts_cover_each_main_page_and_require_a_command_modifier() {
        let control = egui::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        let expected = [
            Page::Drives,
            Page::Backup,
            Page::Settings,
            Page::About,
            Page::Uploads,
        ];
        let keys = [
            egui::Key::Num1,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
        ];
        for (key, page) in keys.into_iter().zip(expected) {
            assert_eq!(shortcut_page(key, control), Some(page));
        }
        assert_eq!(
            shortcut_page(egui::Key::Num2, control),
            None,
            "the merged uploads page has no second shortcut"
        );
        assert_eq!(shortcut_page(egui::Key::Num1, Default::default()), None);
        assert_eq!(
            shortcut_page(
                egui::Key::Num1,
                egui::Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Default::default()
                }
            ),
            None
        );
    }

    #[test]
    fn keyboard_tab_and_enter_navigate_main_pages() {
        let mut harness = Harness::builder()
            .with_size(vec2(1_080.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                logged_in_ui(),
            );
        harness.run();

        let mut focused_page = None;
        for _ in 0..24 {
            harness.key_press(egui::Key::Tab);
            harness.run();
            for page in Page::ALL {
                if harness
                    .get_by_role_and_label(egui::accesskit::Role::Button, page.title())
                    .accesskit_node()
                    .is_focused()
                {
                    focused_page = Some(page);
                    break;
                }
            }
            if focused_page == Some(Page::Backup) {
                break;
            }
        }
        assert_eq!(focused_page, Some(Page::Backup));

        harness.key_press(egui::Key::Enter);
        harness.run();
        assert_eq!(harness.state().model.page, Page::Backup);
    }

    #[test]
    fn phone_mask_keeps_only_the_country_and_last_four_digits_visible() {
        assert_eq!(mask_phone("+5511987654321"), "phone ending in 4321");
        assert_eq!(mask_phone("+12"), "your phone");
    }

    #[test]
    fn navigation_and_opt_in_autostart_are_available_as_accessible_controls() {
        let mut harness = Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                logged_in_ui(),
            );
        harness.run();

        harness.get_by_label("Settings").click();
        harness.run();
        assert_eq!(harness.state().model.page, Page::Settings);
        harness.get_by_role_and_label(egui::accesskit::Role::Slider, "Interface size");

        let autostart = harness.get_by_role_and_label(
            egui::accesskit::Role::Switch,
            "Start TeleFS when I sign in to Windows",
        );
        let autostart_rect = autostart.rect();
        let content_rect = harness.ctx.content_rect();
        assert!(
            autostart_rect.right() <= content_rect.right(),
            "autostart control {autostart_rect:?} is outside content {content_rect:?}"
        );
        autostart.click();
        harness.run();
        assert!(
            harness.state().model.env.autostart,
            "actions seen: {:?}",
            harness.state().actions
        );

        for page in Page::ALL {
            let nav = harness.get_by_role_and_label(egui::accesskit::Role::Button, page.title());
            nav.click();
            harness.run();
            assert_eq!(
                harness.state().model.page,
                page,
                "actions seen: {:?}",
                harness.state().actions
            );
        }

        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, Page::Drives.title())
            .click();
        harness.run();

        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Add drive")
            .click();
        harness.run();
        assert!(matches!(
            harness.state().model.dialog,
            Some(Dialog::AddDrive(_))
        ));
        harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Drive name");
        harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Explorer label");
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Create drive");
    }

    #[test]
    fn login_states_render_qr_phone_code_and_two_factor_controls() {
        let mut harness = Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                qr_login_ui(),
            );
        harness.run();
        harness.get_by_role_and_label(
            egui::accesskit::Role::Image,
            "One-time Telegram sign-in QR code",
        );

        harness
            .get_by_role_and_label(egui::accesskit::Role::Tab, "Use phone number")
            .click();
        harness.run();
        harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Phone number");

        harness.state_mut().model.auth = Some(AuthInfo::CodeSent);
        harness.run();
        harness.get_by_role_and_label(egui::accesskit::Role::PasswordInput, "Sign-in code");

        harness.state_mut().model.auth = Some(AuthInfo::PasswordRequired { hint: None });
        harness.run();
        harness.get_by_role_and_label(egui::accesskit::Role::PasswordInput, "Telegram password");
    }

    #[test]
    fn pasting_the_telegram_message_fills_in_the_sign_in_code() {
        let mut state = qr_login_ui();
        state.model.auth = Some(AuthInfo::CodeSent);
        let mut harness = Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run();
        harness
            .get_by_role_and_label(egui::accesskit::Role::PasswordInput, "Sign-in code")
            .click();
        harness.run();
        harness.event(egui::Event::Paste(
            "Login code: 52814. Do not give this code to anyone, even if they say they are from Telegram!"
                .into(),
        ));
        harness.run();
        assert_eq!(harness.state().model.login.code.0, "52814");
    }

    #[test]
    fn failed_first_qr_request_has_an_accessible_refresh_action() {
        let mut state = qr_login_ui();
        state.model.auth = Some(AuthInfo::LoggedOut);
        state.model.login.error = Some("Telegram is unavailable".into());
        let mut harness = Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run_steps(1);

        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Refresh code")
            .click();
        harness.run_steps(1);

        assert!(harness.state().actions.contains(&Action::RefreshQr));
    }

    #[test]
    fn encryption_dialog_controls_have_screen_reader_labels() {
        let mut state = logged_in_ui();
        state.model.dialog = Some(Dialog::EnableEncryption {
            drive: "drive-1".into(),
            password: crate::model::SecretText::default(),
            confirm: crate::model::SecretText::default(),
            hint: Default::default(),
            understood: false,
            error: None,
        });
        let mut harness = Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run();

        harness.get_by_role_and_label(
            egui::accesskit::Role::PasswordInput,
            "New encryption password",
        );
        harness.get_by_role_and_label(egui::accesskit::Role::PasswordInput, "Confirm password");
        harness.get_by_role_and_label(
            egui::accesskit::Role::CheckBox,
            "I understand that losing this password can make encrypted files unreadable.",
        );
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Enable encryption");
    }

    #[test]
    fn pending_restore_status_is_visible_and_accessible() {
        let mut state = logged_in_ui();
        state.model.dialog = Some(Dialog::Restore {
            drive: "drive-1".into(),
            name: "Archive".into(),
        });
        state.model.busy.insert(Busy::Restore("drive-1".into()));
        state.model.restore_uncertain.insert("drive-1".into());
        let mut harness = Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run();
        harness.get_by_role_and_label(
            egui::accesskit::Role::Status,
            "Restore result not confirmed",
        );
    }

    #[test]
    fn uncertain_restore_remains_visible_while_another_drive_restore_dialog_is_open() {
        let mut state = logged_in_ui();
        state.model.restore_uncertain.insert("drive-a".into());
        state.model.dialog = Some(Dialog::Restore {
            drive: "drive-b".into(),
            name: "Backup B".into(),
        });
        let mut harness = Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );

        harness.run();
        harness.get_by_role_and_label(
            egui::accesskit::Role::Status,
            "Restore result not confirmed",
        );
    }

    #[test]
    fn confirmation_and_drive_dialog_actions_have_accessible_names() {
        let mut harness = Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                logged_in_ui(),
            );

        let cases = [
            (
                Dialog::RemoveDrive {
                    drive: "drive-1".into(),
                    name: "Archive".into(),
                },
                egui::accesskit::Role::Button,
                "Remove drive",
            ),
            (
                Dialog::Unlock {
                    drive: "drive-1".into(),
                    password: crate::model::SecretText::default(),
                    error: None,
                },
                egui::accesskit::Role::PasswordInput,
                "Drive password",
            ),
            (
                Dialog::DisableEncryption {
                    drive: "drive-1".into(),
                },
                egui::accesskit::Role::Button,
                "Turn encryption off",
            ),
            (
                Dialog::ChangePassword {
                    drive: "drive-1".into(),
                    old: crate::model::SecretText::default(),
                    new: crate::model::SecretText::default(),
                    confirm: crate::model::SecretText::default(),
                    hint: Default::default(),
                    error: None,
                },
                egui::accesskit::Role::PasswordInput,
                "Current password",
            ),
            (
                Dialog::Restore {
                    drive: "drive-1".into(),
                    name: "Archive".into(),
                },
                egui::accesskit::Role::Button,
                "Restore backup",
            ),
            (
                Dialog::UnmountBeforeRestore {
                    drive: "drive-1".into(),
                    name: "Archive".into(),
                    error: None,
                },
                egui::accesskit::Role::Button,
                "Unmount drive",
            ),
            (
                Dialog::FolderMapping {
                    drive: "drive-1".into(),
                    folder: "/Archive".into(),
                    chat_id: None,
                    error: None,
                },
                egui::accesskit::Role::TextInput,
                "Folder to send to another channel",
            ),
            (Dialog::Logout, egui::accesskit::Role::Button, "Sign out"),
            (
                Dialog::StopAgent {
                    pending_files: 2,
                    pending_bytes: 512,
                },
                egui::accesskit::Role::Button,
                "Stop agent",
            ),
            (
                Dialog::CloseHint,
                egui::accesskit::Role::Button,
                "Hide window",
            ),
        ];

        for (dialog, role, name) in cases {
            harness.state_mut().model.dialog = Some(dialog);
            harness.run();
            harness.get_by_role_and_label(role, name);
        }
    }

    #[test]
    fn recovery_warns_before_a_half_is_destroyed_and_about_an_unconfirmed_key() {
        use telefs_ipc::protocol::RecoveryInfo;
        let info = RecoveryInfo {
            key: true,
            this_pc: true,
            both: true,
            unconfirmed: true,
        };
        let mut state = logged_in_ui();
        state.model.dialog = Some(Dialog::RemoveDrive {
            drive: "drive-1".into(),
            name: "TeleFS".into(),
        });
        state.model.recovery_offer = Some(("drive-1".into(), info));
        let mut harness = Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    for action in render(ui, &mut state.model, &mut state.cache) {
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run();
        // a banner's heading is also its visible text: ask for the announced one
        harness.get_by_role_and_label(
            egui::accesskit::Role::Status,
            "This PC holds half of the password recovery",
        );

        harness.state_mut().model.dialog = Some(Dialog::Recovery {
            drive: "drive-1".into(),
            info: Some(info),
            password: Default::default(),
            ask_both: false,
            error: None,
        });
        harness.run();
        harness.get_by_role_and_label(
            egui::accesskit::Role::Status,
            "The recovery key was never confirmed as written down",
        );
    }

    #[test]
    fn password_recovery_dialogs_name_their_controls_and_warn_at_the_choice() {
        use egui::accesskit::Role;
        let info = telefs_ipc::protocol::RecoveryInfo {
            key: true,
            this_pc: true,
            both: false,
            unconfirmed: false,
        };
        let mut state = logged_in_ui();
        state.model.dialog = Some(Dialog::Recovery {
            drive: "drive-1".into(),
            info: Some(info),
            password: Default::default(),
            ask_both: true,
            error: None,
        });
        let mut harness = Harness::builder()
            .with_size(vec2(860.0, 900.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run();
        harness.get_by_role_and_label(Role::PasswordInput, "Current password");
        harness.get_by_role_and_label(Role::Button, "Replace recovery key");
        harness.get_by_role_and_label(Role::Button, "Remove recovery key");
        harness.get_by_role_and_label(Role::Switch, "This PC can set a new password");
        harness.get_by_role_and_label(Role::Switch, "Require the key and this PC together");
        harness.get_by_role_and_label(Role::Button, "Require both");

        harness.state_mut().model.dialog = Some(Dialog::RecoveryKey {
            drive: "drive-1".into(),
            key: telefs_ipc::protocol::Secret::new("AAAA-BBBB"),
            written: false,
        });
        harness.run();
        harness.get_by_role_and_label(Role::Button, "Copy");
        harness.get_by_role_and_label(Role::CheckBox, "I wrote it down");

        harness.state_mut().model.dialog = Some(Dialog::Unlock {
            drive: "drive-1".into(),
            password: Default::default(),
            error: None,
        });
        harness.state_mut().model.recovery_offer = Some(("drive-1".into(), info));
        harness.run();
        harness.get_by_role_and_label(Role::Link, "Forgot the password?");

        harness.state_mut().model.dialog = Some(Dialog::Recover {
            drive: "drive-1".into(),
            info,
            key: Default::default(),
            new: Default::default(),
            confirm: Default::default(),
            error: None,
        });
        harness.run();
        harness.get_by_role_and_label(Role::TextInput, "Recovery key");
        harness.get_by_role_and_label(Role::PasswordInput, "New password");
        harness.get_by_role_and_label(Role::Button, "Set a new password");
    }

    #[test]
    fn sync_screen_exposes_accessible_import_schedule_and_folder_route_actions() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.drives.push(DriveInfo {
            id: "d1".into(),
            name: "Archive".into(),
            state: DriveState::Stopped,
            options: DriveOptions {
                mount_point: "X:".into(),
                label: "TeleFS".into(),
                cache_limit: 1_000_000_000,
                read_cache: true,
                cache_unlimited: false,
                cache_retention: Default::default(),
                cache_dir: None,
                auto_mount: false,
                size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
                preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
                write_buffer_mb: None,
                remember_password: false,
            },
            encrypted: false,
            snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
            snapshot_daily_at: None,
            last_snapshot_at_ms: None,
            mounted_at: None,
            last_error: None,
            partly_unmounted: false,
            lost: Default::default(),
            sync_setting_damaged: false,
            password_hint: None,
            password_removed: false,
        });
        state.model.available_chats = vec![
            ChatInfo {
                id: -1001,
                title: "Archive channel".into(),
                kind: ChatKind::Channel,
            },
            ChatInfo {
                id: -1003,
                title: "Project group".into(),
                kind: ChatKind::Group,
            },
        ];
        state.model.selected_import_chats.insert(-1001);
        state.model.imported_chats = vec![ImportedChatInfo {
            id: -1002,
            title: "Imported notes".into(),
            kind: ChatKind::Group,
            options: Default::default(),
        }];
        state.model.chat_documents.insert(
            -1002,
            vec![ChatDocumentInfo {
                message_id: 9,
                name: "notes.txt".into(),
                size: 12,
            }],
        );
        state.model.folder_channels.insert(
            "d1".into(),
            vec![FolderChannelInfo {
                folder: "/Archive".into(),
                chat_id: -1001,
                channel_id: 42,
                remote_file_count: 3,
                sync_state: FolderSyncState::Synced,
            }],
        );

        let mut harness = Harness::builder()
            .with_size(vec2(1_080.0, 1_600.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run();

        harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Filter conversations");
        harness.get_by_role_and_label(
            egui::accesskit::Role::ComboBox,
            "Automatic backup frequency",
        );
        harness.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Project group (Group)");
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "List remote files");
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Remove from this PC");
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Import selected chats");
        harness.get_by_role_and_label(
            egui::accesskit::Role::Label,
            "Folder /Archive · Channel Archive channel · 3 files · Synced",
        );

        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Add folder destination")
            .click();
        harness.run();
        assert!(
            matches!(
                &harness.state().model.dialog,
                Some(Dialog::FolderMapping {
                    drive,
                    folder,
                    chat_id: None,
                    ..
                }) if drive == "d1" && folder == "/Archive-2"
            ),
            "folder route dialog: {:?}",
            harness.state().model.dialog
        );
    }

    #[test]
    fn a_mounted_drive_can_be_synced_and_says_where_it_stands() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        state.model.sync.insert(
            "a".into(),
            SyncStatus {
                drive: "a".into(),
                on: false,
                remote_check_succeeded: false,
                pending: 0,
                waiting: 0,
                conflicts: 0,
                devices: Vec::new(),
            },
        );
        let mut harness = harness_for(state, vec2(1_080.0, 1_600.0));
        harness
            .get_by_label("Keep this drive in step with my other PCs")
            .click();
        harness.run_steps(4);
        assert!(
            harness
                .state()
                .actions
                .iter()
                .any(|action| matches!(action, Action::SetDriveSync { enabled: true, .. }))
        );

        let status = harness.state_mut().model.sync.get_mut("a").unwrap();
        status.on = true;
        status.remote_check_succeeded = true;
        harness.run_steps(4);
        harness.get_by_label("Up to date");

        let status = harness.state_mut().model.sync.get_mut("a").unwrap();
        (status.pending, status.conflicts) = (3, 2);
        harness.run_steps(4);
        harness.get_by_label("Changes still to send: 3");
        harness.get_by_label("Conflicting copies to review: 2");
    }

    #[test]
    fn a_partly_unmounted_drive_says_what_stopped_and_offers_to_unmount_again() {
        for (lang, title, unmount, mount) in [
            (
                crate::i18n::Lang::EnUs,
                "Partly unmounted",
                "Unmount",
                "Mount",
            ),
            (
                crate::i18n::Lang::PtBr,
                "Parcialmente desmontado",
                "Desmontar",
                "Montar",
            ),
        ] {
            for page in [Page::Drives, Page::Backup] {
                let mut state = logged_in_ui();
                state.model.page = page;
                state.model.prefs.lang = Some(lang);
                let mut drive = sample_drive("a", DriveState::Error);
                drive.partly_unmounted = true;
                state.model.drives = vec![drive];
                let mut harness = harness_for(state, vec2(1_080.0, 1_600.0));
                // the banner names it on the card and again for screen readers
                assert!(harness.query_all_by_label_contains(title).next().is_some());
                if page != Page::Drives {
                    continue;
                }
                assert!(
                    harness
                        .query_by_role_and_label(egui::accesskit::Role::Button, mount)
                        .is_none()
                );
                harness
                    .get_by_role_and_label(egui::accesskit::Role::Button, unmount)
                    .click();
                harness.run_steps(4);
                assert!(
                    harness
                        .state()
                        .actions
                        .iter()
                        .any(|action| matches!(action, Action::Unmount(id) if id == "a"))
                );
            }
        }
    }

    #[test]
    fn a_folder_route_of_a_partly_unmounted_drive_says_stopped_in_either_language() {
        for (lang, state_word) in [
            (crate::i18n::Lang::EnUs, "3 files · Stopped"),
            (crate::i18n::Lang::PtBr, "3 arquivos · Parado"),
        ] {
            let mut state = logged_in_ui();
            state.model.page = Page::Backup;
            state.model.prefs.lang = Some(lang);
            let mut drive = sample_drive("a", DriveState::Error);
            drive.partly_unmounted = true;
            state.model.drives = vec![drive];
            state.model.folder_channels.insert(
                "a".into(),
                vec![FolderChannelInfo {
                    folder: "/Archive".into(),
                    chat_id: -1001,
                    channel_id: 42,
                    remote_file_count: 3,
                    sync_state: FolderSyncState::Synced,
                }],
            );
            let harness = harness_for(state, vec2(1_080.0, 1_600.0));
            harness.get_by_label_contains(state_word);
        }
    }

    #[test]
    fn a_folder_route_of_an_unmounted_drive_does_not_say_syncing() {
        for (lang, state_word) in [
            (crate::i18n::Lang::EnUs, "3 files · Stopped"),
            (crate::i18n::Lang::PtBr, "3 arquivos · Parado"),
        ] {
            let mut state = logged_in_ui();
            state.model.page = Page::Backup;
            state.model.prefs.lang = Some(lang);
            state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
            state.model.folder_channels.insert(
                "a".into(),
                vec![FolderChannelInfo {
                    folder: "/Archive".into(),
                    chat_id: -1001,
                    channel_id: 42,
                    remote_file_count: 3,
                    // what the agent answers for a drive it is not running
                    sync_state: FolderSyncState::Syncing,
                }],
            );
            let harness = harness_for(state, vec2(1_080.0, 1_600.0));
            harness.get_by_label_contains(state_word);
        }
    }

    #[test]
    fn the_uploads_are_through_message_of_a_partly_unmounted_drive_is_translated() {
        let text = "Everything is uploaded. Unmount this drive again to finish.";
        assert_eq!(
            crate::i18n::tr_in(crate::i18n::Lang::PtBr, text),
            "Tudo foi enviado. Desmonte este drive novamente para concluir."
        );
    }

    #[test]
    fn a_sync_just_turned_on_says_it_is_checking_in_either_language() {
        for (lang, expected, up_to_date) in [
            (
                crate::i18n::Lang::EnUs,
                "Checking for changes from other PCs…",
                "Up to date",
            ),
            (
                crate::i18n::Lang::PtBr,
                "Verificando alterações de outros PCs…",
                "Em dia",
            ),
        ] {
            let mut state = logged_in_ui();
            state.model.page = Page::Backup;
            state.model.prefs.lang = Some(lang);
            state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
            state.model.sync.insert(
                "a".into(),
                SyncStatus {
                    drive: "a".into(),
                    on: true,
                    remote_check_succeeded: false,
                    pending: 0,
                    waiting: 0,
                    conflicts: 0,
                    devices: Vec::new(),
                },
            );
            state.model.sync_unchecked.insert("a".into());
            let harness = harness_for(state, vec2(1_080.0, 1_600.0));
            harness.get_by_label(expected);
            assert!(harness.query_by_label(up_to_date).is_none());
            assert!(
                harness
                    .query_all_by_label_contains("Could not check")
                    .next()
                    .is_none()
            );
        }
    }

    #[test]
    fn the_daily_time_follows_a_time_saved_elsewhere() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        state.model.drives[0].snapshot_daily_at = Some(9 * 60);
        let mut harness = harness_for(state, vec2(1_080.0, 1_600.0));
        harness.state_mut().model.drives[0].snapshot_daily_at = Some(3 * 60);
        harness.run_steps(4);
        assert!(harness.query_by_label("Apply time").is_none());
        let hour = harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Hour");
        assert_eq!(hour.accesskit_node().value().as_deref(), Some("3"));
    }

    #[test]
    fn a_drive_card_on_uploads_is_one_row_and_shows_trouble_only_when_there_is_some() {
        let show = |info: TransferInfo| {
            let mut state = logged_in_ui();
            state.model.page = Page::Uploads;
            state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
            state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
            state.model.transfers.insert("a".into(), info);
            harness_for(state, vec2(1_080.0, 3_000.0))
        };
        let quiet = show(TransferInfo {
            queued: 2,
            pending_bytes: 512,
            ..Default::default()
        });
        assert!(quiet.query_all_by_label("2 pending").next().is_some());
        quiet.get_by_label("Written to SSD");
        for gone in [
            "Disk writes",
            "Retry count",
            "Waiting for an upload slot",
            "Check recovered files",
        ] {
            assert!(quiet.query_by_label(gone).is_none(), "still shown: {gone}");
        }
        let trouble = show(TransferInfo {
            failed: 1,
            unverified: 2,
            ..Default::default()
        });
        trouble.get_by_label("Check recovered files");
    }

    #[test]
    fn the_read_cache_is_told_apart_from_ram_and_numbers_keep_their_unit() {
        let mut state = logged_in_ui();
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.env.free_letters = vec!['D'];
        state.model.dialog = Some(Dialog::AddDrive(crate::forms::AddDriveForm::new(&['D'])));
        let harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.get_by_label("Not the RAM used to copy files to the drive.");
        harness.get_by_role_and_label(
            egui::accesskit::Role::TextInput,
            "Cache for opening files (on disk)",
        );
        assert!(harness.query_all_by_label("GB").next().is_some());
        assert!(
            harness
                .query_all_by_role(egui::accesskit::Role::SpinButton)
                .next()
                .is_none(),
            "a number that drags"
        );
    }

    #[test]
    fn the_backup_screen_has_no_grey_lines() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
        let harness = harness_for(state, vec2(1_080.0, 1_600.0));
        for gone in [
            "The last backup time is not available yet.",
            "Mount the drive before making a backup.",
        ] {
            assert!(
                harness.query_by_label(gone).is_none(),
                "still shown: {gone}"
            );
        }
    }

    #[test]
    fn a_failed_remote_history_check_is_not_shown_as_up_to_date_in_either_language() {
        for (lang, expected) in [
            (
                crate::i18n::Lang::EnUs,
                "Could not check changes from other PCs",
            ),
            (
                crate::i18n::Lang::PtBr,
                "Não foi possível verificar alterações de outros PCs",
            ),
        ] {
            let mut state = logged_in_ui();
            state.model.page = Page::Backup;
            state.model.prefs.lang = Some(lang);
            state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
            let status: SyncStatus = serde_json::from_value(serde_json::json!({
                "drive": "a",
                "on": true,
                "pending": 0,
                "conflicts": 0,
                "devices": [],
                "remote_check_succeeded": false
            }))
            .unwrap();
            state.model.sync.insert("a".into(), status);

            let mut harness = harness_for(state, vec2(1_080.0, 1_600.0));
            harness.run_steps(4);
            harness.get_by_label(expected);
        }
    }

    #[test]
    fn a_synced_drive_with_a_file_to_upload_is_not_up_to_date_in_either_language() {
        for (lang, expected, up_to_date) in [
            (
                crate::i18n::Lang::EnUs,
                "Files waiting to upload: 2",
                "Up to date",
            ),
            (
                crate::i18n::Lang::PtBr,
                "Arquivos aguardando envio: 2",
                "Em dia",
            ),
        ] {
            let mut state = logged_in_ui();
            state.model.page = Page::Backup;
            state.model.prefs.lang = Some(lang);
            state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
            state.model.sync.insert(
                "a".into(),
                SyncStatus {
                    drive: "a".into(),
                    on: true,
                    remote_check_succeeded: true,
                    pending: 0,
                    waiting: 2,
                    conflicts: 0,
                    devices: Vec::new(),
                },
            );
            let harness = harness_for(state, vec2(1_080.0, 1_600.0));
            harness.get_by_label(expected);
            assert!(harness.query_by_label(up_to_date).is_none());
        }
    }

    #[test]
    fn removing_a_synced_pc_asks_first() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        state.model.sync.insert(
            "a".into(),
            SyncStatus {
                drive: "a".into(),
                on: true,
                remote_check_succeeded: true,
                pending: 0,
                waiting: 0,
                conflicts: 0,
                devices: vec!["Laptop 1a2b".into()],
            },
        );
        let mut harness = harness_for(state, vec2(1_080.0, 1_600.0));
        let removed = |actions: &[Action]| {
            actions.iter().any(|action| {
                matches!(action, Action::ForgetSyncDevice { device, .. } if device == "Laptop 1a2b")
            })
        };
        harness.get_by_label("Remove Laptop 1a2b").click();
        harness.run_steps(4);
        assert!(!removed(&harness.state().actions), "one click only asks");

        harness.get_by_label("Remove Laptop 1a2b for good").click();
        harness.run_steps(4);

        assert!(removed(&harness.state().actions));
    }

    #[test]
    fn the_portuguese_pc_removal_confirmation_names_the_pc() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.prefs.lang = Some(crate::i18n::Lang::PtBr);
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        state.model.sync.insert(
            "a".into(),
            SyncStatus {
                drive: "a".into(),
                on: true,
                remote_check_succeeded: true,
                pending: 0,
                waiting: 0,
                conflicts: 0,
                devices: vec!["Laptop 1a2b".into()],
            },
        );
        let mut harness = harness_for(state, vec2(1_080.0, 1_600.0));
        harness.get_by_label("Remover Laptop 1a2b").click();
        harness.run_steps(4);
        harness.get_by_label("Remover Laptop 1a2b de vez");
    }

    #[test]
    fn a_daily_sync_time_can_be_chosen_instead_of_the_interval() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
        let mut harness = harness_for(state, vec2(1_080.0, 1_600.0));
        harness.get_by_label("Once a day at a set time").click();
        harness.run_steps(4);
        assert!(harness.state().actions.iter().any(|action| matches!(
            action,
            Action::SetSnapshotInterval {
                daily_at: Some(180),
                ..
            }
        )));
    }

    #[test]
    fn snapshot_card_uses_plain_words_and_friendly_backup_choices() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state
            .model
            .drives
            .push(sample_drive("d1", DriveState::Stopped));
        let mut harness = harness_for(state, vec2(1_080.0, 1_000.0));

        assert_eq!(
            harness
                .query_all_by_label("Automatic file list backup")
                .count(),
            1
        );
        assert_eq!(
            harness
                .query_all_by_label("The last backup time is not available yet.")
                .count(),
            0
        );
        // the daily default reads as one day
        assert!(harness.query_all_by_value("1").count() > 0);
        assert_eq!(harness.query_all_by_value("24").count(), 0);
        harness
            .get_by_role_and_label(
                egui::accesskit::Role::ComboBox,
                "Automatic backup frequency",
            )
            .click();
        harness.run_steps(2);
        assert_eq!(harness.query_all_by_label("Days").count(), 1);
        assert_eq!(harness.query_all_by_label_contains("inute").count(), 0);
        harness.key_press(egui::Key::Escape);
        harness.run();
        harness.state_mut().model.prefs.lang = Some(Lang::PtBr);
        harness.run_steps(4);
        assert_eq!(
            harness
                .query_all_by_label("Backup automático da lista de arquivos")
                .count(),
            1
        );
        harness
            .get_by_role_and_label(
                egui::accesskit::Role::ComboBox,
                "Frequência do backup automático",
            )
            .click();
        harness.run_steps(2);
        assert_eq!(harness.query_all_by_label("Dias").count(), 1);
    }

    #[test]
    fn choosing_another_backup_unit_converts_the_number_and_keeps_the_duration() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.prefs.lang = Some(Lang::EnUs);
        state
            .model
            .drives
            .push(sample_drive("d1", DriveState::Stopped));
        let mut harness = harness_for(state, vec2(1_080.0, 1_000.0));
        for (unit, shown) in [("Hours", "24"), ("Weeks", "0.14"), ("Days", "1")] {
            harness
                .get_by_role_and_label(
                    egui::accesskit::Role::ComboBox,
                    "Automatic backup frequency",
                )
                .click();
            harness.run_steps(2);
            harness.get_by_label(unit).click();
            harness.run_steps(4);
            let field = harness.get_by_role_and_label(
                egui::accesskit::Role::TextInput,
                "Automatic backup frequency",
            );
            assert_eq!(
                field.accesskit_node().value().as_deref(),
                Some(shown),
                "{unit}"
            );
        }
        assert!(
            !harness
                .state()
                .actions
                .iter()
                .any(|action| matches!(action, Action::SetSnapshotInterval { .. })),
            "choosing a unit must not change the backup frequency"
        );
    }

    #[test]
    fn snapshot_card_shows_the_latest_backup_time_and_status() {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        let mut drive = sample_drive("d1", DriveState::Stopped);
        drive.last_snapshot_at_ms = Some(now_ms);
        state.model.drives.push(drive);
        let harness = harness_for(state, vec2(1_080.0, 1_000.0));

        assert_eq!(
            harness
                .query_all_by_label("Last backup: Just now · saved to Telegram")
                .count(),
            1
        );
    }

    #[test]
    fn restore_from_a_mounted_drive_offers_the_unmount_step() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state
            .model
            .drives
            .push(sample_drive("d1", DriveState::Mounted));
        let mut harness = harness_for(state, vec2(1_080.0, 1_000.0));
        assert!(
            !harness
                .get_by_role_and_label(egui::accesskit::Role::Button, "Restore last backup")
                .accesskit_node()
                .is_disabled(),
            "restore should open the unmount-first guidance while mounted"
        );
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Restore last backup")
            .click();
        harness.run_steps(4);
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Unmount drive");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Unmount drive")
            .click();
        harness.run_steps(2);
        assert!(
            harness
                .state()
                .actions
                .iter()
                .any(|action| { matches!(action, Action::ConfirmUnmountForRestore) })
        );
    }

    #[test]
    fn a_damaged_sync_setting_keeps_a_switch_that_turns_sync_off() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.drives.push(DriveInfo {
            id: "d1".into(),
            name: "Archive".into(),
            state: DriveState::Stopped,
            options: DriveOptions {
                mount_point: "X:".into(),
                label: "TeleFS".into(),
                cache_limit: 1_000_000_000,
                read_cache: true,
                cache_unlimited: false,
                cache_retention: Default::default(),
                cache_dir: None,
                auto_mount: false,
                size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
                preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
                write_buffer_mb: None,
                remember_password: false,
            },
            encrypted: false,
            snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
            snapshot_daily_at: None,
            last_snapshot_at_ms: None,
            mounted_at: None,
            last_error: None,
            partly_unmounted: false,
            lost: Default::default(),
            sync_setting_damaged: true,
            password_hint: None,
            password_removed: false,
        });
        let mut harness = Harness::builder()
            .with_size(vec2(1_080.0, 1_600.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    state.actions.extend(actions);
                },
                state,
            );
        harness.run_steps(4);
        harness
            .get_by_label("Keep this drive in step with my other PCs")
            .click();
        harness.run_steps(4);
        assert!(
            harness
                .state()
                .actions
                .iter()
                .any(|action| { matches!(action, Action::SetDriveSync { enabled: false, .. }) })
        );
    }

    #[test]
    fn the_snapshot_interval_choice_sends_one_friendly_value() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.drives.push(DriveInfo {
            id: "d1".into(),
            name: "Archive".into(),
            state: DriveState::Stopped,
            options: DriveOptions {
                mount_point: "X:".into(),
                label: "TeleFS".into(),
                cache_limit: 1_000_000_000,
                read_cache: true,
                cache_unlimited: false,
                cache_retention: Default::default(),
                cache_dir: None,
                auto_mount: false,
                size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
                preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
                write_buffer_mb: None,
                remember_password: false,
            },
            encrypted: false,
            snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
            snapshot_daily_at: None,
            last_snapshot_at_ms: None,
            mounted_at: None,
            last_error: None,
            partly_unmounted: false,
            lost: Default::default(),
            sync_setting_damaged: false,
            password_hint: None,
            password_removed: false,
        });
        let mut harness = Harness::builder()
            .with_size(vec2(1_080.0, 1_600.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run();

        let field = harness.get_by_role_and_label(
            egui::accesskit::Role::TextInput,
            "Automatic backup frequency",
        );
        field.click();
        harness.run_steps(2);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness
            .get_by_role_and_label(
                egui::accesskit::Role::TextInput,
                "Automatic backup frequency",
            )
            .type_text("2");
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(2);
        let sent: Vec<_> = harness
            .state()
            .actions
            .iter()
            .filter_map(|action| match action {
                Action::SetSnapshotInterval { interval_secs, .. } => Some(*interval_secs),
                _ => None,
            })
            .collect();
        assert_eq!(
            sent,
            vec![48 * 3_600],
            "exactly one request with the typed value"
        );
        assert!(
            harness
                .state()
                .model
                .is_busy(&Busy::SnapshotInterval("d1".into()))
        );
    }

    #[test]
    fn conversation_picker_search_and_bulk_import_are_accessible() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.available_chats = vec![
            ChatInfo {
                id: -1001,
                title: "Archive channel".into(),
                kind: ChatKind::Channel,
            },
            ChatInfo {
                id: -1003,
                title: "Project group".into(),
                kind: ChatKind::Group,
            },
        ];
        let mut harness = Harness::builder()
            .with_size(vec2(1_080.0, 1_100.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run();

        harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Filter conversations");
        harness.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Project group (Group)");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Select visible")
            .click();
        harness.run();
        assert!(harness.state().model.selected_import_chats.contains(&-1003));

        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Clear selection")
            .click();
        harness.run();
        assert!(harness.state().model.selected_import_chats.is_empty());

        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Select visible")
            .click();
        harness.run();
        assert!(harness.state().model.selected_import_chats.contains(&-1003));

        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Import selected chats")
            .click();
        harness.run();
        assert!(
            harness
                .state()
                .actions
                .contains(&Action::ImportSelectedChats)
        );
    }

    /// The chat list showed about two rows and the first one sat half under the button bar.
    #[test]
    fn the_chat_import_list_shows_about_five_rows_clear_of_the_buttons() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.available_chats = (0..10)
            .map(|i| ChatInfo {
                id: -1000 - i,
                title: format!("Chat number {i}"),
                kind: ChatKind::Channel,
            })
            .collect();
        let harness = harness_for(state, vec2(860.0, 560.0));
        let buttons = harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Select visible")
            .rect();
        let import = harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Import selected chats")
            .rect();
        let visible: Vec<_> = harness
            .query_all_by_role(egui::accesskit::Role::CheckBox)
            .map(|row| row.rect())
            .filter(|r| r.top() >= buttons.bottom() && r.bottom() <= import.top())
            .collect();
        assert!(
            visible.len() >= 5,
            "only {} rows fit between the buttons: {visible:?}",
            visible.len()
        );
    }

    /// Each sidebar page keeps its own scroll position.
    #[test]
    fn every_page_keeps_its_own_scroll_position() {
        const SETTINGS: &str = "Appearance";
        const BACKUP: &str = "Conversation imports";
        fn top(h: &Harness<'static, TestUi>, label: &str) -> f32 {
            h.get_by_label(label).rect().top()
        }
        fn scroll(h: &mut Harness<'static, TestUi>, dy: f32) {
            h.hover_at(egui::pos2(600.0, 300.0));
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -dy),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            });
            h.run_steps(5);
        }
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        let mut harness = harness_for(state, vec2(860.0, 420.0));
        let settings_top = top(&harness, SETTINGS);
        // where Backup sits before anything has scrolled
        harness.state_mut().model.page = Page::Backup;
        harness.run_steps(5);
        let backup_top = top(&harness, BACKUP);
        harness.state_mut().model.page = Page::Settings;
        harness.run_steps(5);

        scroll(&mut harness, 150.0);
        let settings_scrolled = top(&harness, SETTINGS);
        assert!(
            settings_scrolled < settings_top - 50.0,
            "Settings did not scroll"
        );

        harness.state_mut().model.page = Page::Backup;
        harness.run_steps(5);
        let opened = top(&harness, BACKUP);
        assert!(
            (opened - backup_top).abs() < 2.0,
            "Backup opened scrolled: {opened} vs {backup_top}"
        );
        scroll(&mut harness, 60.0);

        harness.state_mut().model.page = Page::Settings;
        harness.run_steps(5);
        assert!(
            (top(&harness, SETTINGS) - settings_scrolled).abs() < 2.0,
            "Settings lost its scroll position"
        );
    }

    /// Dialogs size to their content: nothing is clipped while the window is tall enough.
    #[test]
    fn the_encryption_dialog_shows_its_fields_and_button_inside_the_frame() {
        let mut state = logged_in_ui();
        state.model.dialog = Some(Dialog::EnableEncryption {
            drive: "drive-1".into(),
            password: crate::model::SecretText::default(),
            confirm: crate::model::SecretText::default(),
            hint: Default::default(),
            understood: false,
            error: None,
        });
        let harness = harness_for(state, vec2(1_080.0, 760.0));
        let close = harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Close dialog")
            .rect();
        let mut frames = Vec::new();
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::epaint::Shape::Rect(r)
                    if r.corner_radius == egui::CornerRadius::same(theme::CARD_RADIUS) =>
                {
                    out.push(r.rect)
                }
                _ => {}
            }
        }
        for clipped in &harness.output().shapes {
            walk(&clipped.shape, &mut frames);
        }
        let frame = frames
            .into_iter()
            .filter(|r| r.width() >= 460.0 && r.contains(close.center()))
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .expect("dialog frame");
        for (role, label) in [
            (
                egui::accesskit::Role::PasswordInput,
                "New encryption password",
            ),
            (egui::accesskit::Role::PasswordInput, "Confirm password"),
            (egui::accesskit::Role::Button, "Enable encryption"),
        ] {
            let rect = harness.get_by_role_and_label(role, label).rect();
            assert!(
                frame.contains_rect(rect),
                "{label} is clipped: {rect:?} outside the dialog {frame:?}"
            );
        }
    }

    #[test]
    fn the_import_period_row_says_from_when_in_both_languages() {
        for (lang, labels) in [
            (
                Lang::EnUs,
                ["From:", "Always", "Last 30 days", "Last year", "A date"],
            ),
            (
                Lang::PtBr,
                [
                    "A partir de:",
                    "Sempre",
                    "Últimos 30 dias",
                    "Último ano",
                    "Uma data",
                ],
            ),
        ] {
            let mut state = logged_in_ui();
            state.model.page = Page::Backup;
            state.model.prefs.lang = Some(lang);
            state.model.available_chats = vec![ChatInfo {
                id: -1001,
                title: "Archive channel".into(),
                kind: ChatKind::Channel,
            }];
            let mut harness = Harness::builder()
                .with_size(vec2(1_080.0, 1_600.0))
                .with_context_setup(|ctx| {
                    crate::fonts::install(ctx);
                })
                .build_ui_state(
                    |ui, state: &mut TestUi| {
                        render(ui, &mut state.model, &mut state.cache);
                    },
                    state,
                );
            harness.run();
            for label in labels {
                harness.get_by_label(label);
            }
        }
    }

    #[test]
    fn conversation_list_error_has_an_accessible_retry_action() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.available_chats_error = Some("Connection timed out.".into());
        let mut harness = Harness::builder()
            .with_size(vec2(1_080.0, 1_100.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run();

        harness.get_by_label("Connection timed out.");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Retry conversation list")
            .click();
        harness.run();
        assert!(harness.state().actions.contains(&Action::RefreshSyncData));
        assert!(harness.state().model.is_busy(&Busy::AvailableChats));
    }

    #[test]
    fn a_failed_file_listing_is_explained_under_the_imported_chat() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.imported_chats = vec![ImportedChatInfo {
            id: -1001,
            title: "Archive channel".into(),
            kind: ChatKind::Channel,
            options: Default::default(),
        }];
        state.model.chat_documents_error.insert(
            -1001,
            "Telegram is limiting requests right now. Try again in a few minutes.".into(),
        );
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.run();

        harness
            .get_by_label("Telegram is limiting requests right now. Try again in a few minutes.");
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "List remote files");
    }

    #[test]
    fn a_long_listing_says_it_shows_the_newest_files_and_only_lays_out_the_visible_rows() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.imported_chats = vec![ImportedChatInfo {
            id: -1001,
            title: "Archive channel".into(),
            kind: ChatKind::Channel,
            options: Default::default(),
        }];
        state.model.chat_documents.insert(
            -1001,
            (0..2000)
                .map(|index| ChatDocumentInfo {
                    message_id: 2000 - index,
                    name: format!("file-{index:04}.bin"),
                    size: 1,
                })
                .collect(),
        );
        state.model.chat_documents_truncated.insert(-1001);
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.run();

        harness.get_by_label("Showing the 2000 most recent files.");
        harness.get_by_label("file-0000.bin");
        assert!(
            harness.query_by_label("file-1999.bin").is_none(),
            "rows far out of view must not be laid out"
        );
    }

    fn harness_for(state: TestUi, size: egui::Vec2) -> Harness<'static, TestUi> {
        let mut harness = Harness::builder()
            .with_size(size)
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    let actions = render(ui, &mut state.model, &mut state.cache);
                    for action in actions {
                        state.actions.push(action.clone());
                        state.model.act(action);
                    }
                },
                state,
            );
        harness.run_steps(10);
        harness
    }

    #[test]
    fn mouse_side_buttons_go_back_and_forward() {
        let mut state = logged_in_ui();
        state.model.act(Action::Navigate(Page::Settings));
        let mut harness = harness_for(state, vec2(1_080.0, 800.0));
        for (button, page) in [
            (egui::PointerButton::Extra1, Page::Drives),
            (egui::PointerButton::Extra2, Page::Settings),
        ] {
            for pressed in [true, false] {
                harness.event(egui::Event::PointerButton {
                    pos: egui::pos2(500.0, 400.0),
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            harness.run_steps(4);
            assert_eq!(harness.state().model.page, page, "{button:?}");
        }
    }

    #[test]
    fn the_drive_card_says_its_total_counts_everything_ever_sent() {
        for (lang, label) in [
            (crate::i18n::Lang::EnUs, "Sent since the start"),
            (crate::i18n::Lang::PtBr, "Enviado desde o in\u{ed}cio"),
        ] {
            let mut state = logged_in_ui();
            state.model.prefs.lang = Some(lang);
            state.model.page = Page::Uploads;
            state.model.drives = vec![sample_drive("d1", DriveState::Mounted)];
            let harness = harness_for(state, vec2(1_280.0, 2_000.0));
            harness.get_by_label(label);
        }
        crate::i18n::set_lang(crate::i18n::Lang::EnUs);
    }

    #[test]
    fn the_log_stops_updating_while_the_person_reads_older_lines() {
        let mut state = logged_in_ui();
        state.model.page = Page::About;
        state.model.logs = (0..300).map(|line| format!("line {line}")).collect();
        let mut harness = harness_for(state, vec2(1_280.0, 1_400.0));
        let polls = |harness: &mut Harness<'static, TestUi>, after: u64| {
            let later = std::time::Instant::now() + std::time::Duration::from_secs(after);
            let model = &mut harness.state_mut().model;
            model.take_requests();
            model.tick(later, 1_800_000_000);
            model.take_requests().iter().any(|(_, body)| {
                matches!(body, telefs_ipc::protocol::RequestBody::Diagnostics { .. })
            })
        };
        assert!(polls(&mut harness, 10), "at the newest line it updates");

        let log = harness
            .get_by_role_and_label(egui::accesskit::Role::Group, "Agent log lines")
            .rect();
        harness.hover_at(log.center());
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 600.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run_steps(10);
        // the first poll was answered
        harness
            .state_mut()
            .model
            .handle(crate::backend::Incoming::Connected);
        assert!(!polls(&mut harness, 20), "scrolled up: the lines stay put");
    }

    /// The log page with 300 lines, and whether the model asks for the log `after` seconds on.
    fn log_page() -> Harness<'static, TestUi> {
        let mut state = logged_in_ui();
        state.model.page = Page::About;
        state.model.logs = (0..300).map(|line| format!("line {line}")).collect();
        harness_for(state, vec2(1_280.0, 1_400.0))
    }

    fn asks_for_the_log(harness: &mut Harness<'static, TestUi>, after: u64) -> bool {
        let later = std::time::Instant::now() + std::time::Duration::from_secs(after);
        let model = &mut harness.state_mut().model;
        model.handle(crate::backend::Incoming::Connected);
        model.take_requests();
        model.tick(later, 1_800_000_000);
        model
            .take_requests()
            .iter()
            .any(|(_, body)| matches!(body, telefs_ipc::protocol::RequestBody::Diagnostics { .. }))
    }

    #[test]
    fn a_click_on_a_log_line_selects_nothing_and_holds_nothing() {
        let mut harness = log_page();
        harness.get_by_label("line 299").click();
        harness.run_steps(5);
        assert!(asks_for_the_log(&mut harness, 10));
    }

    #[test]
    fn a_log_cleared_while_scrolled_up_follows_the_new_lines() {
        let mut harness = log_page();
        let log = harness
            .get_by_role_and_label(egui::accesskit::Role::Group, "Agent log lines")
            .rect();
        harness.hover_at(log.center());
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 600.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run_steps(10);
        harness.get_by_label("Clear logs").click();
        harness.run_steps(5);
        for count in [1, 300] {
            harness.state_mut().model.logs = (0..count).map(|n| format!("new {n}")).collect();
            harness.run_steps(5);
        }
        assert!(asks_for_the_log(&mut harness, 10));
    }

    fn sample_drive(id: &str, state: DriveState) -> DriveInfo {
        DriveInfo {
            id: id.into(),
            name: format!("Drive {id}"),
            state,
            options: DriveOptions {
                mount_point: "X:".into(),
                label: "TeleFS".into(),
                cache_limit: 10_000_000_000,
                read_cache: true,
                cache_unlimited: false,
                cache_retention: Default::default(),
                cache_dir: None,
                auto_mount: true,
                size_bytes: telefs_ipc::protocol::DEFAULT_DRIVE_SIZE_BYTES,
                preview_limit: telefs_ipc::protocol::DEFAULT_PREVIEW_BYTES,
                write_buffer_mb: None,
                remember_password: false,
            },
            encrypted: false,
            snapshot_interval_secs: DEFAULT_SNAPSHOT_INTERVAL_SECS,
            snapshot_daily_at: None,
            last_snapshot_at_ms: None,
            mounted_at: (state == DriveState::Mounted).then(|| "X:".into()),
            last_error: None,
            partly_unmounted: false,
            lost: Default::default(),
            sync_setting_damaged: false,
            password_hint: None,
            password_removed: false,
        }
    }

    /// Visual validation (docs/rust/VALIDACAO-UI.md): the agent-unavailable card ignored its
    /// 500 px cap and stretched across the whole window, leaving its buttons at the far left.
    #[test]
    fn offline_card_keeps_its_maximum_width_and_stays_centered() {
        let mut state = logged_in_ui();
        state.model.connection = Connection::Offline {
            reason: "The TeleFS agent is not running.".into(),
        };
        let harness = harness_for(state, vec2(1_280.0, 800.0));
        let retry = harness.get_by_role_and_label(egui::accesskit::Role::Button, "Try again");
        let title = harness.get_by_label("Your drives stay with the agent");
        assert!(
            retry.rect().left() > 1_280.0 / 2.0 - 280.0,
            "card stretched: Try again starts at {:?}",
            retry.rect()
        );
        assert!((title.rect().center().x - 640.0).abs() < 2.0);
    }

    /// The sign-in card has the same 640 px cap.
    #[test]
    fn login_card_keeps_its_maximum_width() {
        let mut state = logged_in_ui();
        state.model.auth = Some(AuthInfo::LoggedOut);
        let harness = harness_for(state, vec2(1_280.0, 800.0));
        let qr = harness.get_by_label("Scan a QR code");
        assert!(
            qr.rect().left() > 1_280.0 / 2.0 - 340.0,
            "login card stretched: tab starts at {:?}",
            qr.rect()
        );
    }

    fn card_rights(shapes: &[egui::epaint::ClippedShape]) -> Vec<f32> {
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<f32>) {
            match shape {
                egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                egui::epaint::Shape::Rect(r)
                    if r.corner_radius == egui::CornerRadius::same(theme::CARD_RADIUS)
                        && r.rect.width() > 300.0 =>
                {
                    out.push(r.rect.right());
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    /// Cards must not touch the scrollbar / window edge: the right side has a gutter like the left.
    #[test]
    fn main_page_cards_keep_a_gutter_before_the_scrollbar() {
        let mut state = logged_in_ui();
        state.model.drives = (0..8)
            .map(|i| sample_drive(&format!("d{i}"), DriveState::Mounted))
            .collect();
        let harness = harness_for(state, vec2(1_280.0, 600.0));
        let rights = card_rights(&harness.output().shapes);
        assert!(!rights.is_empty(), "no drive card was painted");
        let max = rights.into_iter().fold(0.0, f32::max);
        assert!(
            max <= 1_280.0 - theme::space::M - 10.0,
            "the cards reach the scrollbar: right edge at {max}"
        );
    }

    /// The three summary cards were laid out inside a wrapped row where the first card took the
    /// whole row, so the others were pushed far below as empty space.
    #[test]
    fn drive_summary_cards_sit_together_without_a_gap() {
        let mut state = logged_in_ui();
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        let harness = harness_for(state, vec2(1_280.0, 800.0));
        let drives = harness.get_by_label("DRIVES").rect();
        let mounted = harness.get_by_label("MOUNTED").rect();
        let pending = harness.get_by_label("PENDING UPLOAD").rect();
        assert!(
            mounted.top() - drives.top() < 100.0,
            "{drives:?} vs {mounted:?}"
        );
        assert!(
            pending.top() - drives.top() < 100.0,
            "{drives:?} vs {pending:?}"
        );
        assert!(pending.right() <= 1_280.0);
    }

    #[test]
    fn the_remove_button_says_it_only_removes_the_drive_from_this_pc() {
        let mut state = pt(logged_in_ui());
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        let harness = harness_for(state, vec2(1_080.0, 700.0));
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Remover deste PC");
    }

    /// At the minimum window width nothing on a drive card may run past the window edge.
    #[test]
    fn drive_card_actions_stay_inside_a_narrow_window() {
        for width in [860.0, 1_280.0] {
            let mut state = logged_in_ui();
            state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
            let harness = harness_for(state, vec2(width, 700.0));
            for name in ["Drive settings", "Remove from this PC"] {
                let button = harness.get_by_role_and_label(egui::accesskit::Role::Button, name);
                assert!(
                    button.rect().right() <= width - 8.0,
                    "{name} is cut off at {width}: {:?}",
                    button.rect()
                );
            }
        }
    }

    /// The slider's name was drawn twice: a label before it and the slider's own text.
    #[test]
    fn interface_size_is_labelled_once() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        let harness = harness_for(state, vec2(1_080.0, 900.0));
        let texts = harness
            .query_all_by_label("Interface size")
            .filter(|node| node.accesskit_node().role() != egui::accesskit::Role::Slider)
            .count();
        assert_eq!(texts, 1, "the slider name is shown twice");
    }

    /// The top dashboard shows the failed count and a size whose unit is not repeated.
    #[test]
    fn transfer_summary_does_not_repeat_the_byte_unit() {
        let mut state = logged_in_ui();
        state.model.page = Page::Uploads;
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        state.model.transfers.insert(
            "a".into(),
            telefs_ipc::protocol::TransferInfo {
                failed: 1,
                failed_bytes: 12_000_000,
                ..Default::default()
            },
        );
        let harness = harness_for(state, vec2(1_280.0, 800.0));
        assert_eq!(
            harness.query_all_by_label_contains("B bytes").count(),
            0,
            "unit repeated"
        );
        assert!(
            harness.query_all_by_label("1 · 12.0 MB").count() > 0,
            "the failed count is shown with its unit-bearing size"
        );
    }

    /// The local-write counters existed in the agent but were not shown anywhere. They are an
    /// estimate of what TeleFS asked the OS to write, never a measure of SSD wear.
    #[test]
    fn transfers_show_the_local_disk_writes_as_an_estimate() {
        let mut state = pt(logged_in_ui());
        state.model.page = Page::Uploads;
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        state.model.transfers.insert(
            "a".into(),
            telefs_ipc::protocol::TransferInfo {
                local_write_staging_bytes: 2_500_000_000,
                local_write_read_cache_bytes: 700_000_000,
                ..Default::default()
            },
        );
        let harness = harness_for(state, vec2(1_280.0, 900.0));
        harness.get_by_label("Gravado no SSD");
        harness.get_by_label("3,2 GB");
    }

    /// The per-drive card is one row that stays inside the window.
    #[test]
    fn the_transfer_card_is_one_row_inside_the_window() {
        for width in [860.0, 1_280.0] {
            let mut state = pt(logged_in_ui());
            state.model.page = Page::Uploads;
            state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
            let harness = harness_for(state, vec2(width, 2_200.0));
            let written = harness.get_by_label("Gravado no SSD").rect();
            assert!(written.right() <= width, "{width}: {written:?}");
            for gone in ["Gravação no disco", "Tentativas"] {
                assert!(harness.query_by_label(gone).is_none(), "{width}: {gone}");
            }
        }
    }

    /// Zoomed in or in a short window the sidebar ran off the bottom and "Sign out" could not be
    /// reached at all.
    #[test]
    fn sidebar_sign_out_is_reachable_in_a_short_window() {
        let mut harness = harness_for(logged_in_ui(), vec2(860.0, 420.0));
        let sign_out = harness.get_by_role_and_label(egui::accesskit::Role::Button, "Sign out…");
        sign_out.scroll_to_me();
        harness.run_steps(4);
        let sign_out = harness.get_by_role_and_label(egui::accesskit::Role::Button, "Sign out…");
        assert!(
            sign_out.rect().bottom() <= 420.0,
            "Sign out stays off screen: {:?}",
            sign_out.rect()
        );
    }

    /// The offline card is centered, so its buttons are too (they sat at the far left).
    #[test]
    fn offline_card_buttons_are_centered() {
        let mut state = logged_in_ui();
        state.model.connection = Connection::Offline {
            reason: "The TeleFS agent is not running.".into(),
        };
        let harness = harness_for(state, vec2(1_280.0, 800.0));
        let retry = harness.get_by_role_and_label(egui::accesskit::Role::Button, "Try again");
        assert!(
            (retry.rect().center().x - 640.0).abs() < 4.0,
            "Try again is off center: {:?}",
            retry.rect()
        );
    }

    /// The dialogs promised "At least 8 characters" while the core accepts 6.
    #[test]
    fn encryption_dialog_hint_states_the_real_minimum() {
        let mut state = logged_in_ui();
        state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
        state.model.dialog = Some(Dialog::EnableEncryption {
            drive: "a".into(),
            password: Default::default(),
            confirm: Default::default(),
            hint: Default::default(),
            understood: false,
            error: None,
        });
        let harness = harness_for(state, vec2(1_080.0, 900.0));
        let field = harness.get_by_role_and_label(
            egui::accesskit::Role::PasswordInput,
            "New encryption password",
        );
        assert_eq!(
            field.accesskit_node().placeholder(),
            Some("At least 6 characters")
        );
    }

    fn pt(mut state: TestUi) -> TestUi {
        state.model.prefs.lang = Some(crate::i18n::Lang::PtBr);
        state
    }

    #[test]
    fn the_agent_log_fills_the_window_and_wraps_long_lines() {
        let long = format!("{}END", "word ".repeat(80));
        for width in [860.0, 1_280.0] {
            let mut heights = Vec::new();
            for window in [700.0, 1_300.0] {
                let mut state = logged_in_ui();
                state.model.page = Page::About;
                state.model.logs = vec![long.clone(); 40];
                let harness = harness_for(state, vec2(width, window));
                let panel = harness.get_by_label("Agent log lines").rect();
                heights.push(panel.height());
                let line = harness.query_all_by_label(&long).next();
                let line = line.expect("the whole line is shown").rect();
                assert!(line.right() <= width, "line cut at {width}: {line:?}");
            }
            assert!(heights[0] >= 360.0, "tiny log at {width}: {heights:?}");
            assert!(heights[1] >= heights[0] + 400.0, "fixed log: {heights:?}");
        }
    }

    #[test]
    fn the_setup_step_bar_fits_at_200_percent_scaling() {
        for (lang, steps) in [
            (
                Lang::EnUs,
                [
                    "Step 1 of 4: Language · Completed",
                    "Step 2 of 4: Start with Windows · Current",
                    "Step 3 of 4: Sign in to Telegram · Next",
                    "Step 4 of 4: Create your first drive · Next",
                ],
            ),
            (
                Lang::PtBr,
                [
                    "Etapa 1 de 4: Idioma · Concluída",
                    "Etapa 2 de 4: Iniciar com o Windows · Em andamento",
                    "Etapa 3 de 4: Entre no Telegram · Próxima",
                    "Etapa 4 de 4: Crie seu primeiro drive · Próxima",
                ],
            ),
        ] {
            let mut state = logged_in_ui();
            state.model.prefs = crate::settings::UiPrefs::first_run();
            state.model.prefs.lang = Some(lang);
            let harness = harness_for(state, vec2(540.0, 700.0));
            for label in steps {
                let step = harness.get_by_label(label).rect();
                assert!(step.right() <= 540.0, "{label} cut: {step:?}");
                assert!(step.height() <= 80.0, "{label} squeezed: {step:?}");
            }
        }
    }

    #[test]
    fn a_disabled_restore_says_what_to_do_first() {
        for (drive_state, hint) in [
            (
                DriveState::Locked,
                "Unlock d1 name before restoring its backup.",
            ),
            (
                DriveState::Error,
                "Fix the issue with d1 name before restoring its backup.",
            ),
        ] {
            let mut state = logged_in_ui();
            state.model.page = Page::Backup;
            let mut drive = sample_drive("d1", drive_state);
            drive.name = "d1 name".into();
            state.model.drives.push(drive);
            let harness = harness_for(state, vec2(1_080.0, 1_000.0));
            assert_eq!(harness.query_all_by_label(hint).count(), 1, "{hint}");
        }
    }

    #[test]
    fn first_run_progress_tracks_language_sign_in_and_first_drive() {
        let mut state = logged_in_ui();
        state.model.prefs = crate::settings::UiPrefs::first_run();
        state.model.env.system_lang = crate::i18n::Lang::EnUs;
        let mut harness = harness_for(state, vec2(1_080.0, 800.0));

        for label in [
            "Step 1 of 4: Language · Current",
            "Step 2 of 4: Start with Windows · Next",
            "Step 3 of 4: Sign in to Telegram · Next",
            "Step 4 of 4: Create your first drive · Next",
        ] {
            assert_eq!(harness.query_all_by_label(label).count(), 1, "{label}");
        }

        harness.get_by_label("Português (Brasil)").click();
        harness.run_steps(4);
        for label in [
            "Etapa 1 de 4: Idioma · Concluída",
            "Etapa 2 de 4: Iniciar com o Windows · Em andamento",
            "Etapa 3 de 4: Entre no Telegram · Próxima",
            "Etapa 4 de 4: Crie seu primeiro drive · Próxima",
        ] {
            assert_eq!(harness.query_all_by_label(label).count(), 1, "{label}");
        }

        harness.state_mut().model.prefs.setup_done = true;
        harness.state_mut().model.auth = Some(AuthInfo::LoggedOut);
        harness.run_steps(4);
        assert_eq!(
            harness
                .query_all_by_label("Etapa 3 de 4: Entre no Telegram · Em andamento")
                .count(),
            1
        );
        harness.state_mut().model.auth = Some(AuthInfo::LoggedIn);
        harness.run_steps(4);
        assert_eq!(
            harness
                .query_all_by_label("Etapa 4 de 4: Crie seu primeiro drive · Em andamento")
                .count(),
            1
        );
        harness.state_mut().model.drives = vec![sample_drive("first", DriveState::Stopped)];
        harness.run_steps(4);
        assert_eq!(
            harness
                .query_all_by_label("Etapa 4 de 4: Crie seu primeiro drive · Em andamento")
                .count(),
            0
        );
    }

    #[test]
    fn first_run_progress_fits_with_normal_and_two_hundred_percent_zoom() {
        for zoom in [1.0, 2.0] {
            let mut state = logged_in_ui();
            state.model.prefs = crate::settings::UiPrefs::first_run();
            state.model.prefs.lang = Some(crate::i18n::Lang::PtBr);
            state.model.prefs.zoom = zoom;
            let harness = harness_for(state, vec2(860.0, 900.0));
            for label in [
                "Etapa 1 de 4: Idioma · Concluída",
                "Etapa 2 de 4: Iniciar com o Windows · Em andamento",
                "Etapa 3 de 4: Entre no Telegram · Próxima",
                "Etapa 4 de 4: Crie seu primeiro drive · Próxima",
            ] {
                let rect = harness.get_by_label(label).rect();
                assert!(
                    rect.left() >= 0.0 && rect.right() <= 860.0,
                    "zoom {zoom}: {label} is clipped at {rect:?}"
                );
            }
        }
    }

    #[test]
    fn the_first_run_screen_offers_language_and_a_normal_size_opt_out_button() {
        let mut state = logged_in_ui();
        state.model.prefs = crate::settings::UiPrefs::first_run();
        let mut harness = harness_for(state, vec2(1_080.0, 800.0));
        harness.get_by_label("Welcome to TeleFS");
        let optout = harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Don't start with Windows");
        assert!(optout.rect().height() >= 28.0, "{:?}", optout.rect());
        harness.get_by_label("English (US)");
        harness.get_by_label("Português (Brasil)").click();
        harness.run_steps(4);
        assert_eq!(
            harness.state().model.prefs.lang,
            Some(crate::i18n::Lang::PtBr)
        );
        // the screen is now in Portuguese
        harness.get_by_label("Bem-vindo ao TeleFS");
        harness.get_by_role_and_label(
            egui::accesskit::Role::Button,
            "Não quero iniciar com o Windows",
        );
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Começar")
            .click();
        harness.run_steps(4);
        assert!(harness.state().model.prefs.setup_done);
    }

    #[test]
    fn settings_show_the_opt_out_button_in_both_languages_and_it_declines() {
        for (lang, label) in [
            (crate::i18n::Lang::EnUs, "Don't start with Windows"),
            (crate::i18n::Lang::PtBr, "Não quero iniciar com o Windows"),
        ] {
            let mut state = logged_in_ui();
            state.model.page = Page::Settings;
            state.model.prefs.lang = Some(lang);
            let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
            harness
                .get_by_role_and_label(egui::accesskit::Role::Button, label)
                .click();
            harness.run_steps(4);
            assert!(!harness.state().model.prefs.start_with_windows, "{label}");
        }
    }

    #[test]
    fn winfsp_check_action_is_not_labeled_like_an_app_update() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(Lang::EnUs);
        let mut harness = Harness::builder()
            .with_size(vec2(1_080.0, 2_000.0))
            .with_context_setup(|ctx| {
                crate::fonts::install(ctx);
            })
            .build_ui_state(
                |ui, state: &mut TestUi| {
                    about_page(ui, &state.model, &mut Vec::new());
                },
                state,
            );
        harness.run_steps(10);

        assert_eq!(
            (
                harness.query_all_by_label("Check again").count(),
                harness.query_all_by_label("Refresh system checks").count(),
            ),
            (1, 0)
        );
    }

    #[test]
    fn the_whole_main_window_speaks_portuguese() {
        let mut state = pt(logged_in_ui());
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        let harness = harness_for(state, vec2(1_080.0, 900.0));
        harness.get_by_label("Adicionar drive");
        harness.get_by_label("Envios");
        harness.get_by_label("Abrir no Explorer");
        assert_eq!(harness.query_all_by_label("Add drive").count(), 0);
    }

    #[test]
    fn uploads_dashboard_shows_failed_count_and_size_without_duplicate_summary_cards() {
        let mut state = logged_in_ui();
        state.model.page = Page::Uploads;
        state.model.transfers.insert(
            "d1".into(),
            TransferInfo {
                failed: 2,
                failed_bytes: 2_000_000_000,
                ..TransferInfo::default()
            },
        );
        let harness = harness_for(state, vec2(1_080.0, 1_400.0));

        assert!(
            harness.query_all_by_label("2 · 2.0 GB").count() > 0,
            "the top dashboard shows the failed count and size"
        );
        for label in ["ACTIVE", "TO CONFIRM", "FAILED"] {
            assert_eq!(
                harness.query_all_by_label(label).count(),
                0,
                "the duplicate lower summary card {label} remains"
            );
        }
    }

    #[test]
    fn the_uploads_page_has_no_standing_local_save_banner() {
        for lang in [Lang::EnUs, Lang::PtBr] {
            let mut state = logged_in_ui();
            state.model.page = Page::Uploads;
            state.model.prefs.lang = Some(lang);
            let harness = harness_for(state, vec2(1_080.0, 1_400.0));
            for gone in [
                "A local save is not yet a remote copy",
                "Salvar no PC ainda não é uma cópia remota",
                "Dismiss upload notice",
                "Dispensar aviso de envio",
            ] {
                assert_eq!(
                    harness.query_all_by_label(gone).count(),
                    0,
                    "still shown: {gone}"
                );
            }
        }
    }

    #[test]
    fn a_mounted_drive_lets_its_cache_settings_change() {
        for (lang, hint) in [
            (Lang::EnUs, "Unmount the drive to change"),
            (Lang::PtBr, "Desmonte o drive para alterar"),
        ] {
            for (drive_state, shown) in [(DriveState::Mounted, 0), (DriveState::Stopped, 0)] {
                let mut state = logged_in_ui();
                state.model.page = Page::Settings;
                state.model.prefs.lang = Some(lang);
                state.model.drives = vec![sample_drive("a", drive_state)];
                let drive = state.model.drives[0].clone();
                state.model.act(Action::OpenDriveSettings(drive.id));
                let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
                harness
                    .query_all_by_role_and_label(
                        egui::accesskit::Role::DisclosureTriangle,
                        if lang == Lang::EnUs {
                            "Advanced"
                        } else {
                            "Avançado"
                        },
                    )
                    .last()
                    .expect("an Advanced section")
                    .click();
                harness.run_steps(8);
                assert_eq!(
                    harness.query_all_by_label(hint).count(),
                    shown,
                    "{lang:?} {drive_state:?}"
                );
            }
        }
    }

    #[test]
    fn the_new_drive_form_names_the_cache_size_once() {
        let mut state = pt(logged_in_ui());
        state.model.env.free_letters = vec!['D', 'U'];
        state.model.dialog = Some(Dialog::AddDrive(crate::forms::AddDriveForm::new(&[
            'D', 'U',
        ])));
        let harness = harness_for(state, vec2(1_080.0, 1_100.0));
        assert_eq!(
            harness
                .query_all_by_role_and_label(
                    egui::accesskit::Role::Label,
                    "Cache para abrir arquivos (no disco)"
                )
                .count(),
            1,
            "the cache size label is shown twice"
        );
        harness.get_by_role_and_label(
            egui::accesskit::Role::Slider,
            "Cache para abrir arquivos (no disco)",
        );
    }

    #[test]
    fn the_new_drive_form_defaults_to_t_explains_a_taken_t_and_warns_when_auto_mount_is_off() {
        let mut state = pt(logged_in_ui());
        state.model.env.free_letters = vec!['D', 'U'];
        state.model.dialog = Some(Dialog::AddDrive(crate::forms::AddDriveForm::new(&[
            'D', 'U',
        ])));
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.get_by_label_contains("T: já está em uso");
        harness.get_by_label_contains("sugerimos U:");
        assert_eq!(
            harness
                .query_all_by_label_contains("montagem automática está desligada")
                .count(),
            0
        );
        if let Some(Dialog::AddDrive(form)) = &mut harness.state_mut().model.dialog {
            form.auto_mount = false;
        }
        harness.run_steps(4);
        assert!(
            harness
                .query_all_by_label_contains("montagem automática está desligada")
                .count()
                >= 1
        );
    }

    #[test]
    fn the_folder_picker_sits_beside_the_editable_mount_path_and_requests_a_pick() {
        let mut state = logged_in_ui();
        let mut form = crate::forms::AddDriveForm::new(&['D']);
        form.target = crate::forms::MountTarget::Folder(String::new());
        state.model.dialog = Some(Dialog::AddDrive(form));
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));

        let path =
            harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Empty folder path");
        let choose = harness.get_by_role_and_label(egui::accesskit::Role::Button, "Choose...");
        assert!(
            choose.rect().left() > path.rect().right(),
            "the folder picker must sit beside the editable path"
        );
        assert!(
            (choose.rect().center().y - path.rect().center().y).abs() < 8.0,
            "the folder picker is not aligned with the path field"
        );

        choose.click();
        harness.run();
        assert!(
            harness
                .state_mut()
                .model
                .take_effects()
                .iter()
                .any(|effect| format!("{effect:?}") == "PickMountFolder")
        );
    }

    #[test]
    fn a_picked_nonempty_folder_sets_a_new_drive_named_mount_folder() {
        let temp = tempfile::tempdir().unwrap();
        let picked = temp.path().join("selected");
        std::fs::create_dir(&picked).unwrap();
        std::fs::write(picked.join("existing.txt"), b"keep").unwrap();

        let mut state = logged_in_ui();
        let mut form = crate::forms::AddDriveForm::new(&['D']);
        form.name = "Photos".into();
        state.model.dialog = Some(Dialog::AddDrive(form));
        state
            .model
            .act(Action::MountFolderPicked(picked.display().to_string()));

        let Some(Dialog::AddDrive(form)) = state.model.dialog else {
            panic!("the add-drive dialog should remain open");
        };
        assert_eq!(
            form.target,
            crate::forms::MountTarget::Folder(picked.join("Photos").display().to_string())
        );
        assert_eq!(std::fs::read(picked.join("existing.txt")).unwrap(), b"keep");
    }

    #[test]
    fn add_drive_fields_leave_room_before_the_scrollbar() {
        let mut state = logged_in_ui();
        let mut form = crate::forms::AddDriveForm::new(&['D']);
        form.use_existing_channel = true;
        state.model.dialog = Some(Dialog::AddDrive(form));
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        open_advanced(&mut harness);

        let channel = harness
            .get_by_role_and_label(egui::accesskit::Role::TextInput, "Channel ID")
            .rect();
        let close = harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Close dialog")
            .rect();
        assert!(
            close.right() - channel.right() >= 8.0,
            "the channel field has no gutter before the scroll area edge: {channel:?}, {close:?}"
        );
    }

    #[test]
    fn screens_have_no_fixed_paragraphs_and_advanced_starts_collapsed() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(Lang::EnUs);
        state.model.prefs.write_mode = telefs_ipc::protocol::WriteMode::SaveSsd;
        state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        for gone in [
            "Choose how TeleFS starts and how the window looks and behaves.",
            "Set each drive's read-cache behavior, size and location, and encryption from Drive settings.",
            "Takes effect the next time you mount a drive. Pending uploads keep their current mode.",
        ] {
            assert!(
                harness.query_by_label(gone).is_none(),
                "still shown: {gone}"
            );
        }
        assert!(harness.query_by_label("RAM buffer limit").is_none());
        assert!(harness.query_by_label("Upload part size").is_none());
        assert!(
            harness
                .query_by_label("Start the agent when it is unavailable")
                .is_none()
        );

        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Configure cache")
            .click();
        harness.run_steps(4);
        for gone in [
            "This is only what Windows shows: your storage has no total limit.",
            "Choose the maximum local cache size for this drive.",
            "Dirty data waiting for remote confirmation is never evicted silently.",
        ] {
            assert!(
                harness.query_by_label(gone).is_none(),
                "still shown: {gone}"
            );
        }
        for hidden in [
            "Use cache",
            "Cache folder",
            "Thumbnail and icon cache",
            "Remove from cache what has not been opened in",
            "RAM buffer for this drive",
        ] {
            assert!(
                harness.query_by_label(hidden).is_none(),
                "not collapsed: {hidden}"
            );
        }
        open_advanced(&mut harness);
        harness.get_by_label("Use cache");
        harness.get_by_label("Cache folder");
    }

    /// Owner, 27/12: choosing a cache folder on a hard disk says so, at the choice.
    #[test]
    fn a_cache_folder_on_a_hard_disk_is_warned_about() {
        const WARNING: &str = "That folder is on a hard disk (HD): opening files is slower.";
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
        state.model.on_hard_disk = |folder| folder.starts_with("H:");
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Configure cache")
            .click();
        harness.run_steps(4);
        open_advanced(&mut harness);
        for (folder, warned) in [(r"H:\Cache", true), (r"S:\Cache", false), ("", false)] {
            let Some(Dialog::DriveSettings { cache_dir, .. }) =
                &mut harness.state_mut().model.dialog
            else {
                panic!("no drive settings");
            };
            *cache_dir = folder.into();
            harness.run_steps(4);
            assert_eq!(
                harness.query_by_label(WARNING).is_some(),
                warned,
                "{folder:?}"
            );
        }
    }

    #[test]
    fn a_file_with_no_known_deletion_time_shows_no_age() {
        let mut state = logged_in_ui();
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.unix_now = 1_800_000_000;
        state.model.trash.insert(
            "a".into(),
            vec![telefs_ipc::protocol::TrashItem {
                id: 7,
                path: "/f.txt".into(),
                size: 10,
                deleted_ms: 0,
            }],
        );
        state.model.dialog = Some(Dialog::Trash {
            drive: "a".into(),
            name: "Drive a".into(),
            confirm_empty: false,
        });
        let harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.get_by_label("/f.txt");
        assert_eq!(harness.query_all_by_label_contains("days ago").count(), 0);
    }

    #[test]
    fn a_full_recycle_bin_says_that_only_the_newest_files_are_listed() {
        const NOTE: &str = "Showing the 1000 most recently deleted files.";
        let item = |id: u64| telefs_ipc::protocol::TrashItem {
            id,
            path: format!("/{id}.txt"),
            size: 1,
            deleted_ms: 0,
        };
        for (files, shown) in [(2, false), (1000, true)] {
            let mut state = logged_in_ui();
            state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
            let entries = (0..files).map(item).collect();
            state.model.trash.insert("a".into(), entries);
            state.model.dialog = Some(Dialog::Trash {
                drive: "a".into(),
                name: "Drive a".into(),
                confirm_empty: false,
            });
            let harness = harness_for(state, vec2(1_080.0, 1_100.0));
            assert_eq!(harness.query_by_label(NOTE).is_some(), shown, "{files}");
        }
    }

    fn versions_state(on: bool, show_change: bool) -> TestUi {
        let mut state = logged_in_ui();
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        if show_change {
            state.model.prefs.versions_show_change.insert("a".into());
        }
        let settings = telefs_ipc::protocol::VersionSettings {
            on,
            ..Default::default()
        };
        let item = |id: u64, change: Option<i64>| telefs_ipc::protocol::VersionItem {
            id,
            path: format!("/{id}.txt"),
            size: 2048,
            saved_ms: 1_800_000_000_000,
            change,
        };
        state.model.dialog = Some(Dialog::Versions(crate::model::VersionsView {
            drive: "a".into(),
            name: "Drive a".into(),
            saved: Some(settings),
            draft: settings,
            list: Some(crate::model::VersionList {
                offset: 0,
                total: 2,
                entries: vec![item(1, Some(1024)), item(2, Some(-512))],
            }),
            ..Default::default()
        }));
        state
    }

    #[test]
    fn turning_versions_on_warns_before_it_is_saved() {
        const WARNING: &str = "The recycle bin can fill up fast with earlier versions.";
        let mut harness = harness_for(versions_state(false, false), vec2(1_080.0, 1_100.0));
        assert_eq!(harness.query_all_by_label(WARNING).count(), 0);
        assert_eq!(harness.query_all_by_label("Save").count(), 0);
        harness
            .get_by_role_and_label(egui::accesskit::Role::Switch, "Keep earlier versions")
            .click();
        harness.run_steps(4);
        assert!(harness.query_all_by_label(WARNING).count() > 0);
        harness.get_by_label("Save");
        // the unit stays beside each typed number
        harness.get_by_label("minutes");
        harness.get_by_label("days");
    }

    #[test]
    fn each_version_shows_its_date_and_can_be_restored_or_deleted() {
        let harness = harness_for(versions_state(false, false), vec2(1_080.0, 1_100.0));
        let date = crate::format::date_time(1_800_000_000_000);
        harness.get_by_label(&format!("Restore /1.txt from {date}"));
        harness.get_by_label(&format!("Delete /1.txt from {date}"));
        assert!(harness.query_all_by_label_contains(&date).count() >= 2);
        assert_eq!(
            harness
                .query_all_by_label_contains("than the version before")
                .count(),
            0
        );
    }

    #[test]
    fn the_size_difference_has_a_sign_as_well_as_a_colour() {
        let harness = harness_for(versions_state(true, true), vec2(1_080.0, 1_100.0));
        let (more, less) = (crate::format::bytes(1024), crate::format::bytes(512));
        harness.get_by_label(&format!("{more} more than the version before"));
        harness.get_by_label(&format!("{less} less than the version before"));
        assert_eq!(crate::format::size_change(1024), format!("+{more}"));
        assert_eq!(crate::format::size_change(-512), format!("-{less}"));
        assert_eq!(crate::format::size_change(0), crate::format::bytes(0));
    }

    fn versions_draft(harness: &Harness<'_, TestUi>) -> telefs_ipc::protocol::VersionSettings {
        match &harness.state().model.dialog {
            Some(Dialog::Versions(view)) => view.draft,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_version_number_field_takes_digits_only() {
        for (typed, held) in [("1.000", 1_000), ("1,000", 1_000), ("nan", 20)] {
            let mut harness = harness_for(versions_state(true, false), vec2(1_080.0, 1_100.0));
            let field = "Versions per file";
            harness
                .get_by_role_and_label(egui::accesskit::Role::TextInput, field)
                .click();
            harness.run_steps(2);
            harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            // one character at a time, as a person types
            for c in typed.chars() {
                harness
                    .get_by_role_and_label(egui::accesskit::Role::TextInput, field)
                    .type_text(&c.to_string());
                harness.run_steps(1);
            }
            harness.key_press(egui::Key::Enter);
            harness.run_steps(2);
            assert_eq!(versions_draft(&harness).per_file, held, "{typed}");
        }
    }

    #[test]
    fn asking_about_a_version_keeps_the_keyboard_on_its_row() {
        let mut harness = harness_for(versions_state(false, false), vec2(1_080.0, 1_100.0));
        let date = crate::format::date_time(1_800_000_000_000);
        for verb in ["Restore", "Delete"] {
            let button = format!("{verb} /2.txt from {date}");
            harness.get_by_label(&button).focus();
            harness.run_steps(2);
            harness.key_press(egui::Key::Enter);
            harness.run_steps(3);
            // the safe answer is the one under the keyboard
            assert!(harness.get_by_label("Cancel").is_focused(), "{verb}");
            harness.key_press(egui::Key::Enter);
            harness.run_steps(3);
            assert!(harness.get_by_label(&button).is_focused(), "{verb} back");
        }
    }

    #[test]
    fn another_page_of_versions_starts_at_its_top() {
        let mut harness = harness_for(versions_state(false, false), vec2(1_080.0, 700.0));
        let page = telefs_ipc::protocol::VERSIONS_PAGE as u64;
        let list = |offset: u64| crate::model::VersionList {
            offset,
            total: page * 2,
            entries: (offset..offset + page)
                .map(|id| telefs_ipc::protocol::VersionItem {
                    id,
                    path: format!("/{id}.txt"),
                    size: 1,
                    saved_ms: 1_800_000_000_000,
                    change: None,
                })
                .collect(),
        };
        let show = |harness: &mut Harness<'_, TestUi>, offset| {
            match &mut harness.state_mut().model.dialog {
                Some(Dialog::Versions(view)) => view.list = Some(list(offset)),
                other => panic!("{other:?}"),
            }
            harness.run_steps(6);
        };
        show(&mut harness, 0);
        // the "Older" button is at the end of the list
        harness.hover_at(egui::pos2(540.0, 350.0));
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -100_000.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run_steps(30);
        show(&mut harness, page);
        harness.run_steps(30);
        let date = crate::format::date_time(1_800_000_000_000);
        let first = harness
            .get_by_label(&format!("Restore /{page}.txt from {date}"))
            .rect();
        assert!(first.min.y > 0.0 && first.max.y < 700.0, "{first:?}");
    }

    /// Opens the collapsed Advanced section of the screen or dialog on top.
    fn open_advanced(harness: &mut Harness<'_, TestUi>) {
        open_advanced_titled(harness, "Advanced");
    }

    /// The section is the last thing on its screen, so scroll to the end as a
    /// person would: a click outside the visible area reaches nothing.
    fn open_advanced_titled(harness: &mut Harness<'_, TestUi>, title: &str) {
        fn to_end(harness: &mut Harness<'_, TestUi>) {
            harness.hover_at(egui::pos2(600.0, 300.0));
            harness.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -10_000.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            });
            harness.run_steps(30);
        }
        to_end(harness);
        harness
            .query_all_by_role_and_label(egui::accesskit::Role::DisclosureTriangle, title)
            .last()
            .expect("an Advanced section")
            .click();
        harness.run_steps(8);
        to_end(harness);
    }

    #[test]
    fn turning_the_cache_off_greys_its_fields_and_says_what_it_costs() {
        const WARNING: &str = "Without the cache, opening files, even frequent ones, is slower.";
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Configure cache")
            .click();
        harness.run_steps(4);
        open_advanced(&mut harness);
        assert!(harness.query_by_label(WARNING).is_none());
        harness.get_by_label("Use cache").click();
        harness.run_steps(4);
        harness.get_by_label(WARNING);
        for field in ["Use a size limit", "Don't use a size limit", "Cache folder"] {
            assert!(
                harness.get_by_label(field).accesskit_node().is_disabled(),
                "still editable: {field}"
            );
        }
        for slider in [
            "Cache for opening files (on disk)",
            "Thumbnail and icon cache",
        ] {
            assert!(
                harness
                    .get_by_role_and_label(egui::accesskit::Role::Slider, slider)
                    .accesskit_node()
                    .is_disabled(),
                "still editable: {slider}"
            );
        }
    }

    #[test]
    fn drive_settings_expose_read_cache_toggle_size_and_location() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Configure cache")
            .click();
        harness.run_steps(4);
        open_advanced(&mut harness);
        harness.get_by_label("Use cache");
        harness.get_by_role_and_label(
            egui::accesskit::Role::Slider,
            "Cache for opening files (on disk)",
        );
        harness.get_by_label("Cache folder");
    }

    #[test]
    fn the_cache_can_drop_its_size_limit_and_expire_by_age() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Configure cache")
            .click();
        harness.run_steps(4);
        open_advanced(&mut harness);
        harness.get_by_role_and_label(
            egui::accesskit::Role::TextInput,
            "Remove from cache what has not been opened in",
        );
        harness.get_by_label("Use a size limit");
        let slider = |h: &egui_kittest::Harness<'_, _>| {
            h.get_by_role_and_label(
                egui::accesskit::Role::Slider,
                "Cache for opening files (on disk)",
            )
            .accesskit_node()
            .is_disabled()
        };
        assert!(!slider(&harness));
        harness.get_by_label("Don't use a size limit").click();
        harness.run_steps(4);
        assert!(slider(&harness), "the slider is greyed out without a limit");
    }

    #[test]
    fn write_mode_settings_offer_both_choices_and_keep_the_power_warning() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.prefs.write_mode = telefs_ipc::protocol::WriteMode::SaveSsd;
        state.model.prefs.write_buffer_mb = 96;
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));

        harness.get_by_label("Save my SSD: your drive lasts longer.");
        harness.get_by_label("If power goes out during a copy, you must copy it again.");
        harness.get_by_label("Safer if power fails");

        harness.state_mut().model.prefs.lang = Some(crate::i18n::Lang::PtBr);
        harness.run_steps(4);
        harness.get_by_label("Se faltar luz durante uma cópia, você precisa copiá-la de novo.");
    }

    #[test]
    fn grouping_small_files_is_an_opt_in_setting_in_english_and_portuguese() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        open_advanced(&mut harness);
        let english = "Group small files into one upload";
        assert_eq!(
            harness
                .query_all_by_role_and_label(egui::accesskit::Role::Switch, english)
                .count(),
            1
        );
        assert!(!harness.state().model.group_small_files, "off by default");

        harness
            .get_by_role_and_label(egui::accesskit::Role::Switch, english)
            .focus();
        harness.run();
        harness.key_press(egui::Key::Space);
        harness.run_steps(4);
        assert!(harness.state().model.group_small_files);
        assert!(
            harness
                .state()
                .actions
                .contains(&Action::SetGroupSmallFiles(true))
        );

        harness.state_mut().model.prefs.lang = Some(crate::i18n::Lang::PtBr);
        harness.run_steps(4);
        assert_eq!(
            harness
                .query_all_by_role_and_label(
                    egui::accesskit::Role::Switch,
                    "Agrupar arquivos pequenos em um só envio"
                )
                .count(),
            1
        );
    }

    /// Owner, 27/12: the recycle bin folder is in the drive by default, or only in the app.
    #[test]
    fn showing_the_recycle_bin_folder_is_a_switch_that_starts_on() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        let english = "Show the recycle bin folder in the drive";
        harness
            .get_by_role_and_label(egui::accesskit::Role::Switch, english)
            .focus();
        harness.run();
        harness.key_press(egui::Key::Space);
        harness.run_steps(4);
        assert!(
            harness
                .state()
                .actions
                .contains(&Action::SetTrashFolder(false))
        );

        harness.state_mut().model.prefs.lang = Some(crate::i18n::Lang::PtBr);
        harness.run_steps(4);
        harness.get_by_role_and_label(
            egui::accesskit::Role::Switch,
            "Mostrar a pasta da lixeira no drive",
        );
    }

    #[test]
    fn checking_uploads_is_a_switch_that_starts_on_and_says_what_it_costs() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        open_advanced(&mut harness);
        let english = "Check uploads (downloads each file again)";
        assert!(harness.state().model.verify_uploads, "on by default");

        harness
            .get_by_role_and_label(egui::accesskit::Role::Switch, english)
            .focus();
        harness.run();
        harness.key_press(egui::Key::Space);
        harness.run_steps(4);
        assert!(!harness.state().model.verify_uploads);
        assert!(
            harness
                .state()
                .actions
                .contains(&Action::SetVerifyUploads(false))
        );

        harness.state_mut().model.prefs.lang = Some(crate::i18n::Lang::PtBr);
        harness.run_steps(4);
        assert_eq!(
            harness
                .query_all_by_role_and_label(
                    egui::accesskit::Role::Switch,
                    "Conferir envios (baixa cada arquivo de novo)"
                )
                .count(),
            1
        );
    }

    #[test]
    fn upload_failure_notifications_are_a_switch_in_both_languages() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        for (lang, label) in [
            (crate::i18n::Lang::EnUs, "Notify me when an upload fails"),
            (crate::i18n::Lang::PtBr, "Avisar quando um envio falhar"),
        ] {
            harness.state_mut().model.prefs.lang = Some(lang);
            harness.run_steps(4);
            assert_eq!(
                harness
                    .query_all_by_role_and_label(egui::accesskit::Role::Switch, label)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn write_mode_radios_are_reachable_and_operable_with_the_keyboard() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.prefs.write_mode = telefs_ipc::protocol::WriteMode::SaferPowerLoss;
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));

        let save_label = "Save my SSD: your drive lasts longer.";
        let safe_label = "Safer if power fails";
        let save = harness.get_by_role_and_label(egui::accesskit::Role::RadioButton, save_label);
        let safe = harness.get_by_role_and_label(egui::accesskit::Role::RadioButton, safe_label);
        assert_eq!(
            save.accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::False)
        );
        assert_eq!(
            safe.accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::True)
        );

        let mut reached_save = false;
        for _ in 0..40 {
            if harness
                .get_by_role_and_label(egui::accesskit::Role::RadioButton, save_label)
                .is_focused()
            {
                reached_save = true;
                break;
            }
            harness.key_press(egui::Key::Tab);
            harness.run();
        }
        assert!(reached_save, "Tab must reach the SSD-saving radio choice");
        harness.key_press(egui::Key::Space);
        harness.run_steps(4);

        assert_eq!(
            harness.state().model.prefs.write_mode,
            telefs_ipc::protocol::WriteMode::SaferPowerLoss,
            "the displayed choice stays on the applied mode until the agent acknowledges the change"
        );
        assert!(harness.state().actions.contains(&Action::SetWriteMode(
            telefs_ipc::protocol::WriteMode::SaveSsd
        )));
        assert_eq!(
            harness
                .get_by_role_and_label(egui::accesskit::Role::RadioButton, save_label)
                .accesskit_node()
                .toggled(),
            Some(egui::accesskit::Toggled::False)
        );
        assert!(harness.state().model.is_busy(&Busy::WriteMode));
        assert_eq!(harness.query_all_by_label("RAM buffer limit").count(), 0);
    }

    #[test]
    fn a_1024_mb_ram_buffer_is_offered() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.prefs.write_mode = telefs_ipc::protocol::WriteMode::SaveSsd;
        state.model.prefs.write_buffer_mb = 256;
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        open_advanced(&mut harness);
        harness
            .get_by_role_and_label(egui::accesskit::Role::ComboBox, "RAM buffer limit")
            .focus();
        harness.run();
        harness.key_press(egui::Key::Enter);
        harness.run();
        assert_eq!(harness.query_all_by_label("1024 MB").count(), 1);
    }

    #[test]
    fn a_ram_buffer_above_20_percent_of_the_memory_warns_in_both_languages() {
        for (lang, warning) in [
            (
                crate::i18n::Lang::EnUs,
                "Above 20% of this PC's memory: the computer may get slow or freeze.",
            ),
            (
                crate::i18n::Lang::PtBr,
                "Acima de 20% da memória deste PC: o computador pode ficar lento ou travar.",
            ),
        ] {
            for (mb, shown) in [(1024, 0), (4096, 1)] {
                let mut state = logged_in_ui();
                state.model.env.pc_memory_bytes = Some(16 << 30);
                state.model.page = Page::Settings;
                state.model.prefs.lang = Some(lang);
                state.model.prefs.write_mode = telefs_ipc::protocol::WriteMode::SaveSsd;
                state.model.prefs.write_buffer_mb = mb;
                let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
                // the warning is inside Advanced, next to the choice
                let title = if lang == crate::i18n::Lang::EnUs {
                    "Advanced"
                } else {
                    "Avançado"
                };
                open_advanced_titled(&mut harness, title);
                assert_eq!(harness.query_all_by_label(warning).count(), shown, "{mb}");
            }
        }
    }

    #[test]
    fn ram_buffer_limit_change_uses_keyboard_and_waits_for_ack() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.prefs.write_mode = telefs_ipc::protocol::WriteMode::SaveSsd;
        state.model.prefs.write_buffer_mb = 64;
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));

        open_advanced(&mut harness);
        harness
            .get_by_role_and_label(egui::accesskit::Role::ComboBox, "RAM buffer limit")
            .focus();
        harness.run();
        harness.key_press(egui::Key::Enter);
        harness.run();
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "96 MB")
            .focus();
        harness.run();
        harness.key_press(egui::Key::Enter);
        harness.run_steps(4);

        assert_eq!(harness.state().model.prefs.write_buffer_mb, 64);
        assert!(
            harness
                .state()
                .actions
                .contains(&Action::SetWriteBufferMb(96))
        );
        assert!(harness.state().model.is_busy(&Busy::WriteMode));
    }

    #[test]
    fn every_page_title_and_tray_entry_changes_language() {
        let mut state = pt(logged_in_ui());
        state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
        let menu = {
            crate::i18n::set_lang(state.model.lang());
            let m = state.model.tray_menu();
            crate::i18n::set_lang(crate::i18n::Lang::EnUs);
            m
        };
        let labels: Vec<_> = menu.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels.first(), Some(&"Abrir o TeleFS"));
        assert!(labels.contains(&"Montar Drive a"), "{labels:?}");
        assert_eq!(labels.last(), Some(&"Sair do TeleFS"));
    }

    #[test]
    fn a_mounted_drive_offers_clear_cache_with_a_confirmation_that_sends_the_request() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Configure cache")
            .click();
        harness.run_steps(4);
        open_advanced(&mut harness);
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Clear cache")
            .click();
        harness.run_steps(4);
        harness.get_by_label("Clear the cache of Drive a?");
        harness.get_by_label_contains("Files already on Telegram are removed from this computer");
        harness.get_by_label_contains("Files still waiting to upload are kept.");
        assert!(
            !harness
                .state()
                .actions
                .iter()
                .any(|a| matches!(a, Action::ConfirmClearCache)),
            "nothing is sent before the confirmation"
        );
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Clear cache")
            .click();
        harness.run_steps(4);
        assert!(
            harness
                .state()
                .actions
                .iter()
                .any(|a| matches!(a, Action::ConfirmClearCache))
        );
    }

    #[test]
    fn a_stopped_drive_has_no_clear_cache_button() {
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Stopped)];
        let mut harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Configure cache")
            .click();
        harness.run_steps(4);
        open_advanced(&mut harness);
        harness.get_by_label("Use cache");
        assert_eq!(
            harness
                .query_all_by_role_and_label(egui::accesskit::Role::Button, "Clear cache")
                .count(),
            0
        );
    }

    /// Review 6550924143: the dialog says where the files go.
    #[test]
    fn the_watched_folder_dialog_says_where_the_files_go() {
        let mut state = logged_in_ui();
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.dialog = Some(Dialog::WatchFolder {
            drive: "a".into(),
            name: "Archive".into(),
            path: r"C:\Users\you\Camera".into(),
            remove: true,
            watching: true,
        });
        let harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.get_by_label("Files go to /Backup/Camera on the drive.");
    }

    #[test]
    fn clear_cache_is_translated() {
        let mut state = pt(logged_in_ui());
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        state.model.dialog = Some(Dialog::ClearCache {
            drive: "a".into(),
            name: "Archive".into(),
        });
        let harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.get_by_label("Limpar o cache de Archive?");
        harness.get_by_label_contains("Os arquivos que já estão no Telegram saem deste computador");
        harness.get_by_label_contains("Os arquivos que ainda vão subir ficam guardados.");
        harness.get_by_role_and_label(egui::accesskit::Role::Button, "Limpar cache");
    }

    #[test]
    fn removing_a_drive_says_its_local_cache_is_deleted() {
        let mut state = logged_in_ui();
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.dialog = Some(Dialog::RemoveDrive {
            drive: "a".into(),
            name: "Archive".into(),
        });
        let harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.get_by_label_contains(
            "Only this computer is affected: the drive leaves this list and its local cache is deleted. Files on Telegram stay, and you can import the drive again.",
        );
        assert_eq!(
            harness
                .query_all_by_label_contains("Cached or unconfirmed files are preserved")
                .count(),
            0
        );

        let mut state = pt(logged_in_ui());
        state.model.dialog = Some(Dialog::RemoveDrive {
            drive: "a".into(),
            name: "Archive".into(),
        });
        let harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.get_by_label_contains(
            "Só este computador é afetado: o drive sai da lista e o cache local dele é apagado. Os arquivos no Telegram ficam, e você pode importar o drive de novo.",
        );
    }

    fn delete_dialog(synced: bool, unsent: bool, linked: &[&str], wait: u64) -> TestUi {
        let mut state = logged_in_ui();
        state.model.prefs.lang = Some(crate::i18n::Lang::EnUs);
        state.model.dialog = Some(Dialog::DeleteDrive {
            drive: "a".into(),
            name: "Archive".into(),
            typed: "Archive".into(),
            info: Some(crate::model::DeleteInfo {
                synced,
                unsent,
                linked_folders: linked.iter().map(|f| (*f).to_owned()).collect(),
            }),
            ready_at: Some(state.model.now + std::time::Duration::from_secs(wait)),
            error: None,
        });
        state
    }

    #[test]
    fn the_delete_confirmation_says_what_is_lost() {
        let state = delete_dialog(true, true, &["/Photos", "/Docs"], 0);
        let harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.get_by_label_contains("for every device it is synced with");
        harness.get_by_label_contains("Files not sent yet are lost too.");
        harness.get_by_label_contains("stay on Telegram: /Photos, /Docs");

        let state = delete_dialog(false, false, &[], 0);
        let harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.get_by_label_contains("There is no undo.");
        for absent in ["every device", "Files not sent yet", "stay on Telegram:"] {
            assert_eq!(
                harness.query_all_by_label_contains(absent).count(),
                0,
                "{absent}"
            );
        }

        let state = pt(delete_dialog(true, true, &[], 0));
        let harness = harness_for(state, vec2(1_080.0, 1_100.0));
        harness.get_by_label_contains("em todos os aparelhos com que ele é sincronizado");
        harness.get_by_label_contains("Os arquivos que ainda não foram enviados também se perdem.");
    }

    #[test]
    fn the_delete_button_shows_its_countdown_and_unlocks() {
        let locked = harness_for(delete_dialog(false, false, &[], 3), vec2(1_080.0, 1_100.0));
        let button =
            locked.get_by_role_and_label(egui::accesskit::Role::Button, "Delete drive (3)");
        assert!(button.accesskit_node().is_disabled());

        let open = harness_for(delete_dialog(false, false, &[], 0), vec2(1_080.0, 1_100.0));
        let button = open.get_by_role_and_label(egui::accesskit::Role::Button, "Delete drive");
        assert!(!button.accesskit_node().is_disabled());
    }

    fn min_window_pt(page: Page, drives: Vec<DriveInfo>) -> Harness<'static, TestUi> {
        let mut state = pt(logged_in_ui());
        state.model.page = page;
        state.model.drives = drives;
        harness_for(state, vec2(860.0, 2_600.0))
    }

    /// Every card of the page ends on the same edge, inside the window's right gutter.
    fn assert_cards_keep_one_right_edge(harness: &Harness<'static, TestUi>) {
        let rights = page_card_rights(&harness.output().shapes);
        assert!(!rights.is_empty(), "no card was painted");
        let (min, max) = rights
            .iter()
            .fold((f32::MAX, 0.0_f32), |(a, b), r| (a.min(*r), b.max(*r)));
        assert!(max - min <= 1.0, "cards differ in width: {rights:?}");
        assert!(
            max <= 860.0 - theme::space::M - 10.0,
            "a card reaches the window edge: {rights:?}"
        );
    }

    /// Right edges of the page's own cards: those starting at the leftmost card edge (banners
    /// inside a card share the card radius but start further in).
    fn page_card_rights(shapes: &[egui::epaint::ClippedShape]) -> Vec<f32> {
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::epaint::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                egui::epaint::Shape::Rect(r)
                    if r.corner_radius == egui::CornerRadius::same(theme::CARD_RADIUS)
                        && r.rect.width() > 300.0 =>
                {
                    out.push(r.rect);
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        let left = out.iter().map(|r| r.left()).fold(f32::MAX, f32::min);
        out.iter()
            .filter(|r| r.left() <= left + 1.0)
            .map(|r| r.right())
            .collect()
    }

    fn troubled_drives() -> Vec<DriveInfo> {
        let mut partly = sample_drive("b", DriveState::Error);
        partly.partly_unmounted = true;
        let mut daily = sample_drive("c", DriveState::Mounted);
        daily.snapshot_daily_at = Some(540);
        vec![sample_drive("a", DriveState::Mounted), partly, daily]
    }

    #[test]
    fn a_warning_does_not_widen_the_drive_cards() {
        assert_cards_keep_one_right_edge(&min_window_pt(Page::Drives, troubled_drives()));
    }

    #[test]
    fn the_daily_time_row_does_not_widen_the_backup_cards() {
        assert_cards_keep_one_right_edge(&min_window_pt(Page::Backup, troubled_drives()));
    }

    #[test]
    fn the_transfer_cards_fit_the_minimum_window_in_portuguese() {
        let harness = min_window_pt(Page::Uploads, vec![sample_drive("a", DriveState::Mounted)]);
        assert_cards_keep_one_right_edge(&harness);
    }

    #[test]
    fn the_sidebar_is_translated_before_the_agent_answers() {
        let harness = harness_for(pt(logged_in_ui()), vec2(1_160.0, 780.0));
        harness.get_by_label("Agente iniciando");
        harness.get_by_label("ESPAÇO DE TRABALHO");
    }

    fn folder_route_harness(width: f32) -> Harness<'static, TestUi> {
        let mut state = pt(logged_in_ui());
        state.model.page = Page::Backup;
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        state.model.folder_channels.insert(
            "a".into(),
            vec![FolderChannelInfo {
                folder: "/Videos from the 2025 summer trip".into(),
                chat_id: 5,
                channel_id: 102,
                remote_file_count: 86,
                sync_state: FolderSyncState::Syncing,
            }],
        );
        harness_for(state, vec2(width, 2_000.0))
    }

    #[test]
    fn an_unloaded_channel_is_named_once() {
        let harness = folder_route_harness(1_160.0);
        harness.get_by_label_contains("· Canal 102 ·");
        assert_eq!(
            harness.query_all_by_label_contains("Canal Canal").count(),
            0
        );
    }

    #[test]
    fn a_long_folder_name_keeps_edit_beside_its_route() {
        for width in [860.0, 1_160.0] {
            let harness = folder_route_harness(width);
            let text = harness
                .get_by_label_contains("/Videos from the 2025")
                .rect();
            let edit = harness
                .get_by_role_and_label(egui::accesskit::Role::Button, "Editar")
                .rect();
            assert!(
                edit.left() >= text.right() && edit.center().y < text.bottom(),
                "{width}: Edit left its row: {text:?} {edit:?}"
            );
            assert!(edit.right() <= width, "{width}: {edit:?}");
        }
    }

    #[test]
    fn the_interface_scale_uses_a_decimal_comma_in_portuguese() {
        let mut state = pt(logged_in_ui());
        state.model.page = Page::Settings;
        let harness = harness_for(state, vec2(1_160.0, 2_000.0));
        assert!(
            harness.query_all_by_value("1,00").count() > 0,
            "the scale is not written with a comma"
        );
    }

    fn cancel_dialog_harness(lang: Lang) -> Harness<'static, TestUi> {
        let mut state = logged_in_ui();
        state.model.prefs.lang = Some(lang);
        state.model.page = Page::Uploads;
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        state.model.uploads.files.insert(
            ("a".into(), 7),
            telefs_ipc::protocol::UploadFileProgress {
                node: 7,
                publication_id: [3; 16],
                path: "/notes.txt".into(),
                name: "notes.txt".into(),
                size: 1_000,
                part_size_bytes: 1_000,
                total_parts: 1,
                confirmed_parts: 0,
                in_flight_parts: 1,
                started_at_ms: Some(0),
                finished_at_ms: None,
                bytes_sent: 0,
                state: telefs_ipc::protocol::UploadFileState::Sending,
                retries: 0,
                error: None,
            },
        );
        harness_for(state, vec2(1_160.0, 1_600.0))
    }

    fn click(harness: &mut Harness<'static, TestUi>, label: &str) {
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, label)
            .click();
        harness.run_steps(6);
    }

    fn cancel_requested(harness: &mut Harness<'static, TestUi>) -> bool {
        harness
            .state_mut()
            .model
            .take_requests()
            .iter()
            .any(|(_, request)| {
                matches!(
                    request,
                    telefs_ipc::protocol::RequestBody::CancelUploadExact { node: 7, .. }
                )
            })
    }

    #[test]
    fn cancelling_an_upload_asks_first_because_the_file_leaves_the_drive() {
        for (lang, cancel, title, keep, confirm, progress) in [
            (
                Lang::EnUs,
                "Cancel upload",
                "Cancel this upload?",
                "Keep the file",
                "Cancel and remove the file",
                "Cancelling...",
            ),
            (
                Lang::PtBr,
                "Cancelar envio",
                "Cancelar este envio?",
                "Manter o arquivo",
                "Cancelar e remover o arquivo",
                "Cancelando...",
            ),
        ] {
            let mut harness = cancel_dialog_harness(lang);
            click(&mut harness, cancel);
            assert!(!cancel_requested(&mut harness), "{lang:?}: sent unasked");
            harness.get_by_label(title);
            click(&mut harness, keep);
            assert!(!cancel_requested(&mut harness), "{lang:?}: sent on keep");
            assert_eq!(harness.query_all_by_label(title).count(), 0);

            click(&mut harness, cancel);
            click(&mut harness, confirm);
            assert!(cancel_requested(&mut harness), "{lang:?}: not sent");
            let button = harness.get_by_role_and_label(egui::accesskit::Role::Button, progress);
            assert!(button.accesskit_node().is_disabled(), "{lang:?}");
        }
    }

    #[test]
    fn the_daily_backup_time_is_applied_when_its_field_is_left() {
        let mut state = logged_in_ui();
        state.model.page = Page::Backup;
        state.model.prefs.lang = Some(Lang::EnUs);
        state.model.drives = vec![sample_drive("a", DriveState::Mounted)];
        state.model.drives[0].snapshot_daily_at = Some(9 * 60);
        let mut harness = harness_for(state, vec2(1_080.0, 1_600.0));
        harness
            .get_by_role_and_label(egui::accesskit::Role::TextInput, "Hour")
            .click();
        harness.run_steps(2);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness
            .get_by_role_and_label(egui::accesskit::Role::TextInput, "Hour")
            .type_text("15");
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(2);
        let sent: Vec<_> = harness
            .state()
            .actions
            .iter()
            .filter_map(|action| match action {
                Action::SetSnapshotInterval { daily_at, .. } => *daily_at,
                _ => None,
            })
            .collect();
        assert_eq!(sent, [15 * 60]);
    }

    #[test]
    fn settings_show_the_winfsp_folder_only_under_advanced() {
        const DIR: &str = r"C:\Program Files (x86)\WinFsp";
        let mut state = logged_in_ui();
        state.model.page = Page::Settings;
        state.model.prefs.lang = Some(Lang::EnUs);
        state.model.env.winfsp = WinFsp::Installed { dir: DIR.into() };
        let mut harness = harness_for(state, vec2(1_080.0, 1_600.0));
        harness.get_by_label("WinFsp ready");
        assert!(harness.query_by_label(DIR).is_none(), "path not collapsed");
        open_advanced(&mut harness);
        harness.get_by_label(DIR);
    }

    #[test]
    fn the_raw_start_error_of_a_known_reason_is_under_advanced() {
        let mut state = logged_in_ui();
        state.model.connection = Connection::Offline {
            reason: "The TeleFS agent is not running.".into(),
        };
        state.model.prefs.lang = Some(Lang::EnUs);
        state
            .model
            .handle(crate::backend::Incoming::AgentStartError(Some(
                telefs_ipc::start_error::StartError::new("logging_failed", "os error 5"),
            )));
        let mut harness = harness_for(state, vec2(1_080.0, 800.0));
        assert!(harness.query_by_label("Details: os error 5").is_none());
        open_advanced(&mut harness);
        harness.get_by_label("Details: os error 5");
    }

    #[test]
    fn the_empty_log_does_not_explain_the_refresh_button() {
        let mut state = logged_in_ui();
        state.model.page = Page::About;
        state.model.prefs.lang = Some(Lang::EnUs);
        let harness = harness_for(state, vec2(1_080.0, 1_600.0));
        harness.get_by_label("No log lines loaded.");
    }

    /// With the recommendation on top, the sign-in screen is taller than the smallest window.
    #[test]
    fn the_sign_in_screen_scrolls_to_its_end_in_the_smallest_window() {
        for lang in [Lang::EnUs, Lang::PtBr] {
            let mut state = logged_in_ui();
            state.model.prefs.lang = Some(lang);
            state.model.auth = Some(AuthInfo::LoggedOut);
            state.model.telegram_unreachable = true;
            state.model.proxy = Some(Default::default());
            let link = match lang {
                Lang::PtBr => "Configurações de proxy",
                _ => "Proxy settings",
            };
            let mut harness = harness_for(state, vec2(860.0, 620.0));
            harness.hover_at(egui::pos2(430.0, 500.0));
            harness.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -2_000.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            });
            harness.run_steps(20);
            let bottom = harness.get_by_label(link).rect().bottom();
            assert!(bottom <= 620.0, "{lang:?}: the link ends at {bottom}");
        }
    }

    fn speed_settings(
        lang: Lang,
        speed: Option<telefs_ipc::speed::SpeedSettings>,
    ) -> Harness<'static, TestUi> {
        let mut state = logged_in_ui();
        state.model.prefs.lang = Some(lang);
        state.model.page = Page::Settings;
        state.model.speed = speed;
        harness_for(state, vec2(1_080.0, 2_000.0))
    }

    fn upload_on() -> telefs_ipc::speed::SpeedSettings {
        let mut speed = telefs_ipc::speed::SpeedSettings::default();
        speed.upload.on = true;
        speed
    }

    fn type_upload_limit(harness: &mut Harness<'static, TestUi>, text: &str) {
        let role = egui::accesskit::Role::TextInput;
        harness.get_by_role_and_label(role, "Upload limit").click();
        harness.run_steps(2);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness
            .get_by_role_and_label(role, "Upload limit")
            .type_text(text);
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(4);
    }

    fn limits_asked(harness: &Harness<'static, TestUi>) -> Vec<telefs_ipc::speed::SpeedSettings> {
        harness
            .state()
            .actions
            .iter()
            .filter_map(|action| match action {
                Action::SetSpeedLimits(speed) => Some(*speed),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_speed_limit_is_a_switch_and_a_typed_number_with_its_unit() {
        for (lang, title, switch, field) in [
            (
                Lang::EnUs,
                "Speed limit",
                "Limit upload speed",
                "Upload limit",
            ),
            (
                Lang::PtBr,
                "Limite de velocidade",
                "Limitar a velocidade de envio",
                "Limite de envio",
            ),
        ] {
            let harness = speed_settings(lang, Some(upload_on()));
            harness.get_by_label(title);
            harness.get_by_role_and_label(egui::accesskit::Role::Switch, switch);
            harness.get_by_role_and_label(egui::accesskit::Role::TextInput, field);
            assert_eq!(harness.query_all_by_label("MB/s").count(), 2, "{lang:?}");
        }
    }

    #[test]
    fn a_typed_speed_limit_is_sent_in_bytes() {
        let mut harness = speed_settings(Lang::EnUs, Some(upload_on()));
        type_upload_limit(&mut harness, "2,5");
        let mut wanted = upload_on();
        wanted.upload.bytes_per_sec = 2_500_000;
        assert_eq!(limits_asked(&harness), vec![wanted]);
    }

    #[test]
    fn an_unusable_speed_limit_says_why_and_changes_nothing() {
        for (typed, why) in [
            ("0", "The lowest limit is 0.1 MB/s."),
            ("-1", "The lowest limit is 0.1 MB/s."),
            ("999999", "The highest limit is 10000 MB/s."),
            ("fast", "Type a number of MB/s."),
        ] {
            let mut harness = speed_settings(Lang::EnUs, Some(upload_on()));
            type_upload_limit(&mut harness, typed);
            harness.get_by_label(why);
            assert_eq!(limits_asked(&harness), vec![], "{typed}");
        }
    }

    #[test]
    fn the_switch_turns_a_speed_limit_on() {
        let mut harness = speed_settings(Lang::EnUs, Some(Default::default()));
        harness
            .get_by_role_and_label(egui::accesskit::Role::Switch, "Limit upload speed")
            .click();
        harness.run_steps(4);
        assert_eq!(limits_asked(&harness), vec![upload_on()]);
    }

    #[test]
    fn an_agent_without_speed_limits_shows_none() {
        let harness = speed_settings(Lang::EnUs, None);
        assert!(harness.query_by_label("Speed limit").is_none());
    }
}
