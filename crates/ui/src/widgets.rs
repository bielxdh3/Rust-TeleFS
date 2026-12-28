//! Small, consistent building blocks. Every interactive piece here sets its own accessible name
//! (AccessKit), draws a visible focus ring and honours `ui.is_enabled()`.

use crate::theme::{CARD_RADIUS, ICONS, Palette, RADIUS, SEMIBOLD, space};
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, Response, RichText,
    Role, Sense, Stroke, StrokeKind, TextStyle, Ui, Vec2, WidgetInfo, vec2,
};

/// Icon glyphs (Segoe Fluent Icons; the same code points exist in Segoe MDL2 Assets).
pub mod icon {
    pub const ADD: &str = "\u{E710}";
    pub const CLOSE: &str = "\u{E711}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const LOCK: &str = "\u{E72E}";
    pub const UNLOCK: &str = "\u{E785}";
    pub const DELETE: &str = "\u{E74D}";
    pub const COPY: &str = "\u{E8C8}";
    pub const INFO: &str = "\u{E946}";
    pub const WARNING: &str = "\u{E7BA}";
    pub const ERROR: &str = "\u{E783}";
    pub const DONE: &str = "\u{E930}";
    pub const SYNC: &str = "\u{E895}";
    pub const UPLOAD: &str = "\u{E898}";
    pub const FOLDER_OPEN: &str = "\u{E838}";
    pub const DRIVE: &str = "\u{EDA2}";
    pub const CLOUD: &str = "\u{E753}";
    pub const PHONE: &str = "\u{E717}";
    pub const QR: &str = "\u{ED14}";
    pub const ACCOUNT: &str = "\u{E77B}";
    pub const POWER: &str = "\u{E7E8}";
    pub const HISTORY: &str = "\u{E81C}";
    pub const BACK: &str = "\u{E72B}";
    pub const PLAY: &str = "\u{E768}";
    pub const STOP: &str = "\u{E71A}";
    pub const SHIELD: &str = "\u{EA18}";
    pub const KEY: &str = "\u{E8D7}";
    pub const LINK: &str = "\u{E71B}";
    pub const DOCUMENT: &str = "\u{E8A5}";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Danger,
    /// Borderless, for toolbars and low-emphasis actions.
    Ghost,
}

/// Status colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

impl Tone {
    pub fn colors(self, p: &Palette) -> (Color32, Color32) {
        match self {
            Tone::Neutral => (p.muted, p.surface_alt),
            Tone::Accent => (p.accent, p.accent_soft),
            Tone::Success => (p.success, p.success_soft),
            Tone::Warning => (p.warning, p.warning_soft),
            Tone::Danger => (p.danger, p.danger_soft),
        }
    }
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ICONS.into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

fn focus_ring(ui: &Ui, resp: &Response, radius: u8) {
    if resp.has_focus() {
        let p = Palette::current(ui.ctx());
        ui.painter().rect_stroke(
            resp.rect.expand(2.0),
            CornerRadius::same(radius.saturating_add(2)),
            Stroke::new(2.0, p.focus),
            StrokeKind::Outside,
        );
    }
}

/// A button with an optional leading icon. `label` is also its accessible name.
pub fn button(ui: &mut Ui, kind: Kind, icon: Option<&str>, label: &str, enabled: bool) -> Response {
    let label = crate::i18n::tr(label);
    let label: &str = &label;
    let enabled = enabled && ui.is_enabled();
    let p = Palette::current(ui.ctx());
    let font = TextStyle::Button.resolve(ui.style());
    let painter = ui.painter().clone();
    let text = painter.layout_no_wrap(label.to_owned(), font.clone(), Color32::PLACEHOLDER);
    let glyph = icon.map(|g| {
        painter.layout_no_wrap(
            g.to_owned(),
            icon_font(font.size + 1.0),
            Color32::PLACEHOLDER,
        )
    });
    let pad = ui.spacing().button_padding;
    let gap = if glyph.is_some() && !label.is_empty() {
        space::S
    } else {
        0.0
    };
    let gw = glyph.as_ref().map_or(0.0, |g| g.size().x);
    let size = vec2(
        pad.x * 2.0 + gw + gap + text.size().x,
        (text.size().y + pad.y * 2.0).max(ui.spacing().interact_size.y),
    );
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        let hot = enabled && resp.hovered();
        let down = enabled && resp.is_pointer_button_down_on();
        let (fill, stroke, fg) = match kind {
            Kind::Primary => (
                if down {
                    p.accent.gamma_multiply(0.85)
                } else if hot {
                    p.accent.gamma_multiply(0.92)
                } else {
                    p.accent
                },
                Stroke::NONE,
                p.on_accent,
            ),
            Kind::Secondary => (
                if hot || down {
                    p.accent_soft
                } else {
                    p.surface
                },
                Stroke::new(1.0, if hot { p.accent } else { p.border }),
                p.text,
            ),
            Kind::Danger => (
                if hot || down {
                    p.danger_soft
                } else {
                    p.surface
                },
                Stroke::new(1.0, if hot { p.danger } else { p.border }),
                p.danger,
            ),
            Kind::Ghost => (
                if hot || down {
                    p.surface_alt
                } else {
                    Color32::TRANSPARENT
                },
                Stroke::NONE,
                p.text,
            ),
        };
        let (fill, fg) = if enabled {
            (fill, fg)
        } else {
            (
                if kind == Kind::Ghost {
                    Color32::TRANSPARENT
                } else {
                    p.surface_alt
                },
                p.muted,
            )
        };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS),
            fill,
            if enabled {
                stroke
            } else {
                Stroke::new(1.0, p.border)
            },
            StrokeKind::Inside,
        );
        let mut x = rect.left() + pad.x;
        if let Some(g) = glyph {
            let y = rect.center().y - g.size().y / 2.0;
            let w = g.size().x;
            painter.galley(egui::pos2(x, y), g, fg);
            x += w + gap;
        }
        let y = rect.center().y - text.size().y / 2.0;
        painter.galley(egui::pos2(x, y), text, fg);
        focus_ring(ui, &resp, RADIUS);
    }
    resp
}

