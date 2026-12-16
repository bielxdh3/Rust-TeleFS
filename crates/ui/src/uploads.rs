//! Upload progress page and session-local presentation state.

use crate::format;
use crate::i18n::{tr, trf};
use crate::model::Action;
use crate::theme::{self, Palette};
use crate::widgets::{self, Kind};
use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Sense, Shape, Stroke,
    vec2,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use telefs_ipc::protocol::{
    DriveId, DriveInfo, DriveUploadProgress, UploadFileProgress, UploadFileState,
    UploadThroughputSample,
};

const HISTORY_MS: i64 = 5 * 60 * 1_000;
const PART_SQUARE: f32 = 9.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartState {
    Confirmed,
    Sending,
    Queued,
}

#[derive(Debug, Default, Clone)]
pub struct SpeedHistory {
    samples: VecDeque<UploadThroughputSample>,
}

impl SpeedHistory {
    pub fn push(&mut self, sample: UploadThroughputSample, now_ms: i64) {
        if let Some(last) = self.samples.back_mut() {
            if sample.sampled_at_ms < last.sampled_at_ms {
                return;
            }
            if sample.sampled_at_ms == last.sampled_at_ms {
                *last = sample;
            } else {
                self.samples.push_back(sample);
            }
        } else {
            self.samples.push_back(sample);
        }
        let cutoff = now_ms.saturating_sub(HISTORY_MS);
        while self
            .samples
            .front()
            .is_some_and(|oldest| oldest.sampled_at_ms < cutoff)
        {
            self.samples.pop_front();
        }
    }

    pub fn samples(&self) -> &VecDeque<UploadThroughputSample> {
        &self.samples
    }
}

#[derive(Debug, Default)]
pub struct UploadsState {
    pub files: BTreeMap<(DriveId, u64), UploadFileProgress>,
    pub selected: Option<(DriveId, u64)>,
    pub drive_filter: Option<DriveId>,
    pub history: SpeedHistory,
    pub history_by_drive: BTreeMap<DriveId, SpeedHistory>,
    pub current_speed_bytes_per_sec: u64,
    pub speed_by_drive: BTreeMap<DriveId, u64>,
    pub confirmed_today: u64,
    pub confirmed_today_by_drive: BTreeMap<DriveId, u64>,
    pub canceling: BTreeSet<(DriveId, u64)>,
}

impl UploadsState {
    pub fn update(&mut self, drives: Vec<DriveUploadProgress>, now_ms: i64) {
        self.speed_by_drive.clear();
        self.confirmed_today_by_drive.clear();
        self.current_speed_bytes_per_sec = 0;
        self.confirmed_today = 0;
        let mut present = BTreeSet::new();
        let mut total_speed = 0_u64;
        let mut total_confirmed = 0_u64;
        let mut newest_sample = None;

        for drive in drives {
            let id = drive.drive;
            self.history_by_drive
                .entry(id.clone())
                .or_default()
                .push(drive.sample, now_ms);
            total_speed = total_speed.saturating_add(drive.sample.bytes_per_sec);
            total_confirmed = total_confirmed.saturating_add(drive.confirmed_today);
            newest_sample = Some(newest_sample.map_or(drive.sample.sampled_at_ms, |at: i64| {
                at.max(drive.sample.sampled_at_ms)
            }));
            self.speed_by_drive
                .insert(id.clone(), drive.sample.bytes_per_sec);
            self.confirmed_today_by_drive
                .insert(id.clone(), drive.confirmed_today);

            for mut file in drive.files {
                let key = (id.clone(), file.node);
                if let Some(previous) = self.files.get(&key) {
                    if file.started_at_ms.is_none() {
                        file.started_at_ms = previous.started_at_ms;
                    }
                    if previous.state == UploadFileState::Cancelled {
                        file = previous.clone();
                    }
                }
                present.insert(key.clone());
                self.files.insert(key, file);
            }
        }

        if let Some(sampled_at_ms) = newest_sample {
            self.current_speed_bytes_per_sec = total_speed;
            self.confirmed_today = total_confirmed;
            self.history.push(
                UploadThroughputSample {
                    sampled_at_ms,
                    bytes_per_sec: total_speed,
                },
                now_ms,
            );
        }

        self.files.retain(|key, file| {
            present.contains(key)
                || matches!(
                    file.state,
                    UploadFileState::Confirmed
                        | UploadFileState::Failed
                        | UploadFileState::Cancelled
                )
        });
        let files = &self.files;
        self.canceling.retain(|key| {
            files.get(key).is_some_and(|file| {
                matches!(
                    file.state,
                    UploadFileState::Queued | UploadFileState::Sending
                )
            })
        });
        self.ensure_selection();
    }

