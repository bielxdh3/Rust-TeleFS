//! Design tokens and their mapping onto egui's style, for the light and the dark theme.
//!
//! Colour pairs were picked for WCAG AA contrast: body and muted text reach at least 4.5:1 on
//! every surface they are drawn on, and the focus ring at least 3:1 against its background.

use crate::settings::{AccentChoice, ThemeChoice};
use egui::{
    Color32, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, Style, TextStyle, Theme,
    ThemePreference, Visuals,
};

/// The named font family used for headings and emphasis (Segoe UI Semibold when available).
pub const SEMIBOLD: &str = "semibold";
/// The icon font family (Segoe Fluent Icons / Segoe MDL2 Assets).
pub const ICONS: &str = "icons";

/// Spacing scale (points).
pub mod space {
    pub const XS: f32 = 4.0;
    pub const S: f32 = 8.0;
    pub const M: f32 = 12.0;
    pub const L: f32 = 16.0;
    pub const XL: f32 = 24.0;
    pub const XXL: f32 = 32.0;
}

pub const RADIUS: u8 = 6;
pub const CARD_RADIUS: u8 = 10;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub surface_alt: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub on_accent: Color32,
    pub success: Color32,
    pub success_soft: Color32,
    pub warning: Color32,
    pub warning_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub focus: Color32,
}

pub const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(0xF4, 0xF6, 0xFA),
    surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    surface_alt: Color32::from_rgb(0xEB, 0xEE, 0xF4),
    border: Color32::from_rgb(0xD5, 0xDA, 0xE3),
    text: Color32::from_rgb(0x16, 0x1A, 0x22),
    muted: Color32::from_rgb(0x55, 0x5E, 0x6E),
    accent: Color32::from_rgb(0x34, 0x54, 0xD1),
    accent_soft: Color32::from_rgb(0xE4, 0xE9, 0xFB),
    on_accent: Color32::WHITE,
    success: Color32::from_rgb(0x1B, 0x7A, 0x4B),
    success_soft: Color32::from_rgb(0xE1, 0xF3, 0xE8),
    warning: Color32::from_rgb(0x95, 0x55, 0x06),
    warning_soft: Color32::from_rgb(0xFC, 0xF0, 0xDB),
    danger: Color32::from_rgb(0xB8, 0x32, 0x28),
    danger_soft: Color32::from_rgb(0xFB, 0xE6, 0xE4),
    focus: Color32::from_rgb(0x34, 0x54, 0xD1),
};

pub const DARK: Palette = Palette {
    bg: Color32::from_rgb(0x0E, 0x11, 0x16),
    surface: Color32::from_rgb(0x17, 0x1B, 0x22),
    surface_alt: Color32::from_rgb(0x1F, 0x24, 0x2D),
    border: Color32::from_rgb(0x2E, 0x35, 0x41),
    text: Color32::from_rgb(0xE8, 0xEB, 0xF1),
    muted: Color32::from_rgb(0xA0, 0xA9, 0xB9),
    accent: Color32::from_rgb(0x82, 0x99, 0xF8),
    accent_soft: Color32::from_rgb(0x22, 0x2A, 0x4A),
    on_accent: Color32::from_rgb(0x0B, 0x0E, 0x14),
    success: Color32::from_rgb(0x55, 0xC7, 0x90),
    success_soft: Color32::from_rgb(0x14, 0x30, 0x24),
    warning: Color32::from_rgb(0xF0, 0xB4, 0x5E),
    warning_soft: Color32::from_rgb(0x33, 0x27, 0x10),
    danger: Color32::from_rgb(0xF2, 0x7A, 0x70),
    danger_soft: Color32::from_rgb(0x3A, 0x1B, 0x19),
    focus: Color32::from_rgb(0xA3, 0xB5, 0xFF),
};

const fn tinted(base: Palette, accent: u32, soft: u32) -> Palette {
    const fn rgb(c: u32) -> Color32 {
        Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
    }
    Palette {
        accent: rgb(accent),
        accent_soft: rgb(soft),
        focus: rgb(accent),
        ..base
    }
}