/// A square icon-only button; `label` is its tooltip and accessible name.
pub fn icon_button(ui: &mut Ui, glyph: &str, label: &str, enabled: bool) -> Response {
    let label = crate::i18n::tr(label);
    let label: &str = &label;
    let enabled = enabled && ui.is_enabled();
    let p = Palette::current(ui.ctx());
    let side = ui.spacing().interact_size.y;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        let hot = enabled && resp.hovered();
        if hot {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(RADIUS), p.surface_alt);
        }
        let fg = if enabled { p.text } else { p.muted };
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            icon_font(16.0),
            fg,
        );
        focus_ring(ui, &resp, RADIUS);
    }
    resp.on_hover_text(label)
}

/// A text link that runs an action (URLs are opened by the platform layer).
pub fn link(ui: &mut Ui, label: &str) -> Response {
    let label = crate::i18n::tr(label);
    let label: &str = &label;
    let p = Palette::current(ui.ctx());
    let font = TextStyle::Body.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, label));
    if ui.is_rect_visible(rect) {
        let color = p.accent;
        ui.painter().galley(rect.min, galley, color);
        if resp.hovered() || resp.has_focus() {
            ui.painter()
                .hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, color));
        }
        focus_ring(ui, &resp, 2);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// A surface for one group of content.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = Palette::current(ui.ctx());
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A coloured status pill with a dot; announced as a label.
pub fn badge(ui: &mut Ui, text: &str, tone: Tone) -> Response {
    let text = crate::i18n::tr(text);
    let text: &str = &text;
    let p = Palette::current(ui.ctx());
    let (fg, bg) = tone.colors(p);
    let font = FontId::new(12.5, FontFamily::Name(SEMIBOLD.into()));
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER);
    let size = vec2(galley.size().x + 26.0, galley.size().y + 6.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(u8::MAX), bg);
        painter.circle_filled(egui::pos2(rect.left() + 10.0, rect.center().y), 3.5, fg);
        painter.galley(
            egui::pos2(rect.left() + 18.0, rect.center().y - galley.size().y / 2.0),
            galley,
            fg,
        );
    }
    resp
}