    pub fn ensure_selection(&mut self) {
        let selected_visible = self.selected.as_ref().is_some_and(|key| {
            self.files.contains_key(key)
                && self
                    .drive_filter
                    .as_ref()
                    .is_none_or(|drive| drive == &key.0)
        });
        if !selected_visible {
            self.selected = self
                .files
                .iter()
                .filter(|(key, _)| {
                    self.drive_filter
                        .as_ref()
                        .is_none_or(|drive| drive == &key.0)
                })
                .min_by_key(|(_, file)| state_order(file.state))
                .map(|(key, _)| key.clone());
        }
    }

    pub fn mark_cancelled(&mut self, drive: &str, node: u64, at_ms: i64) {
        if let Some(file) = self.files.get_mut(&(drive.to_owned(), node)) {
            file.state = UploadFileState::Cancelled;
            file.finished_at_ms = Some(at_ms);
        }
        self.canceling.remove(&(drive.to_owned(), node));
    }
}

fn state_order(state: UploadFileState) -> u8 {
    match state {
        UploadFileState::Sending => 0,
        UploadFileState::Queued => 1,
        UploadFileState::Failed => 2,
        UploadFileState::Confirmed => 3,
        UploadFileState::Cancelled => 4,
    }
}

pub fn state_label(state: UploadFileState) -> String {
    tr(match state {
        UploadFileState::Queued => "Queued",
        UploadFileState::Sending => "Sending",
        UploadFileState::Confirmed => "Confirmed",
        UploadFileState::Failed => "Failed",
        UploadFileState::Cancelled => "Cancelled by you",
    })
    .into_owned()
}

pub fn state_icon(state: UploadFileState) -> &'static str {
    match state {
        UploadFileState::Queued => widgets::icon::HISTORY,
        UploadFileState::Sending => widgets::icon::UPLOAD,
        UploadFileState::Confirmed => widgets::icon::DONE,
        UploadFileState::Failed => widgets::icon::WARNING,
        UploadFileState::Cancelled => widgets::icon::CLOSE,
    }
}

pub fn part_states(total: u32, confirmed: u32, in_flight: u32) -> Vec<PartState> {
    let confirmed = confirmed.min(total);
    let sending = in_flight.min(total.saturating_sub(confirmed));
    (0..total)
        .map(|index| {
            if index < confirmed {
                PartState::Confirmed
            } else if index < confirmed + sending {
                PartState::Sending
            } else {
                PartState::Queued
            }
        })
        .collect()
}

pub fn format_speed(bytes_per_sec: u64) -> String {
    format!("{:.2} MB/s", bytes_per_sec as f64 / (1_024.0 * 1_024.0))
}

pub fn format_eta(seconds: Option<u64>) -> String {
    seconds.map_or_else(|| tr("Unknown").into_owned(), format::duration_secs)
}

fn eta_for(size: u64, bytes_sent: u64, speed: u64) -> Option<u64> {
    let remaining = size.saturating_sub(bytes_sent);
    if remaining == 0 {
        Some(0)
    } else if speed == 0 {
        None
    } else {
        Some(remaining.div_ceil(speed))
    }
}

fn status_line(file: &UploadFileProgress, now_ms: i64) -> String {
    match file.state {
        UploadFileState::Sending => {
            let percent = if file.size == 0 {
                0
            } else {
                (u128::from(file.bytes_sent) * 100 / u128::from(file.size)).min(100) as u32
            };
            trf(
                "Step {} of {} · {}%",
                &["3".into(), "4".into(), percent.to_string()],
            )
        }
        UploadFileState::Queued => tr("Queued").into_owned(),
        UploadFileState::Confirmed => finished_line(file, now_ms),
        UploadFileState::Failed => tr("Failed").into_owned(),
        UploadFileState::Cancelled => tr("Cancelled by you").into_owned(),
    }
}

