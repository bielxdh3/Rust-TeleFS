//! The versions window: the drive's settings, then the list.

use super::*;
use crate::model::VersionsView;
use telefs_ipc::protocol::{VERSIONS_PAGE, VersionItem};

/// The largest number the fields take, as on the phone.
const MOST: u32 = 999_999;

/// [`VersionsView::ask`]: the version waiting for a yes, and whether to restore it.
type Ask = Option<(u64, bool)>;

pub(super) fn dialog(
    ui: &mut egui::Ui,
    view: &mut VersionsView,
    busy: bool,
    show_change: bool,
    actions: &mut Vec<Action>,
) {
    if view.unsupported {
        widgets::muted(
            ui,
            "The TeleFS agent that is running is older and has no earlier versions. Stop it and open TeleFS again.",
        );
        return;
    }
    // the page shown last, and what was being asked: the scroll and the keyboard follow them
    let paged = ui.scope_id().with("versions-page");
    let asking = ui.scope_id().with("versions-asking");
    if view.saved.is_none() || view.list.is_none() {
        ui.data_mut(|data| data.remove_temp::<u64>(paged));
    }
    let Some(saved) = view.saved else {
        widgets::muted(ui, "Loading…");
        return;
    };
    let draft = &mut view.draft;
    widgets::toggle(ui, &mut draft.on, "Keep earlier versions", None);
    if draft.on {
        number_row(ui, "Versions per file", &mut draft.per_file, 1, "versions");
        number_row(
            ui,
            "Time between versions",
            &mut draft.minutes_apart,
            0,
            "minutes",
        );
        number_row(ui, "Keep them for", &mut draft.days, 1, "days");
        advanced(ui, |ui| {
            widgets::toggle(ui, &mut draft.include_log, "Include .log files", None);
            widgets::toggle(
                ui,
                &mut draft.include_temp,
                "Include .tmp and .temp files",
                None,
            );
            let mut show = show_change;
            if widgets::toggle(ui, &mut show, "Show the size difference", None).changed() {
                actions.push(Action::SetShowVersionChange(show));
            }
        });
    }
    // said at the moment of the choice
    if draft.on && !saved.on {
        ui.add_space(theme::space::S);
        widgets::banner(
            ui,
            widgets::Tone::Warning,
            widgets::icon::WARNING,
            "The recycle bin can fill up fast with earlier versions.",
            "",
            |_| {},
        );
    }
    if *draft != saved {
        ui.add_space(theme::space::S);
        if widgets::button(ui, widgets::Kind::Primary, None, "Save", !busy).clicked() {
            actions.push(Action::SaveVersionSettings);
        }
    }
    ui.add_space(theme::space::S);
    ui.separator();
    ui.add_space(theme::space::S);
    let Some(list) = &view.list else {
        widgets::muted(ui, "Loading…");
        return;
    };
    if list.total == 0 {
        widgets::muted(ui, "No earlier versions.");
        return;
    }
    let before = ui.data(|data| data.get_temp::<u64>(paged));
    if before.is_some_and(|offset| offset != list.offset) {
        ui.scroll_to_cursor(Some(Align::TOP));
    }
    let asked = ui
        .data(|data| data.get_temp::<Option<(u64, bool)>>(asking))
        .flatten();
    ui.data_mut(|data| {
        data.insert_temp(paged, list.offset);
        data.insert_temp(asking, view.ask);
    });
    for entry in &list.entries {
        row(ui, entry, (view.ask, asked), busy, show_change, actions);
        ui.add_space(theme::space::S);
    }
    let page = VERSIONS_PAGE as u64;
    if list.total <= page {
        return;
    }
    let last = list.offset + list.entries.len() as u64;
    ui.horizontal_wrapped(|ui| {
        let newer = !busy && list.offset > 0;
        if widgets::button(ui, widgets::Kind::Secondary, None, "Newer", newer).clicked() {
            actions.push(Action::VersionsPage(list.offset.saturating_sub(page)));
        }
        widgets::small_muted(ui, tf!("{}–{} of {}", list.offset + 1, last, list.total));
        let older = !busy && last < list.total;
        if widgets::button(ui, widgets::Kind::Secondary, None, "Older", older).clicked() {
            actions.push(Action::VersionsPage(list.offset + page));
        }
    });
}