/// A horizontal meter; `label` and the percentage are announced.
pub fn meter(ui: &mut Ui, fraction: f32, tone: Tone, width: f32, label: &str) -> Response {
    let label = crate::i18n::tr(label);
    let label: &str = &label;
    let p = Palette::current(ui.ctx());
    let (fg, _) = tone.colors(p);
    let fraction = fraction.clamp(0.0, 1.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    resp.widget_info(|| WidgetInfo {
        value: Some(f64::from(fraction) * 100.0),
        ..WidgetInfo::labeled(Role::ProgressIndicator, true, label)
    });
    if ui.is_rect_visible(rect) {
        let r = CornerRadius::same(3);
        ui.painter().rect_filled(rect, r, p.surface_alt);
        if fraction > 0.0 {
            let mut fill = rect;
            fill.set_width((rect.width() * fraction).max(6.0));
            ui.painter().rect_filled(fill, r, fg);
        }
    }
    resp
}

/// An on/off switch with its label (and optional description) on the left.
pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str, description: Option<&str>) -> Response {
    let label = crate::i18n::tr(label);
    let label: &str = &label;
    let p = Palette::current(ui.ctx());
    let mut out = None;
    ui.horizontal(|ui| {
        let switch = vec2(40.0, 22.0);
        let text_w = (ui.available_width() - switch.x - space::M).max(80.0);
        ui.allocate_ui_with_layout(vec2(text_w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(text_w);
            ui.label(RichText::new(label).color(p.text));
            if let Some(d) = description {
                ui.label(RichText::new(crate::i18n::tr(d)).small().color(p.muted));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let enabled = ui.is_enabled();
            let (rect, mut resp) = ui.allocate_exact_size(
                switch,
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            if resp.clicked() {
                *on = !*on;
                resp.mark_changed();
            }
            let state = *on;
            resp.widget_info(|| WidgetInfo::selected(Role::Switch, enabled, state, label));
            if ui.is_rect_visible(rect) {
                let t = ui.ctx().animate_bool_responsive(resp.id, state);
                let track = if state { p.accent } else { p.surface_alt };
                let border = if state { p.accent } else { p.muted };
                ui.painter().rect(
                    rect,
                    CornerRadius::same(u8::MAX),
                    track,
                    Stroke::new(1.0, border),
                    StrokeKind::Inside,
                );
                let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
                let knob = if state { p.on_accent } else { p.muted };
                ui.painter()
                    .circle_filled(egui::pos2(x, rect.center().y), 7.0, knob);
                focus_ring(ui, &resp, u8::MAX / 2);
            }
            out = Some(resp);
        });
    });
    out.expect("the switch is always drawn")
}

/// A labelled single-line text field; the label is tied to the field for screen readers.
pub fn field(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    masked: bool,
    max_chars: usize,
) -> Response {
    let label = crate::i18n::tr(label);
    let label: &str = &label;
    let hint = crate::i18n::tr(hint);
    let hint: &str = &hint;
    let p = Palette::current(ui.ctx());
    let l = ui.label(RichText::new(label).color(p.muted).small());
    let edit = egui::TextEdit::singleline(value)
        .hint_text(hint)
        .password(masked)
        .char_limit(max_chars)
        .desired_width(f32::INFINITY)
        .margin(Margin::symmetric(10, 7));
    ui.add(edit).labelled_by(l.id)
}

pub fn muted(ui: &mut Ui, text: impl Into<String>) -> Response {
    let p = Palette::current(ui.ctx());
    let text = text.into();
    ui.label(RichText::new(crate::i18n::tr(&text)).color(p.muted))
}

pub fn small_muted(ui: &mut Ui, text: impl Into<String>) -> Response {
    let p = Palette::current(ui.ctx());
    let text = text.into();
    ui.label(RichText::new(crate::i18n::tr(&text)).small().color(p.muted))
}

pub fn title(ui: &mut Ui, text: &str, size: f32) -> Response {
    let text = crate::i18n::tr(text);
    let text: &str = &text;
    let p = Palette::current(ui.ctx());
    ui.label(RichText::new(text).font(semibold(size)).color(p.text))
}

/// A tinted inline message (warning, error, information) with optional actions underneath.
pub fn banner(
    ui: &mut Ui,
    tone: Tone,
    glyph: &str,
    heading: &str,
    body: &str,
    actions: impl FnOnce(&mut Ui),
) {
    let heading = crate::i18n::tr(heading);
    let heading: &str = &heading;
    let body = crate::i18n::tr(body);
    let body: &str = &body;
    let p = Palette::current(ui.ctx());
    let (fg, bg) = tone.colors(p);
    let response = Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, fg.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(glyph).font(icon_font(18.0)).color(fg));
                ui.vertical(|ui| {
                    ui.label(RichText::new(heading).font(semibold(14.5)).color(p.text));
                    if !body.is_empty() {
                        ui.label(RichText::new(body).color(p.text));
                    }
                    ui.add_space(space::XS);
                    ui.horizontal_wrapped(actions);
                });
            });
        });
    response
        .response
        .widget_info(|| WidgetInfo::labeled(Role::Status, true, heading));
}

/// The square brand mark (cloud on accent).
const LOGO_DARK: egui::Color32 = egui::Color32::from_rgb(0x0E, 0x0F, 0x14);
const LOGO_LIGHT_BLUE: egui::Color32 = egui::Color32::from_rgb(0x2A, 0xAB, 0xEE);
const LOGO_DEEP_BLUE: egui::Color32 = egui::Color32::from_rgb(0x00, 0x77, 0xCC);