fn finished_line(file: &UploadFileProgress, now_ms: i64) -> String {
    if let (Some(start), Some(finished)) = (file.started_at_ms, file.finished_at_ms) {
        return trf(
            "Finished in {}",
            &[format_eta(Some(
                finished.saturating_sub(start).max(0) as u64 / 1_000,
            ))],
        );
    }
    file.finished_at_ms.map_or_else(
        || tr("Finished").into_owned(),
        |finished| {
            trf(
                "Finished {} ago",
                &[format_eta(Some(
                    now_ms.saturating_sub(finished).max(0) as u64 / 1_000,
                ))],
            )
        },
    )
}

fn speed_for(state: &UploadsState) -> u64 {
    state
        .drive_filter
        .as_ref()
        .and_then(|drive| state.speed_by_drive.get(drive).copied())
        .unwrap_or(state.current_speed_bytes_per_sec)
}

fn history_for(state: &UploadsState) -> &SpeedHistory {
    state
        .drive_filter
        .as_ref()
        .and_then(|drive| state.history_by_drive.get(drive))
        .unwrap_or(&state.history)
}

fn confirmed_today_for(state: &UploadsState) -> u64 {
    state
        .drive_filter
        .as_ref()
        .and_then(|drive| state.confirmed_today_by_drive.get(drive).copied())
        .unwrap_or(state.confirmed_today)
}

/// Render the upload screen and return actions for the model to apply.
pub fn render(
    ui: &mut egui::Ui,
    state: &mut UploadsState,
    drives: &[DriveInfo],
    now_ms: i64,
) -> Vec<Action> {
    state.ensure_selection();
    let mut actions = Vec::new();
    ui.horizontal(|ui| {
        widgets::title(ui, "Uploads", 22.0);
        if let Some(id) = state.drive_filter.as_deref() {
            let name = drives
                .iter()
                .find(|drive| drive.id == id)
                .map_or(id, |drive| drive.name.as_str());
            widgets::muted(ui, name);
            if widgets::button(ui, Kind::Ghost, None, "All drives", true).clicked() {
                state.drive_filter = None;
                state.ensure_selection();
            }
        }
    });
    ui.add_space(theme::space::M);

    let visible_files: Vec<_> = state
        .files
        .iter()
        .filter(|((drive, _), _)| {
            state
                .drive_filter
                .as_ref()
                .is_none_or(|selected| selected == drive)
        })
        .map(|(key, file)| (key.clone(), file.clone()))
        .collect();
    let total_bytes = visible_files
        .iter()
        .filter(|(_, file)| {
            matches!(
                file.state,
                UploadFileState::Queued | UploadFileState::Sending | UploadFileState::Confirmed
            )
        })
        .map(|(_, file)| file.size)
        .fold(0_u64, u64::saturating_add);
    let sent_bytes = visible_files
        .iter()
        .filter(|(_, file)| {
            matches!(
                file.state,
                UploadFileState::Queued | UploadFileState::Sending | UploadFileState::Confirmed
            )
        })
        .map(|(_, file)| file.bytes_sent.min(file.size))
        .fold(0_u64, u64::saturating_add);
    let speed = speed_for(state);
    let history = history_for(state);
    let sending = visible_files
        .iter()
        .filter(|(_, file)| file.state == UploadFileState::Sending)
        .count();
    let queued = visible_files
        .iter()
        .filter(|(_, file)| file.state == UploadFileState::Queued)
        .count();
    let retrying = visible_files
        .iter()
        .filter(|(_, file)| {
            file.retries > 0
                && matches!(
                    file.state,
                    UploadFileState::Queued | UploadFileState::Sending
                )
        })
        .count();
    let confirmed_today = confirmed_today_for(state);

    ui.columns(3, |columns| {
        progress_card(&mut columns[0], sent_bytes, total_bytes, speed);
        speed_card(&mut columns[1], history, speed);
        activity_card(&mut columns[2], sending, queued, confirmed_today, retrying);
    });

    ui.add_space(theme::space::L);
    let selected = state
        .selected
        .as_ref()
        .and_then(|key| state.files.get(key))
        .filter(|_| {
            state.drive_filter.as_ref().is_none_or(|drive| {
                state
                    .selected
                    .as_ref()
                    .is_some_and(|selected| &selected.0 == drive)
            })
        })
        .cloned();
    ui.columns(2, |columns| {
        file_list(&mut columns[0], state, &visible_files, now_ms);
        detail_panel(
            &mut columns[1],
            selected.as_ref(),
            state,
            speed,
            now_ms,
            &mut actions,
        );
    });
    actions
}