/// A typed number with its name before it and its unit after it.
fn number_row(ui: &mut egui::Ui, label: &str, value: &mut u32, least: u32, unit: &str) {
    ui.horizontal_wrapped(|ui| {
        let name = ui.label(tr(label).into_owned());
        let range = f64::from(least)..=f64::from(MOST);
        let (response, new) = number_box(ui, f64::from(*value), range, 0, &tr(unit));
        response.labelled_by(name.id);
        *value = new as u32;
    });
}

fn row(
    ui: &mut egui::Ui,
    entry: &VersionItem,
    (ask, asked): (Ask, Ask),
    busy: bool,
    show_change: bool,
    actions: &mut Vec<Action>,
) {
    let date = format::date_time(entry.saved_ms);
    ui.label(RichText::new(&entry.path).monospace());
    ui.horizontal_wrapped(|ui| {
        widgets::small_muted(ui, format!("{date} · {}", format::bytes(entry.size)));
        if show_change && let Some(change) = entry.change {
            difference(ui, change);
        }
    });
    ui.horizontal_wrapped(|ui| match ask {
        Some((id, restore)) if id == entry.id => {
            widgets::small_muted(
                ui,
                if restore {
                    "Restore this version? What the file holds now becomes a version."
                } else {
                    "Delete this version for good?"
                },
            );
            let cancel = widgets::button(ui, widgets::Kind::Ghost, None, "Cancel", !busy);
            // the button pressed is gone: the keyboard goes to the answer that changes nothing
            if asked != ask {
                cancel.request_focus();
            }
            if cancel.clicked() {
                actions.push(Action::CancelVersionAsk);
            }
            let (kind, glyph, label) = if restore {
                (widgets::Kind::Primary, widgets::icon::HISTORY, "Restore")
            } else {
                (
                    widgets::Kind::Danger,
                    widgets::icon::DELETE,
                    "Delete for good",
                )
            };
            if widgets::button(ui, kind, Some(glyph), label, !busy).clicked() {
                actions.push(Action::ConfirmVersion);
            }
        }
        _ => {
            for (restore, glyph, label, spoken) in [
                (
                    true,
                    widgets::icon::HISTORY,
                    "Restore",
                    tf!("Restore {} from {}", entry.path, date),
                ),
                (
                    false,
                    widgets::icon::DELETE,
                    "Delete",
                    tf!("Delete {} from {}", entry.path, date),
                ),
            ] {
                let button =
                    widgets::button(ui, widgets::Kind::Secondary, Some(glyph), label, !busy);
                // every row has the same two buttons: a screen reader hears which one this is
                button.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::accesskit::Role::Button, !busy, &spoken)
                });
                if ask.is_none() && asked == Some((entry.id, restore)) {
                    button.request_focus();
                }
                if button.clicked() {
                    actions.push(Action::AskVersion {
                        id: entry.id,
                        restore,
                    });
                }
            }
        }
    });
}

/// Green for more and red for fewer, always with the sign.
fn difference(ui: &mut egui::Ui, change: i64) {
    let p = theme::Palette::current(ui.ctx());
    let size = format::bytes(change.unsigned_abs());
    let (colour, spoken) = match change.signum() {
        1 => (p.success, tf!("{} more than the version before", size)),
        -1 => (p.danger, tf!("{} less than the version before", size)),
        _ => (p.muted, size),
    };
    let shown = ui.label(
        RichText::new(format::size_change(change))
            .small()
            .color(colour),
    );
    shown.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Label, true, &spoken));
}