static LIGHT_GREEN: Palette = tinted(LIGHT, 0x17713F, 0xE0F2E8);
static LIGHT_PURPLE: Palette = tinted(LIGHT, 0x7040C0, 0xEEE6FA);
static LIGHT_ORANGE: Palette = tinted(LIGHT, 0x9A4B00, 0xFBEADB);
static DARK_GREEN: Palette = tinted(DARK, 0x6FD29A, 0x17382A);
static DARK_PURPLE: Palette = tinted(DARK, 0xB79BF2, 0x312450);
static DARK_ORANGE: Palette = tinted(DARK, 0xF0A35C, 0x45301C);

fn accent_id() -> egui::Id {
    egui::Id::unique("telefs-accent")
}

/// The accent [`apply`] and [`Palette::current`] use from now on.
pub fn set_accent(ctx: &egui::Context, accent: AccentChoice) {
    ctx.data_mut(|d| d.insert_temp(accent_id(), accent));
}

fn accent(ctx: &egui::Context) -> AccentChoice {
    ctx.data(|d| d.get_temp(accent_id())).unwrap_or_default()
}

impl Palette {
    fn tinted_for(theme: Theme, accent: AccentChoice) -> &'static Palette {
        match (theme, accent) {
            (_, AccentChoice::Blue) => Self::of(theme),
            (Theme::Light, AccentChoice::Green) => &LIGHT_GREEN,
            (Theme::Light, AccentChoice::Purple) => &LIGHT_PURPLE,
            (Theme::Light, AccentChoice::Orange) => &LIGHT_ORANGE,
            (Theme::Dark, AccentChoice::Green) => &DARK_GREEN,
            (Theme::Dark, AccentChoice::Purple) => &DARK_PURPLE,
            (Theme::Dark, AccentChoice::Orange) => &DARK_ORANGE,
        }
    }

    pub fn of(theme: Theme) -> &'static Palette {
        match theme {
            Theme::Light => &LIGHT,
            Theme::Dark => &DARK,
        }
    }

    /// The palette of the theme the context currently shows.
    pub fn current(ctx: &egui::Context) -> &'static Palette {
        Self::tinted_for(ctx.theme(), accent(ctx))
    }
}

/// Install both styles and select the preferred theme and zoom.
pub fn apply(ctx: &egui::Context, choice: ThemeChoice, zoom: f32) {
    let accent = accent(ctx);
    let light = Palette::tinted_for(Theme::Light, accent);
    let dark = Palette::tinted_for(Theme::Dark, accent);
    ctx.set_style_of(Theme::Light, style(light, false));
    ctx.set_style_of(Theme::Dark, style(dark, true));
    ctx.set_theme(match choice {
        ThemeChoice::System => ThemePreference::System,
        ThemeChoice::Light => ThemePreference::Light,
        ThemeChoice::Dark => ThemePreference::Dark,
    });
    if (ctx.zoom_factor() - zoom).abs() > f32::EPSILON {
        ctx.set_zoom_factor(zoom);
    }
}