fn progress_card(ui: &mut egui::Ui, sent: u64, total: u64, speed: u64) {
    widgets::card(ui, |ui| {
        widgets::muted(ui, tr("Overall progress").as_ref());
        ui.add_space(theme::space::S);
        ui.horizontal(|ui| {
            progress_ring(ui, sent, total);
            ui.add_space(theme::space::S);
            ui.vertical(|ui| {
                widgets::small_muted(ui, tr("Bytes sent").as_ref());
                widgets::muted(
                    ui,
                    format!("{} / {}", format::bytes(sent), format::bytes(total)),
                );
                ui.add_space(theme::space::S);
                widgets::small_muted(ui, tr("Time left").as_ref());
                widgets::muted(ui, format_eta(eta_for(total, sent, speed)));
            });
        });
    });
}

fn progress_ring(ui: &mut egui::Ui, sent: u64, total: u64) {
    let (rect, _) = ui.allocate_exact_size(vec2(92.0, 92.0), Sense::hover());
    let p = Palette::current(ui.ctx());
    let center = rect.center();
    let radius = 36.0;
    let percent = if total == 0 {
        0
    } else {
        (u128::from(sent.min(total)) * 100 / u128::from(total)) as u32
    };
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(8.0, p.surface_alt));
    if percent > 0 {
        let sweep = std::f32::consts::TAU * percent as f32 / 100.0;
        let points = (0..=48)
            .map(|index| {
                let angle = -std::f32::consts::FRAC_PI_2 + sweep * index as f32 / 48.0;
                Pos2::new(
                    center.x + radius * angle.cos(),
                    center.y + radius * angle.sin(),
                )
            })
            .collect();
        ui.painter()
            .add(Shape::line(points, Stroke::new(8.0, p.accent)));
    }
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        format!("{percent}%"),
        FontId::new(18.0, FontFamily::Name(theme::SEMIBOLD.into())),
        p.text,
    );
}

fn speed_card(ui: &mut egui::Ui, history: &SpeedHistory, speed: u64) {
    widgets::card(ui, |ui| {
        widgets::muted(ui, tr("Upload speed").as_ref());
        ui.add_space(theme::space::S);
        widgets::title(ui, &format_speed(speed), 22.0);
        widgets::small_muted(ui, tr("Current speed").as_ref());
        widgets::small_muted(ui, tr("Last 5 minutes").as_ref());
        speed_chart(ui, history);
    });
}

fn speed_chart(ui: &mut egui::Ui, history: &SpeedHistory) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 58.0), Sense::hover());
    let p = Palette::current(ui.ctx());
    let plot = rect.shrink(4.0);
    let samples = history.samples();
    ui.painter().line_segment(
        [
            Pos2::new(plot.left(), plot.bottom()),
            Pos2::new(plot.right(), plot.bottom()),
        ],
        Stroke::new(1.0, p.border),
    );
    if samples.is_empty() {
        return;
    }
    let max = samples
        .iter()
        .map(|sample| sample.bytes_per_sec)
        .max()
        .unwrap_or(1)
        .max(1) as f32;
    let denominator = samples.len().saturating_sub(1).max(1) as f32;
    let points: Vec<_> = samples
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            let x = plot.left() + plot.width() * index as f32 / denominator;
            let y = plot.bottom() - plot.height() * sample.bytes_per_sec as f32 / max;
            Pos2::new(x, y)
        })
        .collect();
    for pair in points.windows(2) {
        ui.painter().add(Shape::convex_polygon(
            vec![
                pair[0],
                pair[1],
                Pos2::new(pair[1].x, plot.bottom()),
                Pos2::new(pair[0].x, plot.bottom()),
            ],
            p.accent_soft,
            Stroke::NONE,
        ));
    }
    if points.len() == 1 {
        ui.painter().circle_filled(points[0], 3.5, p.accent);
    } else {
        ui.painter()
            .add(Shape::line(points, Stroke::new(2.0, p.accent)));
    }
}