/// The TeleFS logo (`distribution/icons/telefs.svg`, a 128-unit square) as vector shapes.
fn logo_shapes(rect: egui::Rect) -> Vec<egui::Shape> {
    let k = rect.width() / 128.0;
    let at = |x: f32, y: f32| rect.min + Vec2::new(x * k, y * k);
    let center = at(64.0, 64.0);
    let polygon = |points: &[(f32, f32)], fill: egui::Color32| {
        egui::Shape::convex_polygon(
            points.iter().map(|&(x, y)| at(x, y)).collect(),
            fill,
            egui::Stroke::NONE,
        )
    };
    let mut shapes = vec![egui::Shape::rect_filled(
        rect,
        CornerRadius::same((28.0 * k).round() as u8),
        LOGO_DARK,
    )];
    for degrees in [0.0_f32, 45.0, 90.0, 135.0] {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let tooth =
            [(56.0, 16.0), (72.0, 16.0), (72.0, 112.0), (56.0, 112.0)].map(|(x, y): (f32, f32)| {
                let (dx, dy) = (x - 64.0, y - 64.0);
                (64.0 + dx * cos - dy * sin, 64.0 + dx * sin + dy * cos)
            });
        shapes.push(polygon(&tooth, egui::Color32::WHITE));
    }
    shapes.push(egui::Shape::circle_filled(
        center,
        39.0 * k,
        egui::Color32::WHITE,
    ));
    shapes.push(egui::Shape::circle_filled(center, 27.0 * k, LOGO_DARK));
    // The plane outline is concave, so it is split into two convex wings.
    shapes.push(polygon(
        &[(41.0, 64.0), (85.0, 46.0), (76.0, 55.0), (52.0, 69.0)],
        LOGO_LIGHT_BLUE,
    ));
    shapes.push(polygon(
        &[(85.0, 46.0), (72.0, 84.0), (59.0, 74.0), (76.0, 55.0)],
        LOGO_LIGHT_BLUE,
    ));
    shapes.push(polygon(
        &[(52.0, 69.0), (76.0, 55.0), (59.0, 74.0), (55.0, 81.0)],
        LOGO_DEEP_BLUE,
    ));
    shapes
}

pub fn brand_mark(ui: &mut Ui, side: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, crate::i18n::tr("TeleFS logo")));
    ui.painter().extend(logo_shapes(rect));
    resp
}

#[cfg(test)]
mod brand_mark_tests {
    use super::*;

    #[test]
    fn brand_mark_matches_the_logo_svg() {
        let svg = include_str!("../../../distribution/icons/telefs.svg");
        for fragment in [
            r#"viewBox="0 0 128 128""#,
            r##"rx="28" fill="#0E0F14""##,
            r#"x="56" y="16" width="16" height="96""#,
            r#"r="39""#,
            r##"r="27" fill="#0E0F14""##,
            r##"d="M41 64 L85 46 L72 84 L59 74 L76 55 L52 69 Z" fill="#2AABEE""##,
            r##"d="M52 69 L76 55 L59 74 L55 81 Z" fill="#0077CC""##,
        ] {
            assert!(
                svg.contains(fragment),
                "the SVG changed; update logo_shapes: {fragment}"
            );
        }
        let hex = |c: egui::Color32| format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b());
        for color in [LOGO_DARK, LOGO_LIGHT_BLUE, LOGO_DEEP_BLUE] {
            assert!(svg.contains(&hex(color)), "{} not in the SVG", hex(color));
        }
    }

    #[test]
    fn brand_mark_draws_the_gear_and_paper_plane_logo() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::splat(128.0));
        let shapes = logo_shapes(rect);
        let colors: Vec<egui::Color32> = shapes
            .iter()
            .filter_map(|shape| match shape {
                egui::Shape::Path(path) => Some(path.fill),
                egui::Shape::Circle(circle) => Some(circle.fill),
                egui::Shape::Rect(rect) => Some(rect.fill),
                _ => None,
            })
            .collect();
        for color in [
            LOGO_DARK,
            egui::Color32::WHITE,
            LOGO_LIGHT_BLUE,
            LOGO_DEEP_BLUE,
        ] {
            assert!(colors.contains(&color), "missing logo color {color:?}");
        }
        assert!(
            !shapes
                .iter()
                .any(|shape| matches!(shape, egui::Shape::Text(_))),
            "the logo is drawn, not a font glyph"
        );
    }
}