fn style(p: &Palette, dark: bool) -> Style {
    let mut s = Style {
        text_styles: [
            (
                TextStyle::Small,
                FontId::new(12.5, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(14.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(22.0, FontFamily::Name(SEMIBOLD.into())),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
        ]
        .into(),
        ..Style::default()
    };

    let sp = &mut s.spacing;
    sp.item_spacing = egui::vec2(space::S, space::S);
    sp.button_padding = egui::vec2(14.0, 7.0);
    sp.interact_size = egui::vec2(36.0, 32.0);
    sp.window_margin = Margin::same(20);
    sp.menu_margin = Margin::same(8);
    sp.indent = 18.0;
    sp.text_edit_width = 280.0;

    let mut v = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.dark_mode = dark;
    v.override_text_color = None;
    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(CARD_RADIUS);
    v.window_shadow = Shadow {
        offset: [0, 8],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 140 } else { 40 }),
    };
    v.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 120 } else { 32 }),
    };
    v.menu_corner_radius = CornerRadius::same(RADIUS);
    v.faint_bg_color = p.surface_alt;
    v.extreme_bg_color = p.surface;
    v.text_edit_bg_color = Some(p.surface);
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(2.0, p.focus);
    v.text_cursor.stroke = Stroke::new(2.0, p.accent);

    let r = CornerRadius::same(RADIUS);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.surface;
    w.noninteractive.weak_bg_fill = p.surface;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = r;

    w.inactive.bg_fill = p.surface_alt;
    w.inactive.weak_bg_fill = p.surface_alt;
    w.inactive.bg_stroke = Stroke::new(1.0, p.border);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.inactive.corner_radius = r;

    w.hovered.bg_fill = p.accent_soft;
    w.hovered.weak_bg_fill = p.accent_soft;
    w.hovered.bg_stroke = Stroke::new(1.0, p.accent);
    w.hovered.fg_stroke = Stroke::new(1.5, p.text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;

    // egui draws focused widgets with the `active` look: make it an unmistakable focus ring.
    w.active.bg_fill = p.accent_soft;
    w.active.weak_bg_fill = p.accent_soft;
    w.active.bg_stroke = Stroke::new(2.0, p.focus);
    w.active.fg_stroke = Stroke::new(2.0, p.text);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;

    w.open = w.active;
    s.visuals = v;
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance.
    fn lum(c: Color32) -> f64 {
        let ch = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn text_meets_wcag_aa_on_every_surface() {
        for p in [&LIGHT, &DARK] {
            for bg in [p.bg, p.surface, p.surface_alt] {
                assert!(contrast(p.text, bg) >= 7.0, "{p:?}");
                assert!(contrast(p.muted, bg) >= 4.5, "muted on {bg:?}");
                assert!(contrast(p.accent, bg) >= 4.5, "accent text on {bg:?}");
                assert!(contrast(p.focus, bg) >= 3.0, "focus ring on {bg:?}");
            }
            assert!(contrast(p.on_accent, p.accent) >= 4.5, "button label");
            for (fg, soft) in [
                (p.success, p.success_soft),
                (p.warning, p.warning_soft),
                (p.danger, p.danger_soft),
                (p.accent, p.accent_soft),
            ] {
                assert!(contrast(fg, soft) >= 4.5, "{fg:?} on {soft:?}");
            }
            assert!(contrast(p.danger, p.surface) >= 4.5);
            assert!(contrast(p.success, p.surface) >= 4.5);
            assert!(contrast(p.warning, p.surface) >= 4.5);
        }
    }

    #[test]
    fn every_accent_is_readable_and_is_the_one_shown() {
        use crate::settings::AccentChoice::{Blue, Green, Orange, Purple};
        let ctx = egui::Context::default();
        let mut seen = Vec::new();
        for accent in [Green, Purple, Orange, Blue] {
            set_accent(&ctx, accent);
            for choice in [ThemeChoice::Light, ThemeChoice::Dark] {
                apply(&ctx, choice, 1.0);
                ctx.run_ui(egui::RawInput::default(), |_| {})
                    .drop_without_applying_deltas();
                let p = Palette::current(&ctx);
                for bg in [p.bg, p.surface, p.surface_alt, p.accent_soft] {
                    assert!(contrast(p.accent, bg) >= 4.5, "{accent:?} on {bg:?}");
                }
                for bg in [p.bg, p.surface, p.surface_alt] {
                    assert!(contrast(p.focus, bg) >= 3.0, "{accent:?} focus on {bg:?}");
                }
                assert!(contrast(p.on_accent, p.accent) >= 4.5, "{accent:?} label");
                assert_eq!(ctx.style_of(ctx.theme()).visuals.hyperlink_color, p.accent);
                assert!(!seen.contains(&p.accent), "{accent:?} looks like another");
                seen.push(p.accent);
            }
        }
    }

    #[test]
    fn applying_a_choice_sets_the_theme_and_zoom() {
        let ctx = egui::Context::default();
        apply(&ctx, ThemeChoice::Dark, 1.25);
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .drop_without_applying_deltas();
        assert_eq!(ctx.theme(), Theme::Dark);
        assert_eq!(ctx.zoom_factor(), 1.25);
        apply(&ctx, ThemeChoice::Light, 1.0);
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .drop_without_applying_deltas();
        assert_eq!(ctx.theme(), Theme::Light);
        assert_eq!(
            ctx.style_of(Theme::Light).visuals.panel_fill,
            LIGHT.bg,
            "our palette, not egui's"
        );
    }
}