fn activity_card(
    ui: &mut egui::Ui,
    sending: usize,
    queued: usize,
    confirmed: u64,
    retrying: usize,
) {
    widgets::card(ui, |ui| {
        widgets::muted(ui, tr("Activity").as_ref());
        ui.add_space(theme::space::S);
        ui.columns(2, |columns| {
            count_tile(&mut columns[0], "Sending", sending);
            count_tile(&mut columns[1], "Queued", queued);
        });
        ui.columns(2, |columns| {
            count_tile(&mut columns[0], "Confirmed today", confirmed);
            count_tile(&mut columns[1], "Retrying", retrying);
        });
    });
}

fn count_tile(ui: &mut egui::Ui, label: &str, value: impl std::fmt::Display) {
    Frame::new()
        .fill(Palette::current(ui.ctx()).surface_alt)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            widgets::small_muted(ui, tr(label).as_ref());
            widgets::title(ui, &value.to_string(), 18.0);
        });
}

fn file_list(
    ui: &mut egui::Ui,
    state: &mut UploadsState,
    files: &[((DriveId, u64), UploadFileProgress)],
    now_ms: i64,
) {
    widgets::card(ui, |ui| {
        widgets::title(ui, "Files", 16.0);
        ui.add_space(theme::space::S);
        if files.is_empty() {
            widgets::muted(ui, tr("No uploads yet").as_ref());
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("upload-file-list")
            .max_height(460.0)
            .show(ui, |ui| {
                for ((drive, node), file) in files {
                    let key = (drive.clone(), *node);
                    let selected = state.selected.as_ref() == Some(&key);
                    let p = Palette::current(ui.ctx());
                    Frame::new()
                        .fill(if selected { p.accent_soft } else { p.surface })
                        .stroke(Stroke::new(1.0, if selected { p.accent } else { p.border }))
                        .corner_radius(CornerRadius::same(theme::RADIUS))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                widgets::muted(ui, state_icon(file.state));
                                if ui.selectable_label(selected, &file.name).clicked() {
                                    state.selected = Some(key.clone());
                                }
                            });
                            widgets::small_muted(ui, status_line(file, now_ms));
                        });
                }
            });
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepState {
    Done,
    Current,
    Waiting,
}

fn step_states(state: UploadFileState) -> [StepState; 4] {
    match state {
        UploadFileState::Confirmed => [StepState::Done; 4],
        UploadFileState::Sending => [
            StepState::Done,
            StepState::Done,
            StepState::Current,
            StepState::Waiting,
        ],
        UploadFileState::Queued => [
            StepState::Done,
            StepState::Current,
            StepState::Waiting,
            StepState::Waiting,
        ],
        UploadFileState::Failed | UploadFileState::Cancelled => [
            StepState::Done,
            StepState::Done,
            StepState::Current,
            StepState::Waiting,
        ],
    }
}

