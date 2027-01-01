//! The speed limit card of the settings screen.

use crate::format::localized;
use crate::i18n::tr;
use crate::model::{Action, Model};
use crate::theme::{self, Palette};
use crate::widgets;
use telefs_ipc::speed::{MAX_SPEED_LIMIT, MIN_SPEED_LIMIT, SpeedLimit};

const NOT_A_NUMBER: &str = "Type a number of MB/s.";

/// The typed MB/s as bytes per second, or why it cannot be used.
pub fn parse_speed(typed: &str) -> Result<u64, &'static str> {
    let megabytes: f64 = typed.trim().parse().map_err(|_| NOT_A_NUMBER)?;
    let bytes = (megabytes * 1e6).round();
    if bytes.is_nan() {
        Err(NOT_A_NUMBER)
    } else if bytes < (MIN_SPEED_LIMIT / 1_000_000) as f64 {
        Err("The lowest limit is 0.1 MB/s.")
    } else if bytes > MAX_SPEED_LIMIT as f64 {
        Err("The highest limit is 10000 MB/s.")
    } else {
        Ok(bytes as u64)
    }
}

/// A rate as the number of MB/s a person reads and types.
pub(crate) fn megabytes(bytes_per_sec: u64) -> String {
    localized(&format!("{}", bytes_per_sec as f64 / 1e6))
}

/// A switch and a number for each direction; nothing while the agent has not said what they are.
pub(crate) fn card(ui: &mut egui::Ui, model: &Model, actions: &mut Vec<Action>) {
    let speed = model.speed.unwrap_or_default();
    widgets::card(ui, |ui| {
        widgets::title(ui, "Speed limit", 18.0);
        ui.add_space(theme::space::M);
        let mut new = speed;
        direction(ui, &mut new.upload, "Limit upload speed", "Upload limit");
        ui.add_space(theme::space::M);
        direction(
            ui,
            &mut new.download,
            "Limit download speed",
            "Download limit",
        );
        if (new.upload.bytes_per_sec, new.download.bytes_per_sec)
            != (speed.upload.bytes_per_sec, speed.download.bytes_per_sec)
        {
            actions.push(Action::SetSpeedLimits(new));
        }
    });
    ui.add_space(theme::space::M);
}

/// The switch, and the typed number with its unit. The number counts when the box is left or
/// Enter is pressed; one that cannot be used stays there with the reason under it.
fn direction(ui: &mut egui::Ui, limit: &mut SpeedLimit, switch: &str, field: &str) {
    widgets::toggle(ui, &mut limit.on, switch, None);
    let id = ui.scope_id().with(field);
    // what is being typed, or was typed and refused
    let mut draft = ui.data(|data| data.get_temp::<(String, Option<&'static str>)>(id));
    let mut text = draft
        .as_ref()
        .map_or_else(|| megabytes(limit.bytes_per_sec), |(text, _)| text.clone());
    ui.add_enabled_ui(limit.on, |ui| {
        ui.horizontal(|ui| {
            let label = ui.label(tr(field).into_owned());
            let response = ui
                .add(
                    egui::TextEdit::singleline(&mut text)
                        .char_limit(8)
                        .desired_width(72.0),
                )
                .labelled_by(label.id);
            if response.changed() {
                draft = Some((text.clone(), None));
            }
            if response.lost_focus() && draft.is_some() {
                draft = match parse_speed(&text) {
                    Ok(bytes) => {
                        limit.bytes_per_sec = bytes;
                        None
                    }
                    Err(why) => Some((text.clone(), Some(why))),
                };
            }
        });
    });
    if let Some((_, Some(why))) = &draft {
        let danger = Palette::current(ui.ctx()).danger;
        ui.label(egui::RichText::new(tr(why).into_owned()).color(danger));
    }
    ui.data_mut(|data| {
        if let Some(draft) = draft {
            data.insert_temp(id, draft);
        } else {
            data.remove_temp::<(String, Option<&'static str>)>(id);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_typed_number_is_megabytes_per_second_with_either_decimal_mark() {
        for (typed, bytes) in [
            ("1", 1_000_000),
            (" 2.5 ", 2_500_000),
            ("2,5", 2_500_000),
            ("0,1", 100_000),
            ("10000", 10_000_000_000),
        ] {
            assert_eq!(parse_speed(typed), Ok(bytes), "{typed}");
        }
    }

    #[test]
    fn zero_negative_absurd_and_not_numbers_are_refused_saying_why() {
        for (typed, why) in [
            ("", "Type a number of MB/s."),
            ("abc", "Type a number of MB/s."),
            ("NaN", "Type a number of MB/s."),
            ("0", "The lowest limit is 0.1 MB/s."),
            ("-3", "The lowest limit is 0.1 MB/s."),
            ("0,05", "The lowest limit is 0.1 MB/s."),
            ("10001", "The highest limit is 10000 MB/s."),
            ("1e30", "The highest limit is 10000 MB/s."),
            ("inf", "The highest limit is 10000 MB/s."),
        ] {
            assert_eq!(parse_speed(typed), Err(why), "{typed:?}");
        }
    }
}