fn detail_panel(
    ui: &mut egui::Ui,
    file: Option<&UploadFileProgress>,
    state: &mut UploadsState,
    speed: u64,
    now_ms: i64,
    actions: &mut Vec<Action>,
) {
    widgets::card(ui, |ui| {
        widgets::title(ui, "File details", 16.0);
        let Some(file) = file else {
            ui.add_space(theme::space::M);
            widgets::muted(ui, tr("No file selected").as_ref());
            return;
        };
        ui.add_space(theme::space::S);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                widgets::title(ui, &file.name, 18.0);
                widgets::muted(ui, format::bytes(file.size));
                if let Some(started) = file.started_at_ms {
                    widgets::small_muted(
                        ui,
                        trf(
                            "Started {} ago",
                            &[format_eta(Some(
                                now_ms.saturating_sub(started).max(0) as u64 / 1_000,
                            ))],
                        ),
                    );
                } else {
                    widgets::small_muted(ui, state_label(file.state));
                }
            });
            let key = state.selected.clone().unwrap_or_default();
            let can_cancel = matches!(
                file.state,
                UploadFileState::Queued | UploadFileState::Sending
            ) && !state.canceling.contains(&key);
            if widgets::button(
                ui,
                Kind::Danger,
                Some(widgets::icon::CLOSE),
                "Cancel upload",
                can_cancel,
            )
            .clicked()
            {
                actions.push(Action::CancelUpload {
                    drive: key.0,
                    node: key.1,
                    path: file.path.clone(),
                });
            }
        });
        ui.add_space(theme::space::L);
        let steps = step_states(file.state);
        let step_data = [
            (
                tr("Received from Windows").into_owned(),
                file.started_at_ms.map_or_else(
                    || tr("Received").into_owned(),
                    |started| {
                        trf(
                            "Started {} ago",
                            &[format_eta(Some(
                                now_ms.saturating_sub(started).max(0) as u64 / 1_000,
                            ))],
                        )
                    },
                ),
            ),
            (
                trf(
                    "Split into {} parts of {}",
                    &[
                        file.total_parts.to_string(),
                        format::bytes(file.part_size_bytes),
                    ],
                ),
                trf("Part size: {}", &[format::bytes(file.part_size_bytes)]),
            ),
            (
                tr("Sending to Telegram").into_owned(),
                trf(
                    "{} of {} parts · {}",
                    &[
                        file.confirmed_parts
                            .saturating_add(file.in_flight_parts)
                            .to_string(),
                        file.total_parts.to_string(),
                        format_speed(speed),
                    ],
                ),
            ),
            (
                tr("Confirmed in Telegram").into_owned(),
                if file.state == UploadFileState::Confirmed {
                    file.finished_at_ms.map_or_else(
                        || tr("Confirmed").into_owned(),
                        |finished| {
                            trf(
                                "Finished {} ago",
                                &[format_eta(Some(
                                    now_ms.saturating_sub(finished).max(0) as u64 / 1_000,
                                ))],
                            )
                        },
                    )
                } else {
                    tr("Waiting").into_owned()
                },
            ),
        ];
        for (index, ((title, detail), step_state)) in step_data.iter().zip(steps).enumerate() {
            step_row(ui, title, detail, step_state, index < 3);
        }
        if matches!(
            file.state,
            UploadFileState::Sending | UploadFileState::Queued
        ) {
            ui.add_space(theme::space::S);
            part_grid(ui, file);
            widgets::muted(
                ui,
                trf(
                    "About {} left",
                    &[format_eta(eta_for(file.size, file.bytes_sent, speed))],
                ),
            );
        }
        if file.state == UploadFileState::Confirmed {
            ui.add_space(theme::space::S);
            widgets::muted(ui, finished_line(file, now_ms));
        }
    });
}

fn step_row(ui: &mut egui::Ui, title: &str, detail: &str, state: StepState, connect: bool) {
    let p = Palette::current(ui.ctx());
    let color = match state {
        StepState::Done => p.success,
        StepState::Current => p.accent,
        StepState::Waiting => p.muted,
    };
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(20.0, 46.0), Sense::hover());
        let center = Pos2::new(rect.center().x, rect.top() + 10.0);
        if connect {
            ui.painter().line_segment(
                [
                    Pos2::new(center.x, center.y + 6.0),
                    Pos2::new(center.x, rect.bottom()),
                ],
                Stroke::new(1.5, p.border),
            );
        }
        ui.painter().circle_filled(center, 5.0, color);
        let state_text = match state {
            StepState::Done => "Done",
            StepState::Current => "Current",
            StepState::Waiting => "Waiting",
        };
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                widgets::muted(ui, title);
                widgets::small_muted(ui, tr(state_text).as_ref());
            });
            widgets::small_muted(ui, detail);
        });
    });
}

fn part_grid(ui: &mut egui::Ui, file: &UploadFileProgress) {
    let states = part_states(file.total_parts, file.confirmed_parts, file.in_flight_parts);
    let p = Palette::current(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        for part in states {
            let color = match part {
                PartState::Confirmed => p.success,
                PartState::Sending => p.accent,
                PartState::Queued => p.surface_alt,
            };
            let (rect, _) = ui.allocate_exact_size(vec2(PART_SQUARE, PART_SQUARE), Sense::hover());
            ui.painter().rect_filled(rect, CornerRadius::same(2), color);
        }
    });
    ui.add_space(theme::space::XS);
    ui.horizontal_wrapped(|ui| {
        legend_item(ui, p.success, "Confirmed");
        legend_item(ui, p.accent, "Sending");
        legend_item(ui, p.surface_alt, "Queued");
    });
}

fn legend_item(ui: &mut egui::Ui, color: Color32, label: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(PART_SQUARE, PART_SQUARE), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(2), color);
    widgets::small_muted(ui, tr(label).as_ref());
}

#[cfg(test)]
mod tests;
