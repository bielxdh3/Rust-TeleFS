//! Upload progress screen: the three header cards, the file list and the details of the selected file.

use crate::format;
use crate::format::localized;
use crate::i18n::{tr, trf};
use crate::model::Action;
use crate::theme;
use crate::widgets::{self, Kind};
use egui::accesskit::Role;
use egui::epaint::{Mesh, RectShape};
use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Label, Layout, Margin, Painter, Pos2, Rect,
    RichText, Sense, Shape, Stroke, StrokeKind, Theme, Ui, WidgetInfo, vec2,
};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use telefs_ipc::protocol::{
    DirectWait, DriveId, DriveInfo, DriveUploadProgress, RECENT_FINISHED_MS, UPLOAD_PACK_PAGE,
    UploadFileProgress, UploadFileState, UploadPack, UploadThroughputSample, UploadTotals,
    WriteMode,
};

const HISTORY_MS: i64 = 5 * 60 * 1_000;
/// The speed is averaged over this window, so one burst never shows as the speed.
const SMOOTHING_MS: i64 = 15_000;
/// A drive that handed over a new file this recently is still being copied to.
const RECEIVING_MS: i64 = 15_000;
const BUCKET_MS: i64 = 5_000;
const BUCKETS: usize = (HISTORY_MS / BUCKET_MS) as usize;
#[cfg(test)]
const CHART_SUBSAMPLES: usize = 8;

const RING_SIZE: f32 = 132.0;
const RING_STROKE: f32 = 14.0;
/// Ring and text side by side need this much width; narrower cards stack them.
const RING_TEXT_MIN: f32 = RING_SIZE + 16.0 + 170.0;
const CHART_HEIGHT: f32 = 84.0;
const PART_HEIGHT: f32 = 10.0;
const PART_GAP: f32 = 3.0;
const PART_MIN_WIDTH: f32 = 10.0;
const PART_RADIUS: u8 = 2;
const LIST_WIDTH: f32 = 300.0;
const COLUMN_GAP: f32 = 22.0;
const CARD_GAP: f32 = 16.0;
const CARD_RADIUS: u8 = 14;
const CARD_STROKE: f32 = 1.0;
const TILE_RADIUS: u8 = 10;
/// Narrow enough that the longest word of a tile label fits at the least window width.
const TILE_PADDING_X: i8 = 8;
const CARD_PADDING: i8 = 22;
const PANEL_PADDING_X: i8 = 28;
const PANEL_PADDING_Y: i8 = 26;
const STEP_MARKER: f32 = 28.0;
const STEP_GAP: f32 = 10.0;
const CANCEL_HEIGHT: f32 = 44.0;
/// From this width the file list sits beside the details; narrower, it stacks above them.
const SIDE_BY_SIDE_MIN: f32 = 720.0;
/// The three header cards share a row from this page width up; narrower, they stack.
const HEADER_ROW_MIN: f32 = 760.0;
/// Page padding: 32 px from the top edge, 40 px from the sides.
const PAGE_PADDING_TOP: i8 = 32;
const PAGE_PADDING_X: i8 = 40;
/// The "Files" heading above the file card, and the gap after it.
const LIST_HEADING_HEIGHT: f32 = 24.0;
/// The file card never gets shorter than this, even before the details panel has been measured.
const LIST_MIN_HEIGHT: f32 = 120.0;
const LIST_STACKED_HEIGHT: f32 = 360.0;
/// Rows this far outside the list are still drawn, so that Tab can move on to them.
const ROW_OVERSCAN: f32 = 200.0;
/// Text sizes of the page: step titles, step details, captions and the tile labels.
const TEXT_STEP: f32 = 15.0;
const TEXT_BODY: f32 = 14.0;
const TEXT_CAPTION: f32 = 13.0;
const TEXT_TILE: f32 = 13.0;
/// Room for two lines of a tile label, so that every tile in a row is as tall as the longest.
const TILE_LABEL_HEIGHT: f32 = 34.0;
/// The heading row of the speed and activity cards.
const CARD_HEADING_HEIGHT: f32 = 24.0;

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

    /// The average rate over the last fifteen seconds, in bytes per second.
    pub fn smoothed_bytes_per_sec(&self, now_ms: i64) -> Option<u64> {
        let cutoff = now_ms.saturating_sub(SMOOTHING_MS);
        let (sum, count) = self
            .samples
            .iter()
            .filter(|sample| sample.sampled_at_ms > cutoff && sample.sampled_at_ms <= now_ms)
            .fold((0_u128, 0_u128), |(sum, count), sample| {
                (sum + u128::from(sample.bytes_per_sec), count + 1)
            });
        (count > 0).then(|| (sum / count) as u64)
    }

    /// The average rate of each absolute five-second slot of the last five minutes, oldest first.
    pub fn bucket_averages(&self, now_ms: i64) -> Vec<Option<u64>> {
        let newest = now_ms.div_euclid(BUCKET_MS);
        let first = newest - BUCKETS as i64 + 1;
        let mut sums = vec![(0_u128, 0_u128); BUCKETS];
        for sample in &self.samples {
            if sample.sampled_at_ms > now_ms {
                continue;
            }
            let slot = sample.sampled_at_ms.div_euclid(BUCKET_MS);
            if !(first..=newest).contains(&slot) {
                continue;
            }
            let index = (slot - first) as usize;
            sums[index].0 += u128::from(sample.bytes_per_sec);
            sums[index].1 += 1;
        }
        sums.into_iter()
            .map(|(sum, count)| (count > 0).then(|| (sum / count) as u64))
            .collect()
    }
}

/// What each file row measured when last drawn, so that rows out of sight only take their room.
#[derive(Debug, Default)]
struct RowHeights {
    by_row: BTreeMap<(DriveId, u64), f32>,
    /// For rows never drawn.
    last: Option<f32>,
    /// A new width wraps the captions differently.
    width: f32,
}

/// One page of the package on screen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenPack {
    pub drive: DriveId,
    pub pack: u64,
    pub offset: u64,
    pub total: u64,
    pub files: Vec<UploadFileProgress>,
}

#[derive(Debug, Default)]
pub struct UploadsState {
    pub files: BTreeMap<(DriveId, u64), UploadFileProgress>,
    /// Current bytes from the core journal, kept separately from the monotonic UI projection.
    real_progress: BTreeMap<(DriveId, u64), ([u8; 16], u64)>,
    pub selected: Option<(DriveId, u64)>,
    pub drive_filter: Option<DriveId>,
    pub history: SpeedHistory,
    pub history_by_drive: BTreeMap<DriveId, SpeedHistory>,
    pub current_speed_bytes_per_sec: u64,
    pub speed_by_drive: BTreeMap<DriveId, u64>,
    /// Longest wait Telegram asked any drive for, in the last reply.
    pub telegram_wait_secs: u64,
    /// The chosen limit on sending, in bytes per second; 0 is none.
    pub upload_limit: u64,
    pub confirmed_today: u64,
    pub confirmed_today_by_drive: BTreeMap<DriveId, u64>,
    /// Totals of the rows each drive's last reply had no room for.
    omitted: BTreeMap<DriveId, UploadTotals>,
    /// Since when the transfer of each drive with unsent files goes on.
    transfer_since: BTreeMap<DriveId, i64>,
    /// Rows kept here that such a reply left out: its totals may already count them.
    unlisted: BTreeSet<(DriveId, u64)>,
    pub canceling: BTreeSet<(DriveId, u64)>,
    pub pausing: BTreeSet<(DriveId, u64)>,
    /// Uploads seen in progress while this window was open. They stay listed once finished.
    pub session: BTreeSet<(DriveId, u64)>,
    /// Columns of the part grid in the last frame; the grid fills the width.
    pub grid_columns: usize,
    /// Content heights of the three header cards in the last frame. The next frame sizes the
    /// cards to the tallest of them, with their content centred.
    pub header_content: [f32; 3],
    /// Height of the details panel in the last frame; the file card fills the same height.
    pub detail_height: f32,
    row_heights: RowHeights,
    /// Files each drive's last reply counted, and when that count last grew.
    arrivals: BTreeMap<DriveId, (u64, Option<i64>)>,
    /// Drives Windows is still copying to: their total is not the whole copy yet.
    receiving: BTreeSet<DriveId>,
    /// Packages of small files of each drive, from the last reply.
    pub packs: BTreeMap<DriveId, Vec<UploadPack>>,
    /// The package whose files are on screen.
    pub open_pack: Option<OpenPack>,
    /// Height of the text beside the ring in the last frame; the next frame centres it on the ring.
    pub ring_text_height: f32,
}

impl UploadsState {
    pub fn update(&mut self, drives: Vec<DriveUploadProgress>, now_ms: i64) {
        self.speed_by_drive.clear();
        self.confirmed_today_by_drive.clear();
        self.omitted.clear();
        self.transfer_since.clear();
        self.unlisted.clear();
        self.packs.clear();
        self.receiving.clear();
        self.current_speed_bytes_per_sec = 0;
        self.confirmed_today = 0;
        let mut total_speed = 0_u64;
        let mut total_confirmed = 0_u64;
        let mut newest_sample = None;
        self.telegram_wait_secs = drives
            .iter()
            .map(|drive| drive.telegram_wait_secs)
            .max()
            .unwrap_or(0);
        // only mounted drives reply: of the others, just what already finished is still true
        self.files.retain(|(of, _), file| {
            !(is_active(file.state) || file.state == UploadFileState::Failed)
                || drives.iter().any(|drive| &drive.drive == of)
        });

        for drive in drives {
            let id = drive.drive;
            let count = drive.files.len() as u64 + drive.omitted.files;
            let grew = match self.arrivals.get(&id) {
                Some(&(before, _)) if count > before => Some(now_ms),
                Some(&(_, at)) => at,
                None => None,
            };
            self.arrivals.insert(id.clone(), (count, grew));
            // staged: a file Windows has not closed yet
            if drive.stats.staged > 0
                || grew.is_some_and(|at| now_ms.saturating_sub(at) <= RECEIVING_MS)
            {
                self.receiving.insert(id.clone());
            }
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

            // a drive's reply lists all its live uploads: one no longer there was deleted
            let listed: BTreeSet<u64> = drive.files.iter().map(|file| file.node).collect();
            // beside packages, a failed file no longer listed was retried into its package
            let packed = !drive.packs.is_empty();
            self.files.retain(|(of, node), file| {
                *of != id
                    || listed.contains(node)
                    || !(is_active(file.state) || packed && file.state == UploadFileState::Failed)
            });
            if packed {
                self.packs.insert(id.clone(), drive.packs);
            }
            if let Some(since) = drive.transfer_since_ms {
                self.transfer_since.insert(id.clone(), since);
            }
            if drive.omitted.files > 0 {
                let kept = self.files.keys();
                self.unlisted.extend(
                    kept.filter(|(of, node)| *of == id && !listed.contains(node))
                        .cloned(),
                );
                self.omitted.insert(id.clone(), drive.omitted);
            }
            for mut file in drive.files {
                let key = (id.clone(), file.node);
                let previous = self.files.get(&key).cloned();
                let mut preserve_cancelled = false;
                if let Some(previous) = &previous {
                    if file.started_at_ms.is_none() {
                        file.started_at_ms = previous.started_at_ms;
                    }
                    if previous.state == UploadFileState::Cancelled
                        && previous.publication_id == file.publication_id
                    {
                        file = previous.clone();
                        preserve_cancelled = true;
                    }
                }
                if !preserve_cancelled {
                    self.real_progress
                        .insert(key.clone(), (file.publication_id, file.bytes_sent));
                }
                if let Some(previous) = &previous
                    && previous.publication_id == file.publication_id
                {
                    file.bytes_sent = file.bytes_sent.max(previous.bytes_sent);
                }
                // what an earlier try left on Telegram is done, and was never sent now
                if let Some(direct) = file.direct {
                    file.bytes_sent = file.bytes_sent.max(direct.resumed_bytes);
                }
                if is_active(file.state) {
                    self.session.insert(key.clone());
                }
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

        let session = &self.session;
        let transfers = &self.transfer_since;
        self.files.retain(|key, file| {
            let since = transfers.get(&key.0);
            let finished_recently = file.finished_at_ms.is_some_and(|finished| {
                now_ms.saturating_sub(finished) <= RECENT_FINISHED_MS
                    || since.is_some_and(|&since| finished >= since)
            });
            is_active(file.state) || session.contains(key) || finished_recently
        });
        let files = &self.files;
        self.real_progress.retain(|key, _| files.contains_key(key));
        self.row_heights
            .by_row
            .retain(|key, _| files.contains_key(key));
        self.canceling
            .retain(|key| files.get(key).is_some_and(|file| is_active(file.state)));
        self.pausing.retain(|key| files.contains_key(key));
        let packs = &self.packs;
        self.open_pack = self.open_pack.take().filter(|open| {
            packs
                .get(&open.drive)
                .is_some_and(|packs| packs.iter().any(|pack| pack.pack == open.pack))
        });
        self.ensure_selection();
    }

    /// The overall figures for the drives shown.
    pub fn totals(&self, now_ms: i64) -> UploadTotals {
        let shown = |drive: &DriveId| self.drive_filter.as_ref().is_none_or(|id| id == drive);
        let mut totals = UploadTotals::default();
        for (key, file) in &self.files {
            if shown(&key.0) && !self.unlisted.contains(key) {
                let since = self.transfer_since.get(&key.0).copied();
                totals.add_since(file, now_ms, since);
            }
        }
        for (drive, omitted) in &self.omitted {
            if shown(drive) {
                totals.merge(omitted);
            }
        }
        totals
    }

    /// Files not sent yet in what is shown, those the last reply had no room for included.
    pub fn unsent_count(&self) -> u64 {
        let shown = |drive: &DriveId| self.drive_filter.as_ref().is_none_or(|id| id == drive);
        let listed = self
            .files
            .iter()
            .filter(|(key, file)| {
                shown(&key.0)
                    && !matches!(
                        file.state,
                        UploadFileState::Confirmed
                            | UploadFileState::Cancelled
                            | UploadFileState::Unverified
                    )
            })
            .count() as u64;
        let omitted: u64 = self
            .omitted
            .iter()
            .filter(|(drive, _)| shown(drive))
            .map(|(_, totals)| totals.active)
            .sum();
        listed + omitted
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

    pub fn mark_cancelled_if_current(
        &mut self,
        drive: &str,
        node: u64,
        publication_id: [u8; 16],
        at_ms: i64,
    ) {
        if let Some(file) = self.files.get_mut(&(drive.to_owned(), node))
            && file.publication_id == publication_id
        {
            file.state = UploadFileState::Cancelled;
            file.finished_at_ms = Some(at_ms);
        }
        self.canceling.remove(&(drive.to_owned(), node));
    }

    pub fn mark_paused_if_current(
        &mut self,
        drive: &str,
        node: u64,
        publication_id: [u8; 16],
        paused: bool,
    ) {
        if let Some(file) = self.files.get_mut(&(drive.to_owned(), node))
            && file.publication_id == publication_id
        {
            file.state = if paused
                && file.part_size_bytes > PAUSE_CANCEL_LIMIT
                && file.in_flight_parts > 0
            {
                // the agent finishes a part this large before it stops
                UploadFileState::Pausing
            } else if paused {
                file.in_flight_parts = 0;
                UploadFileState::Paused
            } else {
                UploadFileState::Queued
            };
        }
        self.pausing.remove(&(drive.to_owned(), node));
    }
}

/// Not finished one way or the other.
fn is_active(state: UploadFileState) -> bool {
    matches!(
        state,
        UploadFileState::Queued
            | UploadFileState::Sending
            | UploadFileState::Pausing
            | UploadFileState::Paused
            | UploadFileState::Unverified
    )
}

/// The agent cancels a part up to this size on pause and finishes a larger one.
const PAUSE_CANCEL_LIMIT: u64 = 32 << 20;

/// The list shows what is being sent, then what waits (or needs the person), then what is over.
fn list_rank(file: &UploadFileProgress) -> u8 {
    match effective_state(file) {
        UploadFileState::Sending | UploadFileState::Pausing => 0,
        UploadFileState::Confirmed | UploadFileState::Cancelled => 2,
        _ => 1,
    }
}

fn state_order(state: UploadFileState) -> u8 {
    match state {
        UploadFileState::Sending | UploadFileState::Pausing => 0,
        UploadFileState::Queued | UploadFileState::Unverified => 1,
        UploadFileState::Paused => 2,
        UploadFileState::Failed => 3,
        UploadFileState::Confirmed => 4,
        UploadFileState::Cancelled => 5,
    }
}

pub fn state_label(state: UploadFileState) -> String {
    tr(match state {
        UploadFileState::Queued => "Queued",
        UploadFileState::Sending => "Sending",
        UploadFileState::Pausing => "Pausing...",
        UploadFileState::Paused => "Paused",
        UploadFileState::Confirmed => "Confirmed",
        UploadFileState::Failed => "Failed",
        UploadFileState::Cancelled => "Cancelled by you",
        UploadFileState::Unverified => "Needs your decision",
    })
    .into_owned()
}

pub fn state_icon(state: UploadFileState) -> &'static str {
    match state {
        UploadFileState::Queued => widgets::icon::HISTORY,
        UploadFileState::Sending => widgets::icon::UPLOAD,
        UploadFileState::Pausing => widgets::icon::STOP,
        UploadFileState::Paused => widgets::icon::STOP,
        UploadFileState::Confirmed => widgets::icon::DONE,
        UploadFileState::Failed | UploadFileState::Unverified => widgets::icon::WARNING,
        UploadFileState::Cancelled => widgets::icon::CLOSE,
    }
}

/// A file whose parts are already confirmed or on the wire is sending, even if the agent still
/// reports it as queued (its file is still being written).
pub fn effective_state(file: &UploadFileProgress) -> UploadFileState {
    match file.state {
        UploadFileState::Queued if file.confirmed_parts > 0 || file.in_flight_parts > 0 => {
            UploadFileState::Sending
        }
        state => state,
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

pub fn size_text(bytes: u64) -> String {
    format::bytes(bytes)
}

pub fn format_speed(bytes_per_sec: u64) -> String {
    localized(&format!("{:.1} MB/s", bytes_per_sec as f64 / 1_000_000.0))
}

/// A duration such as 3 min 40 s.
pub fn format_duration(seconds: u64) -> String {
    format::duration_secs(seconds)
}

/// Dividido em 141 partes de 33,6 MB, with the singular for one part.
pub fn split_title(total_parts: u32, part_size: u64) -> String {
    let size = size_text(part_size);
    if total_parts == 1 {
        trf("Split into {} part of {}", &["1".into(), size])
    } else {
        trf(
            "Split into {} parts of {}",
            &[total_parts.to_string(), size],
        )
    }
}

fn percent(file: &UploadFileProgress) -> u32 {
    if file.size == 0 {
        0
    } else {
        (u128::from(file.bytes_sent.min(file.size)) * 100 / u128::from(file.size)) as u32
    }
}

/// Why a direct copy is not moving, while it is still going on.
fn direct_wait(file: &UploadFileProgress) -> Option<(String, Option<u64>)> {
    let direct = file.direct.filter(|_| is_active(file.state))?;
    let reason = match direct.wait? {
        DirectWait::Telegram => "Telegram asked to wait",
        DirectWait::Network => "Waiting for the internet",
        DirectWait::Paused => "Paused",
        DirectWait::OtherCopies => "Waiting behind other copies",
    };
    Some((tr(reason).into_owned(), direct.wait_secs_left))
}

fn status_line(file: &UploadFileProgress, now_ms: i64) -> String {
    if let Some((reason, left)) = direct_wait(file) {
        return match left {
            Some(left) => trf("{} · gives up in {}", &[reason, format_duration(left)]),
            None => reason,
        };
    }
    match effective_state(file) {
        UploadFileState::Sending => {
            let step = step_states(file)
                .iter()
                .position(|state| *state == StepState::Current)
                .map_or(4, |index| index + 1);
            let progress = trf(
                "Step {} of {} · {}%",
                &[step.to_string(), "4".into(), percent(file).to_string()],
            );
            match state_timer(file, now_ms) {
                Some(timer) => format!("{progress} · {timer}"),
                None => progress,
            }
        }
        UploadFileState::Queued => {
            state_timer(file, now_ms).unwrap_or_else(|| tr("Queued").into_owned())
        }
        UploadFileState::Pausing => tr("Pausing...").into_owned(),
        UploadFileState::Paused => tr("Paused").into_owned(),
        UploadFileState::Confirmed => finished_line(file, now_ms),
        UploadFileState::Failed => match failure_reason(file) {
            Some(reason) => trf("Failed: {}", &[reason]),
            None => tr("Failed").into_owned(),
        },
        UploadFileState::Cancelled => tr("Cancelled by you").into_owned(),
        UploadFileState::Unverified => tr("Waiting for your decision").into_owned(),
    }
}

/// Why a failed upload failed, in the person's words.
fn failure_reason(file: &UploadFileProgress) -> Option<String> {
    file.error.as_deref().map(crate::model::localized_message)
}

/// The agent's transition time is the queue entry while queued and the claim time while sending.
fn state_timer(file: &UploadFileProgress, now_ms: i64) -> Option<String> {
    let since =
        |started: i64| format_duration(now_ms.saturating_sub(started).max(0) as u64 / 1_000);
    match effective_state(file) {
        UploadFileState::Queued => file
            .started_at_ms
            .map(|started| trf("Queued for {}", &[since(started)])),
        UploadFileState::Sending | UploadFileState::Pausing => file
            .started_at_ms
            .map(|started| trf("Sending for {}", &[since(started)])),
        UploadFileState::Paused => None,
        UploadFileState::Confirmed => {
            file.started_at_ms
                .zip(file.finished_at_ms)
                .map(|(started, finished)| {
                    trf(
                        "Finished in {}",
                        &[format_duration(
                            finished.saturating_sub(started).max(0) as u64 / 1_000,
                        )],
                    )
                })
        }
        UploadFileState::Failed | UploadFileState::Cancelled | UploadFileState::Unverified => None,
    }
}

fn finished_line(file: &UploadFileProgress, now_ms: i64) -> String {
    if let Some(total) = state_timer(file, now_ms) {
        return total;
    }
    match file.finished_at_ms {
        Some(finished) => trf(
            "Finished {} ago",
            &[format_duration(
                now_ms.saturating_sub(finished).max(0) as u64 / 1_000,
            )],
        ),
        None => tr("Done").into_owned(),
    }
}

fn confirmed_today_for(state: &UploadsState) -> u64 {
    state
        .drive_filter
        .as_ref()
        .and_then(|drive| state.confirmed_today_by_drive.get(drive).copied())
        .unwrap_or(state.confirmed_today)
}

/// Colours of the upload screen. The dark values are the approved design; the light theme keeps
/// the same roles with the light palette.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tones {
    pub text: Color32,
    pub muted: Color32,
    pub card: Color32,
    pub card_border: Color32,
    pub tile: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub selected_fill: Color32,
    pub hover_fill: Color32,
    pub success: Color32,
    pub success_fill: Color32,
    pub success_line: Color32,
    pub queued: Color32,
    pub track: Color32,
    pub waiting: Color32,
    pub danger: Color32,
    pub danger_fill: Color32,
    pub focus: Color32,
}

fn rgb(red: u8, green: u8, blue: u8) -> Color32 {
    Color32::from_rgb(red, green, blue)
}

impl Tones {
    /// The tones of the theme and accent the context currently shows.
    pub fn current(ctx: &egui::Context) -> Self {
        let theme = ctx.theme();
        let tones = Self::for_theme(theme);
        let palette = theme::Palette::current(ctx);
        // the default blue keeps the tones this screen was designed with
        if palette == theme::Palette::of(theme) {
            return tones;
        }
        Self {
            accent: palette.accent,
            accent_soft: palette.accent_soft,
            selected_fill: palette.accent_soft,
            focus: palette.focus,
            ..tones
        }
    }

    pub fn for_theme(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Self {
                text: rgb(0xE8, 0xEB, 0xEF),
                muted: rgb(0xA3, 0xAD, 0xBB),
                card: rgb(0x16, 0x1A, 0x20),
                card_border: rgb(0x2A, 0x31, 0x3B),
                tile: rgb(0x1D, 0x22, 0x2A),
                accent: rgb(0x4C, 0x8D, 0xFF),
                accent_soft: rgb(0x1B, 0x2B, 0x45),
                selected_fill: rgb(0x18, 0x21, 0x2F),
                hover_fill: rgb(0x1B, 0x20, 0x29),
                success: rgb(0x3F, 0xB2, 0x7F),
                success_fill: rgb(0x17, 0x34, 0x26),
                success_line: rgb(0x2F, 0x6B, 0x4E),
                queued: rgb(0x2A, 0x31, 0x3B),
                track: rgb(0x22, 0x28, 0x31),
                waiting: rgb(0x3A, 0x42, 0x50),
                danger: theme::DARK.danger,
                danger_fill: theme::DARK.danger_soft,
                focus: rgb(0xA3, 0xB5, 0xFF),
            },
            Theme::Light => Self {
                text: theme::LIGHT.text,
                muted: theme::LIGHT.muted,
                card: theme::LIGHT.surface,
                card_border: theme::LIGHT.border,
                tile: theme::LIGHT.surface_alt,
                accent: theme::LIGHT.accent,
                accent_soft: theme::LIGHT.accent_soft,
                selected_fill: theme::LIGHT.accent_soft,
                hover_fill: theme::LIGHT.surface_alt,
                success: theme::LIGHT.success,
                success_fill: theme::LIGHT.success_soft,
                success_line: theme::LIGHT.success,
                queued: theme::LIGHT.surface_alt,
                track: theme::LIGHT.surface_alt,
                waiting: theme::LIGHT.border,
                danger: theme::LIGHT.danger,
                danger_fill: theme::LIGHT.danger_soft,
                focus: theme::LIGHT.focus,
            },
        }
    }
}

/// Fill and border of a file row. Selected, hovered and focused rows each have one style.
pub fn row_style(selected: bool, hovered: bool, focused: bool, tones: &Tones) -> (Color32, Stroke) {
    let (fill, border) = if selected {
        (tones.selected_fill, Stroke::new(1.0, tones.accent))
    } else if hovered {
        (tones.hover_fill, Stroke::new(1.0, tones.waiting))
    } else {
        (tones.card, Stroke::new(1.0, tones.card_border))
    };
    if focused {
        (fill, Stroke::new(2.0, tones.focus))
    } else {
        (fill, border)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Done,
    Current,
    Waiting,
}

/// The four steps of an upload, derived from the parts: splitting is done once parts exist, and
/// sending is current while any part is still unconfirmed.
pub fn step_states(file: &UploadFileProgress) -> [StepState; 4] {
    use StepState::{Current, Done, Waiting};
    if file.state == UploadFileState::Confirmed {
        return [Done; 4];
    }
    if file.state == UploadFileState::Unverified {
        return [Done, Waiting, Waiting, Waiting];
    }
    if file.total_parts == 0 {
        return [Done, Current, Waiting, Waiting];
    }
    if file.confirmed_parts < file.total_parts {
        return [Done, Done, Current, Waiting];
    }
    [Done, Done, Done, Current]
}

/// Columns of the part grid for a width: squares at least ten pixels wide, filling the width.
pub fn part_grid_columns(width: f32) -> usize {
    ((width + PART_GAP) / (PART_MIN_WIDTH + PART_GAP))
        .floor()
        .max(1.0) as usize
}

/// Render the upload screen and return actions for the model to apply.
pub fn render(
    ui: &mut Ui,
    state: &mut UploadsState,
    drives: &[DriveInfo],
    now_ms: i64,
    failed: u64,
    failed_bytes: u64,
    write_mode: WriteMode,
) -> Vec<Action> {
    let mut actions = Vec::new();
    Frame::new()
        .inner_margin(Margin {
            left: PAGE_PADDING_X,
            right: PAGE_PADDING_X,
            top: PAGE_PADDING_TOP,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            actions = page(ui, state, drives, now_ms, failed, failed_bytes, write_mode);
        });
    actions
}

fn page(
    ui: &mut Ui,
    state: &mut UploadsState,
    drives: &[DriveInfo],
    now_ms: i64,
    failed: u64,
    failed_bytes: u64,
    write_mode: WriteMode,
) -> Vec<Action> {
    state.ensure_selection();
    let tones = Tones::current(ui.ctx());
    let mut actions = Vec::new();
    let pause_all_drive = state.drive_filter.clone();
    let shown_packs: Vec<(DriveId, UploadPack)> = state
        .packs
        .iter()
        .filter(|(drive, _)| {
            state
                .drive_filter
                .as_ref()
                .is_none_or(|selected| selected == *drive)
        })
        .flat_map(|(drive, packs)| {
            // numbered as listed: the agent starts over whenever the upload catches up
            packs.iter().zip(1..).map(|(pack, number)| {
                let mut pack = pack.clone();
                (pack.number, pack.of) = (number, packs.len() as u64);
                (drive.clone(), pack)
            })
        })
        .collect();
    let can_pause_all = shown_packs.iter().any(|(_, pack)| pack.sending > 0)
        || state.files.iter().any(|((drive, _), file)| {
            state
                .drive_filter
                .as_ref()
                .is_none_or(|selected| selected == drive)
                && matches!(
                    effective_state(file),
                    UploadFileState::Queued | UploadFileState::Sending
                )
        });
    let shown_states: Vec<UploadFileState> = state
        .files
        .iter()
        .filter(|((drive, _), _)| {
            state
                .drive_filter
                .as_ref()
                .is_none_or(|selected| selected == drive)
        })
        .map(|(_, file)| effective_state(file))
        .collect();
    let can_resume_all = shown_packs.iter().any(|(_, pack)| pack.paused > 0)
        || shown_states.contains(&UploadFileState::Paused);
    // a file still pausing is finishing its part: not paused yet
    let all_paused =
        can_resume_all && !can_pause_all && !shown_states.contains(&UploadFileState::Pausing);
    let unsent = state.unsent_count();
    ui.horizontal_wrapped(|ui| {
        widgets::title(ui, "Uploads", 22.0);
        if can_pause_all
            && upload_action_button(ui, Kind::Secondary, widgets::icon::STOP, "Pause all", true)
                .clicked()
        {
            actions.push(Action::PauseAllUploads {
                drive: pause_all_drive.clone(),
            });
        }
        if can_resume_all
            && upload_action_button(ui, Kind::Secondary, widgets::icon::PLAY, "Resume all", true)
                .clicked()
        {
            actions.push(Action::ResumeAllUploads {
                drive: pause_all_drive,
            });
        }
        if unsent > 0
            && upload_action_button(
                ui,
                Kind::Secondary,
                widgets::icon::CLOSE,
                "Cancel all",
                true,
            )
            .clicked()
        {
            actions.push(Action::AskCancelAll {
                drive: state.drive_filter.clone(),
                files: unsent,
            });
        }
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

    if state.telegram_wait_secs > 0 {
        widgets::banner(
            ui,
            widgets::Tone::Warning,
            widgets::icon::WARNING,
            &trf(
                "Telegram asked to wait: {} left",
                &[format_duration(state.telegram_wait_secs)],
            ),
            "",
            |_| {},
        );
        ui.add_space(theme::space::M);
    }

    let mut visible_files: Vec<_> = state
        .files
        .iter()
        .filter(|((drive, _), _)| {
            state
                .drive_filter
                .as_ref()
                .is_none_or(|selected| selected == drive)
        })
        .collect();
    // a stable sort of the map's order: rows of one rank and size never trade places
    visible_files.sort_by_key(|(_, file)| (list_rank(file), Reverse(file.size)));
    if write_mode == WriteMode::SaveSsd
        && visible_files.iter().any(|(_, file)| {
            matches!(
                effective_state(file),
                UploadFileState::Pausing | UploadFileState::Paused
            )
        })
    {
        widgets::banner(
            ui,
            widgets::Tone::Neutral,
            widgets::icon::INFO,
            "RAM buffer",
            "If Explorer is still copying in RAM mode, it waits when the buffer is full.",
            |_| {},
        );
        ui.add_space(theme::space::M);
    }
    let totals = state.totals(now_ms);
    let batch = batch_of(&totals);
    let ring = ring_state(&batch);
    let receiving = ring == RingState::Active
        && match state.drive_filter.as_ref() {
            Some(drive) => state.receiving.contains(drive),
            None => !state.receiving.is_empty(),
        };
    let history = match state.drive_filter.as_ref() {
        Some(drive) => state.history_by_drive.get(drive).unwrap_or(&state.history),
        None => &state.history,
    };
    let speed = history.smoothed_bytes_per_sec(now_ms).unwrap_or(0);
    let limit = state.upload_limit;
    // our limit can only hold what is being sent, and not while Telegram asks to wait
    let held = limit > 0
        && state.telegram_wait_secs == 0
        && visible_files.iter().any(|(_, file)| {
            matches!(
                effective_state(file),
                UploadFileState::Sending | UploadFileState::Pausing
            )
        });
    let figure = if all_paused {
        tr("Paused").into_owned()
    } else if held && speed == 0 {
        // between two chunks of a slow limit: held back, not stopped
        tr("Limited").into_owned()
    } else {
        speed_value(ring, speed)
    };
    let confirmed_today = confirmed_today_for(state);

    // The three header cards share one height: the tallest content of the last frame.
    let before = state.header_content;
    let tallest = before.iter().copied().fold(0.0_f32, f32::max);
    let height = |index: usize| CardHeight {
        tallest,
        before: before[index],
    };
    let mut measured = [0.0_f32; 3];
    let ring_text_before = state.ring_text_height;
    let mut ring_text_measured = 0.0_f32;
    // Three cards in a row need room for the words in their tiles; narrower, they stack.
    let stacked = ui.available_width() < HEADER_ROW_MIN;
    let counts = ActivityCounts {
        in_flight_parts: totals.in_flight_parts,
        queued_parts: totals.queued_parts,
        confirmed: confirmed_today,
        retrying: totals.retrying as usize,
        failed,
        failed_bytes,
    };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = CARD_GAP;
        if stacked {
            let natural = CardHeight {
                tallest: 0.0,
                before: 0.0,
            };
            measured[0] = progress_card(
                ui,
                &tones,
                &batch,
                Moving {
                    paused: all_paused,
                    receiving,
                },
                natural,
                ring_text_before,
                &mut ring_text_measured,
            );
            ui.add_space(CARD_GAP);
            measured[1] = speed_card(ui, &tones, history, &figure, now_ms, limit, natural);
            ui.add_space(CARD_GAP);
            measured[2] = activity_card(ui, &tones, counts, natural);
        } else {
            ui.columns(3, |columns| {
                measured[0] = progress_card(
                    &mut columns[0],
                    &tones,
                    &batch,
                    Moving {
                        paused: all_paused,
                        receiving,
                    },
                    height(0),
                    ring_text_before,
                    &mut ring_text_measured,
                );
                measured[1] = speed_card(
                    &mut columns[1],
                    &tones,
                    history,
                    &figure,
                    now_ms,
                    limit,
                    height(1),
                );
                measured[2] = activity_card(&mut columns[2], &tones, counts, height(2));
            });
        }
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
    // Last use of the history: the measured heights can be stored after it.
    remember_heights(ui, &mut state.header_content, measured);
    remember(ui, &mut state.ring_text_height, ring_text_measured);
    let key = state.selected.clone();
    let canceling = key
        .as_ref()
        .is_some_and(|key| state.canceling.contains(key));
    let pausing = key.as_ref().is_some_and(|key| state.pausing.contains(key));
    let detail = Detail {
        file: selected.as_ref(),
        key,
        canceling,
        pausing,
        speed: (speed > 0 || limit == 0).then_some(speed),
        now_ms,
    };
    // One heading above both columns, so the file card and the details card start on one line.
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), LIST_HEADING_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            widgets::title(ui, "Files", 16.0);
            // every row not drawn here is still counted in the figures above
            let listed = visible_files.len() as u64
                + shown_packs
                    .iter()
                    .map(|(_, pack)| pack.files.saturating_sub(pack.rows))
                    .sum::<u64>();
            let hidden = totals.files.saturating_sub(listed);
            if hidden > 0 {
                widgets::muted(ui, trf("{} more not listed", &[hidden.to_string()]));
            }
        },
    );
    // while Windows is still copying the ring's card already says this
    if !shown_packs.is_empty() && !receiving {
        let received = totals.active + totals.finished_files;
        received_and_sent(
            ui,
            &tones,
            (received, totals.total_bytes),
            (totals.finished_files, totals.sent_bytes),
        );
    }
    // while Windows copies, neither the packages nor the files of the last one have a total yet
    let so_far = shown_packs
        .iter()
        .filter(|(drive, _)| state.receiving.contains(drive))
        .count();
    if so_far > 0 {
        let line = if so_far == 1 {
            tr("1 package so far · Windows is still copying").into_owned()
        } else {
            trf(
                "{} packages so far · Windows is still copying",
                &[so_far.to_string()],
            )
        };
        caption(ui, &line, TEXT_BODY, tones.muted);
    }
    ui.add_space(ui.spacing().item_spacing.y);
    let open = state.open_pack.clone();
    let opened = open.as_ref().and_then(|open| {
        shown_packs
            .iter()
            .find(|(drive, pack)| *drive == open.drive && pack.pack == open.pack)
    });
    let shown_open = opened.and(open.as_ref());
    // The file card fills the height of the details panel measured in the last frame.
    let column_height = state.detail_height;
    if ui.available_width() >= SIDE_BY_SIDE_MIN {
        let (list_width, column_height) = if opened.is_some() {
            let rest = ui.available_width() - LIST_WIDTH - COLUMN_GAP;
            (rest, column_height.max(LIST_STACKED_HEIGHT))
        } else {
            (LIST_WIDTH, column_height)
        };
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(list_width);
                file_list(
                    ui,
                    &tones,
                    &mut PackList {
                        packs: &shown_packs,
                        receiving: &state.receiving,
                        open: shown_open,
                        now_ms,
                        actions: &mut actions,
                    },
                    &visible_files,
                    &mut state.selected,
                    &mut state.row_heights,
                    column_height,
                );
            });
            // The horizontal item spacing is part of the gap, so the column gap comes out as designed.
            ui.add_space(COLUMN_GAP - ui.spacing().item_spacing.x);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                let height = match opened {
                    Some((drive, pack)) => {
                        let around = Around::of(&shown_packs, &state.receiving, drive, pack);
                        pack_panel(ui, &tones, drive, pack, around, &mut actions)
                    }
                    None => detail_panel(ui, &tones, detail, &mut state.grid_columns, &mut actions),
                };
                remember(ui, &mut state.detail_height, height);
            });
        });
    } else {
        // Stacked, nothing sets the height: keep a few rows in sight.
        let height = if visible_files.len() + shown_packs.len() > 1 {
            LIST_STACKED_HEIGHT
        } else {
            0.0
        };
        file_list(
            ui,
            &tones,
            &mut PackList {
                packs: &shown_packs,
                receiving: &state.receiving,
                open: shown_open,
                now_ms,
                actions: &mut actions,
            },
            &visible_files,
            &mut state.selected,
            &mut state.row_heights,
            height,
        );
        ui.add_space(theme::space::L);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            let height = match opened {
                Some((drive, pack)) => {
                    let around = Around::of(&shown_packs, &state.receiving, drive, pack);
                    pack_panel(ui, &tones, drive, pack, around, &mut actions)
                }
                None => detail_panel(ui, &tones, detail, &mut state.grid_columns, &mut actions),
            };
            remember(ui, &mut state.detail_height, height);
        });
    }
    actions
}

/// The counts of the activity card.
#[derive(Debug, Clone, Copy)]
struct ActivityCounts {
    in_flight_parts: u64,
    queued_parts: u64,
    confirmed: u64,
    retrying: usize,
    failed: u64,
    failed_bytes: u64,
}

/// The height a header card is given: the tallest content of the last frame, and the content
/// this card had then (its own content is centred in the tallest height).
#[derive(Debug, Clone, Copy)]
struct CardHeight {
    tallest: f32,
    before: f32,
}

/// Keep a measured height for the next frame; ask for a repaint when it changed.
fn remember(ui: &Ui, slot: &mut f32, measured: f32) {
    if (measured - *slot).abs() > 0.5 {
        *slot = measured;
        ui.ctx().request_repaint();
    }
}

fn remember_heights(ui: &Ui, slots: &mut [f32; 3], measured: [f32; 3]) {
    for (slot, value) in slots.iter_mut().zip(measured) {
        remember(ui, slot, value);
    }
}

/// A card in the card colours. `min_inner` is its least content height. The card also returns
/// its rect, so that callers can measure it.
fn card<R>(
    ui: &mut Ui,
    tones: &Tones,
    margin: Margin,
    min_inner: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> (R, Rect) {
    let response = Frame::new()
        .fill(tones.card)
        .stroke(Stroke::new(1.0, tones.card_border))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(min_inner);
            add(ui)
        });
    (response.inner, response.response.rect)
}

/// The width of one line of text at this size, for placing things beside it.
fn text_width(ui: &Ui, text: &str, size: f32) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_owned(),
            egui::FontId::proportional(size),
            Color32::PLACEHOLDER,
        )
        .size()
        .x
}

/// The text with a line break where a word no longer fits in `width`. egui itself breaks a
/// line before a space that does not fit, which starts the next line with that space.
fn break_lines(ui: &Ui, text: &str, size: f32, width: f32) -> String {
    let mut out = String::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && text_width(ui, &candidate, size) > width {
            out.push_str(&line);
            out.push('\n');
            line = word.to_owned();
        } else {
            line = candidate;
        }
    }
    out.push_str(&line);
    out
}

/// A line of muted text at a fixed size. The default small text is too small on this page.
fn caption(ui: &mut Ui, text: &str, size: f32, color: Color32) {
    ui.add(Label::new(
        RichText::new(tr(text).into_owned()).size(size).color(color),
    ));
}

/// One of the three header cards. Every card is as tall as the tallest content of the last
/// frame, and each card's content sits in the middle. Returns this card's content height.
fn header_card(ui: &mut Ui, tones: &Tones, height: CardHeight, add: impl FnOnce(&mut Ui)) -> f32 {
    let inner = height.tallest.max(0.0);
    let offset = ((inner - height.before) / 2.0).max(0.0);
    let (content, _) = card(ui, tones, Margin::same(CARD_PADDING), inner, |ui| {
        ui.add_space(offset);
        ui.vertical(add).response.rect.height()
    });
    content
}

/// What the overall ring counts: the uploads still queued or sending plus the ones confirmed in
/// the last ten minutes. Older finished uploads stay in the list but not in the ring.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Batch {
    pub sent_bytes: u64,
    pub total_bytes: u64,
    pub active: usize,
    pub finished_files: usize,
    pub finished_bytes: u64,
}

pub fn current_batch<'a>(
    files: impl IntoIterator<Item = &'a UploadFileProgress>,
    now_ms: i64,
) -> Batch {
    let mut totals = UploadTotals::default();
    for file in files {
        totals.add(file, now_ms);
    }
    batch_of(&totals)
}

fn batch_of(totals: &UploadTotals) -> Batch {
    Batch {
        sent_bytes: totals.sent_bytes,
        total_bytes: totals.total_bytes,
        active: totals.active as usize,
        finished_files: totals.finished_files as usize,
        finished_bytes: totals.finished_bytes,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingState {
    /// Something is queued or sending: the ring shows how much of the batch is sent.
    Active,
    /// Nothing is left, and the batch has uploads confirmed in the last ten minutes.
    Finished,
    /// Nothing is queued and nothing finished recently.
    Empty,
}

pub fn ring_state(batch: &Batch) -> RingState {
    if batch.active > 0 {
        RingState::Active
    } else if batch.finished_files > 0 {
        RingState::Finished
    } else {
        RingState::Empty
    }
}

/// "2 files · 4.8 GB in the last 10 min": the second line of the finished state.
pub fn finished_summary(batch: &Batch) -> String {
    let size = size_text(batch.finished_bytes);
    if batch.finished_files == 1 {
        trf("{} file · {} in the last 10 min", &["1".into(), size])
    } else {
        trf(
            "{} files · {} in the last 10 min",
            &[batch.finished_files.to_string(), size],
        )
    }
}

/// The speed card's figure: "Idle" when nothing is moving, otherwise the smoothed speed.
pub fn speed_value(ring: RingState, speed: u64) -> String {
    if ring != RingState::Active || speed == 0 {
        tr("Idle").into_owned()
    } else {
        format_speed(speed)
    }
}

/// How the uploads on the card are moving.
#[derive(Clone, Copy)]
struct Moving {
    paused: bool,
    /// Windows is still copying: the total is not the whole copy yet.
    receiving: bool,
}

fn progress_card(
    ui: &mut Ui,
    tones: &Tones,
    batch: &Batch,
    moving: Moving,
    height: CardHeight,
    text_before: f32,
    text_measured: &mut f32,
) -> f32 {
    let Moving { paused, receiving } = moving;
    header_card(ui, tones, height, |ui| {
        // Narrow, or nothing moving: the ring sits above its text, centred in the card. It
        // shrinks to the width it has.
        if receiving
            || ui.available_width() < RING_TEXT_MIN
            || ring_state(batch) != RingState::Active
        {
            let size = RING_SIZE.min(ui.available_width());
            ui.vertical_centered(|ui| {
                if receiving {
                    receiving_ring(ui, tones, size);
                } else {
                    progress_ring(ui, tones, batch, size);
                }
                ui.add_space(theme::space::S);
                progress_text(ui, tones, batch, paused, receiving);
            });
        } else {
            // Wide: the ring and its text share a row as tall as the ring. The text starts at the
            // offset that centres it, using its height from the last frame.
            let offset = if text_before > 0.0 {
                ((RING_SIZE - text_before) / 2.0).max(0.0)
            } else {
                0.0
            };
            // The ring and its text as a whole sit in the middle of the card.
            // The item spacing after the ring is part of the gap to the text.
            let gap = ui.spacing().item_spacing.x;
            let row = RING_SIZE + gap + theme::space::L + ring_text_width(ui, batch);
            let side = ((ui.available_width() - row) / 2.0).max(0.0);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), RING_SIZE),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add_space(side);
                    progress_ring(ui, tones, batch, RING_SIZE);
                    ui.add_space(theme::space::L);
                    let text = ui.vertical(|ui| {
                        ui.add_space(offset);
                        progress_text(ui, tones, batch, paused, false);
                    });
                    *text_measured = (text.response.rect.height() - offset).max(0.0);
                },
            );
        }
    })
}

/// The width of the widest line beside the ring, as `progress_text` draws it (the active state).
fn ring_text_width(ui: &Ui, batch: &Batch) -> f32 {
    let measure = |text: &str, font: egui::FontId| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
            .size()
            .x
    };
    let sent = sent_of_total(batch.sent_bytes, batch.total_bytes);
    measure(
        &tr("All in progress"),
        egui::FontId::proportional(TEXT_CAPTION),
    )
    .max(measure(&sent, widgets::semibold(18.0)))
}

/// The lines beside the ring: the sent amount, or the finished or empty state.
fn progress_text(ui: &mut Ui, tones: &Tones, batch: &Batch, paused: bool, receiving: bool) {
    match ring_state(batch) {
        // no "of": the total is only what Windows handed over so far
        RingState::Active if receiving => {
            let heading = if paused {
                "Paused"
            } else {
                "Windows is still copying"
            };
            caption(ui, heading, TEXT_CAPTION, tones.muted);
            let sent = batch.finished_files as u64;
            received_and_sent(
                ui,
                tones,
                (batch.active as u64 + sent, batch.total_bytes),
                (sent, batch.sent_bytes),
            );
        }
        RingState::Active => {
            let heading = if paused { "Paused" } else { "All in progress" };
            caption(ui, heading, TEXT_CAPTION, tones.muted);
            widgets::title(
                ui,
                &sent_of_total(batch.sent_bytes, batch.total_bytes),
                18.0,
            );
        }
        RingState::Finished => {
            widgets::title(ui, "All uploaded", 18.0);
            caption(ui, &finished_summary(batch), TEXT_BODY, tones.muted);
        }
        RingState::Empty => {
            widgets::title(ui, "Nothing uploading", 18.0);
        }
    }
}

/// The sent amount in the unit of the total, like 1,3 de 4,8 GB.
fn sent_of_total(sent: u64, total: u64) -> String {
    let total_text = format::bytes(total);
    let unit = total_text.rsplit(' ').next().unwrap_or("B");
    let divisor = match unit {
        "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "PB" => 1e15,
        _ => 1.0,
    };
    trf(
        "{} of {}",
        &[
            localized(&format!("{:.1}", sent as f64 / divisor)),
            total_text.clone(),
        ],
    )
}

/// Degrees between two points of the progress arc: half a degree keeps its edges true curves.
const ARC_DEGREES_PER_POINT: f32 = 0.5;

/// The centre line of the progress arc, from the top of the ring clockwise through `sweep`
/// radians, and the centres of its two round caps.
#[derive(Debug, Clone, PartialEq)]
pub struct ArcGeometry {
    pub points: Vec<Pos2>,
    pub start_cap: Pos2,
    pub end_cap: Pos2,
}

pub fn arc_geometry(center: Pos2, radius: f32, sweep: f32) -> ArcGeometry {
    let start = -std::f32::consts::FRAC_PI_2;
    let segments = ((sweep.to_degrees() / ARC_DEGREES_PER_POINT).ceil() as usize).max(1);
    let points: Vec<Pos2> = (0..=segments)
        .map(|index| {
            let angle = start + sweep * index as f32 / segments as f32;
            Pos2::new(
                center.x + radius * angle.cos(),
                center.y + radius * angle.sin(),
            )
        })
        .collect();
    let start_cap = points[0];
    let end_cap = points[points.len() - 1];
    ArcGeometry {
        points,
        start_cap,
        end_cap,
    }
}

/// The band of the progress arc: the arc's centre line widened by half the width on each side,
/// along the radius, so it lies on the track's circle. Like egui's own strokes, the edges fade
/// over `feather` (one pixel, in points), centred on the edge: the band is never wider than the
/// track it sits on.
pub fn arc_band(
    center: Pos2,
    radius: f32,
    width: f32,
    sweep: f32,
    color: Color32,
    feather: f32,
) -> Mesh {
    let points = arc_geometry(center, radius, sweep).points;
    let half = width / 2.0;
    let clear = fade(color, 0);
    // From the inner feather edge out to the outer one: (offset from the centre line, colour).
    let rings = [
        (-(half + feather / 2.0), clear),
        (-(half - feather / 2.0), color),
        (half - feather / 2.0, color),
        (half + feather / 2.0, clear),
    ];
    let mut mesh = Mesh::default();
    for (offset, colour) in rings {
        for point in &points {
            let direction = (*point - center) / radius;
            mesh.colored_vertex(center + direction * (radius + offset), colour);
        }
    }
    let count = points.len() as u32;
    for ring in 0..rings.len() as u32 - 1 {
        for index in 0..count - 1 {
            let inner = ring * count + index;
            let outer = (ring + 1) * count + index;
            mesh.add_triangle(inner, inner + 1, outer);
            mesh.add_triangle(inner + 1, outer + 1, outer);
        }
    }
    mesh
}

/// Monotone cubic interpolation (Fritsch-Carlson) between evenly spaced values: `per_segment`
/// samples for each gap, then the last value. The curve follows the data without overshooting
/// its neighbours, so it never dips below zero for non-negative values.
pub fn monotone_curve(values: &[f32], per_segment: usize) -> Vec<f32> {
    let Some(&last) = values.last() else {
        return Vec::new();
    };
    if values.len() < 2 || per_segment == 0 {
        return values.to_vec();
    }
    let segments = values.len() - 1;
    let delta: Vec<f32> = values.windows(2).map(|pair| pair[1] - pair[0]).collect();
    // Tangents: flat where the data turns, the average of the two gaps elsewhere.
    let mut slope = vec![delta[0]];
    slope.extend(delta.windows(2).map(|pair| {
        if pair[0] * pair[1] <= 0.0 {
            0.0
        } else {
            (pair[0] + pair[1]) / 2.0
        }
    }));
    slope.push(delta[segments - 1]);
    // Clamp the tangents so that no segment overshoots its neighbours.
    for (index, &gap) in delta.iter().enumerate() {
        if gap.abs() <= 1e-12 {
            slope[index] = 0.0;
            slope[index + 1] = 0.0;
            continue;
        }
        let a = slope[index] / gap;
        let b = slope[index + 1] / gap;
        let length = a * a + b * b;
        if length > 9.0 {
            let tau = 3.0 / length.sqrt();
            slope[index] = tau * a * gap;
            slope[index + 1] = tau * b * gap;
        }
    }
    let mut curve = Vec::with_capacity(segments * per_segment + 1);
    for (pair, tangents) in values.windows(2).zip(slope.windows(2)) {
        let (y0, y1, m0, m1) = (pair[0], pair[1], tangents[0], tangents[1]);
        for step in 0..per_segment {
            let t = step as f32 / per_segment as f32;
            let (t2, t3) = (t * t, t * t * t);
            curve.push(
                (2.0 * t3 - 3.0 * t2 + 1.0) * y0
                    + (t3 - 2.0 * t2 + t) * m0
                    + (3.0 * t2 - 2.0 * t3) * y1
                    + (t3 - t2) * m1,
            );
        }
    }
    curve.push(last);
    curve
}

/// A ring of `width` centred on `radius`. egui draws a circle's stroke outside its radius, so
/// the circle is set in by half the width: the band then lies exactly where the arc's does.
fn ring_stroke(painter: &egui::Painter, center: Pos2, radius: f32, width: f32, color: Color32) {
    painter.circle_stroke(center, radius - width / 2.0, Stroke::new(width, color));
}

/// The ring while Windows is still copying: a plain track, with no share of a growing total.
fn receiving_ring(ui: &mut Ui, tones: &Tones, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let radius = (size - RING_STROKE) / 2.0;
    let painter = ui.painter();
    ring_stroke(painter, rect.center(), radius, RING_STROKE, tones.track);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        widgets::icon::UPLOAD,
        widgets::icon_font(26.0),
        tones.accent,
    );
}

fn progress_ring(ui: &mut Ui, tones: &Tones, batch: &Batch, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let center = rect.center();
    let radius = (size - RING_STROKE) / 2.0;
    let painter = ui.painter();
    match ring_state(batch) {
        RingState::Active => {
            let percent = if batch.total_bytes == 0 {
                0
            } else {
                (u128::from(batch.sent_bytes.min(batch.total_bytes)) * 100
                    / u128::from(batch.total_bytes)) as u32
            };
            // The track and the arc share the radius and the width, so no edge peeks out.
            ring_stroke(painter, center, radius, RING_STROKE, tones.track);
            if percent > 0 {
                let sweep = std::f32::consts::TAU * percent as f32 / 100.0;
                let arc = arc_geometry(center, radius, sweep);
                // The band on the track's circle, then round caps: discs of half the stroke width
                // at its two ends, in the same colour.
                painter.add(Shape::mesh(arc_band(
                    center,
                    radius,
                    RING_STROKE,
                    sweep,
                    tones.accent,
                    1.0 / ui.ctx().pixels_per_point(),
                )));
                for cap in [arc.start_cap, arc.end_cap] {
                    painter.circle_filled(cap, RING_STROKE / 2.0, tones.accent);
                }
            }
            painter.text(
                center,
                Align2::CENTER_CENTER,
                format!("{percent}%"),
                widgets::semibold(22.0),
                tones.text,
            );
        }
        RingState::Finished => {
            // Everything is uploaded: a full green ring with a check mark.
            ring_stroke(painter, center, radius, RING_STROKE, tones.success);
            painter.text(
                center,
                Align2::CENTER_CENTER,
                widgets::icon::DONE,
                widgets::icon_font(26.0),
                tones.success,
            );
        }
        RingState::Empty => {
            // Nothing uploading: a neutral ring without progress.
            ring_stroke(painter, center, radius, RING_STROKE, tones.waiting);
            painter.text(
                center,
                Align2::CENTER_CENTER,
                "—",
                widgets::semibold(22.0),
                tones.muted,
            );
        }
    }
}

/// The heading row of a header card, with an optional figure at the right. The row has one
/// height in every card, so the headings of neighbouring cards line up.
fn card_heading(ui: &mut Ui, label: &str, figure: Option<&str>) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), CARD_HEADING_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            widgets::muted(ui, label);
            if let Some(figure) = figure {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    widgets::title(ui, figure, 18.0);
                });
            }
        },
    );
}

/// The speed card. Its chart takes the height the other cards leave it, so its heading starts on
/// the line of the others and its caption ends on theirs. Returns the content height the card
/// would have at the chart's least height, which is what the card height is measured from.
fn speed_card(
    ui: &mut Ui,
    tones: &Tones,
    history: &SpeedHistory,
    figure: &str,
    now_ms: i64,
    limit: u64,
    height: CardHeight,
) -> f32 {
    // `before` is the height at the least chart height, so the rest is what is not chart.
    let chart_height = (height.tallest - (height.before - CHART_HEIGHT)).max(CHART_HEIGHT);
    let fill = CardHeight {
        tallest: height.tallest,
        before: height.tallest,
    };
    let content = header_card(ui, tones, fill, |ui| {
        card_heading(ui, "Speed", Some(figure));
        ui.add_space(theme::space::S);
        speed_chart(ui, tones, history, now_ms, chart_height);
        ui.add_space(theme::space::XS);
        ui.horizontal_wrapped(|ui| {
            caption(
                ui,
                "5-second bars · dashed average",
                TEXT_CAPTION,
                tones.muted,
            );
            caption(ui, "Last 5 minutes", TEXT_CAPTION, tones.muted);
            if limit > 0 {
                let text = trf("Limit: {} MB/s", &[crate::speed::megabytes(limit)]);
                caption(ui, &text, TEXT_CAPTION, tones.muted);
            }
        });
    });
    content - chart_height + CHART_HEIGHT
}

fn speed_chart(ui: &mut Ui, tones: &Tones, history: &SpeedHistory, now_ms: i64, height: f32) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    // The chart is only paint: this is what a screen reader gets instead.
    let summary = chart_summary(history, now_ms);
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, summary.as_str()));
    let plot = rect.shrink2(vec2(0.0, 6.0));
    let painter = ui.painter();
    painter.line_segment(
        [
            Pos2::new(plot.left(), plot.bottom()),
            Pos2::new(plot.right(), plot.bottom()),
        ],
        Stroke::new(1.0, tones.card_border),
    );
    let buckets = history.bucket_averages(now_ms);
    let profile = speed_profile(&buckets);
    let bucket_width = plot.width() / profile.len() as f32;
    let bar_width = (bucket_width * 0.72).max(1.0).min(bucket_width);
    for (index, value) in profile.iter().enumerate() {
        if *value <= 0.0 {
            continue;
        }
        let left = plot.left() + bucket_width * index as f32;
        let top = plot.bottom() - plot.height() * value;
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(left + (bucket_width - bar_width) / 2.0, top),
                Pos2::new(left + (bucket_width + bar_width) / 2.0, plot.bottom()),
            ),
            CornerRadius::same(1),
            tones.accent,
        );
    }

    if let Some(average) = speed_average_height(&buckets) {
        let y = plot.bottom() - plot.height() * average;
        let dash = 6.0;
        let gap = 4.0;
        let stroke = Stroke::new(1.5, tones.text);
        let mut x = plot.left();
        while x < plot.right() {
            let end = (x + dash).min(plot.right());
            painter.line_segment([Pos2::new(x, y), Pos2::new(end, y)], stroke);
            x = end + gap;
        }
    }
    // the whole column answers, however short its bar is
    let hovered = response.hover_pos().and_then(|pos| {
        let index = ((pos.x - plot.left()) / bucket_width).max(0.0) as usize;
        Some(bar_tip((*buckets.get(index)?)?, buckets.len() - 1 - index))
    });
    if let Some(tip) = hovered {
        response.on_hover_text_at_pointer(tip);
    }
}

/// A bar in words: its speed, and how many buckets ago it was.
fn bar_tip(rate: u64, age: usize) -> String {
    let speed = format_speed(rate);
    let secs = age as i64 * BUCKET_MS / 1_000;
    match (secs / 60, secs % 60) {
        (0, 0) => trf("{} \u{b7} now", &[speed]),
        (0, secs) => trf("{} \u{b7} {} s ago", &[speed, secs.to_string()]),
        (mins, secs) => trf(
            "{} \u{b7} {} min {} s ago",
            &[speed, mins.to_string(), secs.to_string()],
        ),
    }
}

/// The speed chart in words: the current rate and the five-minute average and peak.
fn chart_summary(history: &SpeedHistory, now_ms: i64) -> String {
    match speed_window_stats(&history.bucket_averages(now_ms)) {
        Some((average, peak)) => trf(
            "Upload speed chart, last 5 minutes: now {}, average {}, peak {}.",
            &[
                format_speed(history.smoothed_bytes_per_sec(now_ms).unwrap_or(0)),
                format_speed(average as u64),
                format_speed(peak as u64),
            ],
        ),
        None => tr("Upload speed chart, last 5 minutes: no uploads.").into_owned(),
    }
}

/// Scale each bar from half the populated-window average to the window peak.
pub fn speed_profile(buckets: &[Option<u64>]) -> Vec<f32> {
    let Some((average, peak)) = speed_window_stats(buckets) else {
        return vec![0.0; buckets.len()];
    };
    let floor = average / 2.0;
    let scale = peak - floor;
    buckets
        .iter()
        .map(|value| value.map_or(0.0, |rate| ((rate as f64 - floor).max(0.0) / scale) as f32))
        .collect()
}

fn speed_average_height(buckets: &[Option<u64>]) -> Option<f32> {
    let (average, peak) = speed_window_stats(buckets)?;
    let floor = average / 2.0;
    Some(((average - floor) / (peak - floor)) as f32)
}

fn speed_window_stats(buckets: &[Option<u64>]) -> Option<(f64, f64)> {
    let (sum, count, peak) = buckets
        .iter()
        .flatten()
        .fold((0_u128, 0_u128, 0_u64), |(sum, count, peak), rate| {
            (sum + u128::from(*rate), count + 1, peak.max(*rate))
        });
    (count > 0 && peak > 0).then_some((sum as f64 / count as f64, peak as f64))
}

/// Used by the chart-geometry regression tests.
#[cfg(test)]
fn chart_points(curve: &[f32], plot: Rect) -> Vec<Pos2> {
    let last = (curve.len() - 1).max(1) as f32;
    curve
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let x = plot.left() + plot.width() * index as f32 / last;
            Pos2::new(x, plot.bottom() - plot.height() * value)
        })
        .collect()
}

fn fade(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

fn activity_card(ui: &mut Ui, tones: &Tones, counts: ActivityCounts, height: CardHeight) -> f32 {
    header_card(ui, tones, height, |ui| {
        card_heading(ui, "Activity", None);
        ui.add_space(theme::space::S);
        ui.columns(2, |columns| {
            count_tile(
                &mut columns[0],
                tones,
                "In flight parts",
                counts.in_flight_parts,
            );
            count_tile(&mut columns[1], tones, "Queued parts", counts.queued_parts);
        });
        ui.add_space(theme::space::S);
        ui.columns(2, |columns| {
            count_tile(&mut columns[0], tones, "Confirmed today", counts.confirmed);
            count_tile(&mut columns[1], tones, "Retrying", counts.retrying);
        });
        ui.add_space(theme::space::S);
        ui.horizontal(|ui| {
            widgets::small_muted(ui, "Failed");
            ui.add_space(theme::space::XS);
            ui.label(
                RichText::new(format!(
                    "{} · {}",
                    counts.failed,
                    format::bytes(counts.failed_bytes)
                ))
                .size(TEXT_BODY)
                .color(tones.text),
            );
        });
    })
}

fn count_tile(ui: &mut Ui, tones: &Tones, label: &str, value: impl std::fmt::Display) {
    Frame::new()
        .fill(tones.tile)
        .corner_radius(CornerRadius::same(TILE_RADIUS))
        .inner_margin(Margin::symmetric(TILE_PADDING_X, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // The label wraps onto a second line when the tile is narrow, never cut off.
            // Left-aligned on its own layout: a justified parent would stretch the wrapped line.
            // The label sits at the bottom of its two lines, so every label is the same distance
            // above its value.
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), TILE_LABEL_HEIGHT),
                Layout::bottom_up(Align::Min),
                |ui| {
                    // The area is at least two lines tall, whatever the label needs.
                    ui.set_min_height(TILE_LABEL_HEIGHT);
                    let name = tr(label).into_owned();
                    let text = break_lines(ui, &name, TEXT_TILE, ui.available_width());
                    ui.add(Label::new(
                        RichText::new(text).size(TEXT_TILE).color(tones.muted),
                    ))
                    // Screen readers get the label without the line break.
                    .widget_info(|| WidgetInfo::labeled(Role::Label, true, &name));
                },
            );
            widgets::title(ui, &value.to_string(), 18.0);
        });
}

/// The message of an empty card, centred in the card's `height`.
fn empty_message(ui: &mut Ui, text: &str, height: f32) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), height),
        Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| widgets::muted(ui, text),
    );
}

/// The file list card, as tall as the details panel (`column_height`, from the last frame).
fn file_list(
    ui: &mut Ui,
    tones: &Tones,
    list: &mut PackList<'_>,
    files: &[(&(DriveId, u64), &UploadFileProgress)],
    selected: &mut Option<(DriveId, u64)>,
    heights: &mut RowHeights,
    column_height: f32,
) {
    let now_ms = list.now_ms;
    // The frame adds the padding and the stroke on both sides, so the column comes out as tall
    // as the details panel.
    let inner =
        (column_height - 2.0 * (f32::from(CARD_PADDING) + CARD_STROKE)).max(LIST_MIN_HEIGHT);
    card(ui, tones, Margin::same(CARD_PADDING), inner, |ui| {
        if let Some(open) = list.open {
            pack_files(ui, tones, open, now_ms, inner, list.actions);
            return;
        }
        if files.is_empty() && list.packs.is_empty() {
            empty_message(ui, "No uploads yet", inner);
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("upload-file-list")
            .max_height(inner)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin {
                        right: theme::space::S as i8,
                        ..Margin::ZERO
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let width = ui.available_width();
                        if heights.width != width {
                            *heights = RowHeights {
                                width,
                                ..RowHeights::default()
                            };
                        }
                        // a thousand files a row: there are never many
                        for (drive, pack) in list.packs {
                            let around = Around::of(list.packs, list.receiving, drive, pack);
                            if pack_row(ui, tones, drive, pack, around).clicked() {
                                list.actions.push(Action::OpenPack {
                                    drive: drive.clone(),
                                    pack: pack.pack,
                                    offset: 0,
                                });
                            }
                            ui.add_space(6.0);
                        }
                        let near = ui.clip_rect().expand2(vec2(0.0, ROW_OVERSCAN));
                        for &(key, file) in files {
                            let id = row_id(ui, key);
                            let top = ui.cursor().top();
                            match heights.by_row.get(key).copied().or(heights.last) {
                                // a focused row stays, or the keyboard would lose its place
                                Some(height)
                                    if (top > near.bottom() || top + height < near.top())
                                        && !ui.memory(|memory| memory.has_focus(id)) =>
                                {
                                    ui.allocate_space(vec2(width, height));
                                }
                                _ => {
                                    let is_selected = selected.as_ref() == Some(key);
                                    let row = file_row(ui, tones, key, file, is_selected, now_ms);
                                    let height = row.rect.height();
                                    heights.by_row.insert(key.clone(), height);
                                    heights.last = Some(height);
                                    if row.clicked() {
                                        *selected = Some(key.clone());
                                    }
                                }
                            }
                            ui.add_space(6.0);
                        }
                    });
            });
    });
}

/// The package rows of the list, the package whose files replace them, and what they ask for.
struct PackList<'a> {
    packs: &'a [(DriveId, UploadPack)],
    receiving: &'a BTreeSet<DriveId>,
    open: Option<&'a OpenPack>,
    now_ms: i64,
    actions: &'a mut Vec<Action>,
}

/// Where a package stands among those of its drive.
#[derive(Debug, Clone, Copy)]
struct Around {
    previous: Option<u64>,
    next: Option<u64>,
    /// Windows is still copying: more packages may come.
    receiving: bool,
}

impl Around {
    fn of(
        packs: &[(DriveId, UploadPack)],
        receiving: &BTreeSet<DriveId>,
        drive: &str,
        pack: &UploadPack,
    ) -> Self {
        let ids = || {
            let of_drive = packs.iter().filter(|(of, _)| of == drive);
            of_drive.map(|(_, other)| other.pack)
        };
        Self {
            previous: ids().filter(|&id| id < pack.pack).max(),
            next: ids().filter(|&id| id > pack.pack).min(),
            receiving: receiving.contains(drive),
        }
    }

    /// The last package still takes the files Windows hands over.
    fn growing(self) -> bool {
        self.receiving && self.next.is_none()
    }
}

fn pack_title(pack: &UploadPack, receiving: bool) -> String {
    if receiving {
        return trf("Package {}", &[pack.number.to_string()]);
    }
    trf(
        "Package {} of {}",
        &[pack.number.to_string(), pack.of.to_string()],
    )
}

fn pack_progress(pack: &UploadPack, growing: bool) -> String {
    if growing {
        let waiting = pack.files.saturating_sub(pack.sent_files);
        return trf(
            "{} files sent, {} waiting so far",
            &[pack.sent_files.to_string(), waiting.to_string()],
        );
    }
    trf(
        "{} of {} files sent",
        &[pack.sent_files.to_string(), pack.files.to_string()],
    )
}

fn pack_row(
    ui: &mut Ui,
    tones: &Tones,
    drive: &str,
    pack: &UploadPack,
    around: Around,
) -> egui::Response {
    let background = ui.painter().add(Shape::Noop);
    let title = pack_title(pack, around.receiving);
    let sent = pack_progress(pack, around.growing());
    let content = ui.scope(|ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.add_space(theme::space::M);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - theme::space::M);
                ui.add_space(10.0);
                ui.add(Label::new(
                    RichText::new(&title)
                        .font(widgets::semibold(14.0))
                        .color(tones.text),
                ));
                caption(ui, &sent, TEXT_CAPTION, tones.muted);
                // by files, as the line above the bar counts
                let fraction = pack.sent_files as f32 / pack.files.max(1) as f32;
                // a share of a total that still grows would always read almost done
                if !around.growing() {
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .desired_height(4.0)
                            .fill(tones.accent),
                    );
                }
                ui.add_space(10.0);
            });
        });
    });
    let rect = content.response.rect;
    let id = ui.scope_id().with(("upload-pack", drive, pack.pack));
    let response = ui.interact(rect, id, Sense::click());
    let name = format!("{title}, {sent}");
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.as_str()));
    let (fill, stroke) = row_style(false, response.hovered(), response.has_focus(), tones);
    ui.painter().set(
        background,
        RectShape::new(
            rect,
            CornerRadius::same(TILE_RADIUS),
            fill,
            stroke,
            StrokeKind::Inside,
        ),
    );
    response
}

/// The files of the package on screen, a page at a time.
fn pack_files(
    ui: &mut Ui,
    tones: &Tones,
    open: &OpenPack,
    now_ms: i64,
    height: f32,
    actions: &mut Vec<Action>,
) {
    let page = UPLOAD_PACK_PAGE as u64;
    ui.horizontal_wrapped(|ui| {
        if widgets::button(ui, Kind::Ghost, None, "All packages", true).clicked() {
            actions.push(Action::ClosePack);
        }
        let mut go = |offset| {
            actions.push(Action::OpenPack {
                drive: open.drive.clone(),
                pack: open.pack,
                offset,
            });
        };
        if open.offset > 0 && widgets::button(ui, Kind::Ghost, None, "Previous", true).clicked() {
            go(open.offset.saturating_sub(page));
        }
        if open.offset + page < open.total
            && widgets::button(ui, Kind::Ghost, None, "Next", true).clicked()
        {
            go(open.offset + page);
        }
    });
    egui::ScrollArea::vertical()
        .id_salt(("upload-pack-files", open.pack, open.offset))
        .max_height((height - ui.spacing().interact_size.y - 12.0).max(0.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for file in &open.files {
                let key = (open.drive.clone(), file.node);
                file_row(ui, tones, &key, file, false, now_ms);
                let icon = widgets::icon::PLAY;
                if effective_state(file) == UploadFileState::Paused
                    && upload_action_button(ui, Kind::Secondary, icon, "Resume upload", true)
                        .clicked()
                {
                    actions.push(Action::SetUploadPaused {
                        drive: open.drive.clone(),
                        node: file.node,
                        path: file.path.clone(),
                        publication_id: file.publication_id,
                        paused: false,
                    });
                }
                ui.add_space(6.0);
            }
        });
}

/// The package on screen: what Windows handed over and what was sent. No share of its own.
fn pack_panel(
    ui: &mut Ui,
    tones: &Tones,
    drive: &DriveId,
    pack: &UploadPack,
    around: Around,
    actions: &mut Vec<Action>,
) -> f32 {
    let min_inner = LIST_MIN_HEIGHT + 2.0 * (f32::from(CARD_PADDING) - f32::from(PANEL_PADDING_Y));
    let (_, rect) = card(
        ui,
        tones,
        Margin::symmetric(PANEL_PADDING_X, PANEL_PADDING_Y),
        min_inner,
        |ui| {
            widgets::title(ui, &pack_title(pack, around.receiving), 16.0);
            ui.add_space(theme::space::S);
            ui.horizontal_wrapped(|ui| {
                for (label, target) in [
                    ("Previous package", around.previous),
                    ("Next package", around.next),
                ] {
                    let enabled = target.is_some();
                    if widgets::button(ui, Kind::Secondary, None, label, enabled).clicked()
                        && let Some(pack) = target
                    {
                        actions.push(Action::OpenPack {
                            drive: drive.clone(),
                            pack,
                            offset: 0,
                        });
                    }
                }
            });
            ui.add_space(theme::space::M);
            received_and_sent(
                ui,
                tones,
                (pack.files, pack.bytes),
                (pack.sent_files, pack.sent_bytes),
            );
            if pack.paused > 0 {
                ui.add_space(theme::space::M);
                let icon = widgets::icon::PLAY;
                if upload_action_button(ui, Kind::Secondary, icon, "Resume package", true).clicked()
                {
                    actions.push(Action::ResumePack {
                        drive: drive.clone(),
                        pack: pack.pack,
                    });
                }
            }
        },
    );
    rect.height()
}

fn received_and_sent(ui: &mut Ui, tones: &Tones, received: (u64, u64), sent: (u64, u64)) {
    for (line, (files, bytes)) in [
        ("Received from Windows: {} files · {}", received),
        ("Sent: {} files · {}", sent),
    ] {
        let text = trf(line, &[files.to_string(), size_text(bytes)]);
        caption(ui, &text, TEXT_BODY, tones.muted);
    }
}

fn row_id(ui: &Ui, key: &(DriveId, u64)) -> egui::Id {
    ui.scope_id().with(("upload-row", key.0.as_str(), key.1))
}

/// One file as a single click target: the icon, name and status are plain labels inside it.
fn file_row(
    ui: &mut Ui,
    tones: &Tones,
    key: &(DriveId, u64),
    file: &UploadFileProgress,
    selected: bool,
    now_ms: i64,
) -> egui::Response {
    let background = ui.painter().add(Shape::Noop);
    let state = effective_state(file);
    let icon_color = match state {
        UploadFileState::Sending | UploadFileState::Pausing => tones.accent,
        UploadFileState::Confirmed => tones.success,
        UploadFileState::Failed => tones.danger,
        UploadFileState::Queued
        | UploadFileState::Paused
        | UploadFileState::Cancelled
        | UploadFileState::Unverified => tones.muted,
    };
    let content = ui.scope(|ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            ui.add_space(theme::space::M);
            ui.vertical(|ui| {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(state_icon(state))
                            .font(widgets::icon_font(18.0))
                            .color(icon_color),
                    );
                    ui.add_space(theme::space::S);
                    ui.add(
                        Label::new(
                            RichText::new(&file.name)
                                .font(widgets::semibold(14.0))
                                .color(tones.text),
                        )
                        .truncate(),
                    );
                });
                if file.direct.is_some() {
                    widgets::badge(ui, "Direct", widgets::Tone::Accent);
                }
                caption(ui, &status_line(file, now_ms), TEXT_CAPTION, tones.muted);
                ui.add_space(10.0);
            });
        });
    });
    let rect = content.response.rect;
    let response = ui.interact(rect, row_id(ui, key), Sense::click());
    // the reason, never the running clock: a screen reader would repeat the row every second
    let mut name = file.name.clone();
    if file.direct.is_some() {
        name = format!("{name}, {}", tr("Direct"));
        if let Some((reason, _)) = direct_wait(file) {
            name = format!("{name}, {reason}");
        }
    }
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, name.as_str()));
    let response = response.on_hover_text(file.name.as_str());
    let (fill, stroke) = row_style(selected, response.hovered(), response.has_focus(), tones);
    ui.painter().set(
        background,
        RectShape::new(
            rect,
            CornerRadius::same(TILE_RADIUS),
            fill,
            stroke,
            StrokeKind::Inside,
        ),
    );
    response
}

struct Detail<'a> {
    file: Option<&'a UploadFileProgress>,
    key: Option<(DriveId, u64)>,
    canceling: bool,
    pausing: bool,
    /// `None` while the limit holds the transfer between chunks.
    speed: Option<u64>,
    now_ms: i64,
}

/// The details panel. Returns its height, which the file list fills on the next frame.
fn detail_panel(
    ui: &mut Ui,
    tones: &Tones,
    detail: Detail<'_>,
    grid_columns: &mut usize,
    actions: &mut Vec<Action>,
) -> f32 {
    // Never shorter than the file card's minimum, so an empty pair of cards matches in height.
    let min_inner = LIST_MIN_HEIGHT + 2.0 * (f32::from(CARD_PADDING) - f32::from(PANEL_PADDING_Y));
    let (_, rect) = card(
        ui,
        tones,
        Margin::symmetric(PANEL_PADDING_X, PANEL_PADDING_Y),
        min_inner,
        |ui| {
            let Some(file) = detail.file else {
                empty_message(ui, "No file selected", min_inner);
                return;
            };
            detail_header(ui, tones, file, &detail, actions);
            ui.add_space(theme::space::XL);
            let steps = step_views(file, detail.speed, detail.now_ms);
            let last = steps.len() - 1;
            for (index, step) in steps.iter().enumerate() {
                let connector = (index < last).then(|| {
                    if step.state == StepState::Done {
                        tones.success_line
                    } else {
                        tones.queued
                    }
                });
                step_row(ui, tones, step, connector, |ui| {
                    if index == 2 && file.total_parts > 0 {
                        parts_body(ui, tones, file, grid_columns);
                    }
                });
            }
        },
    );
    rect.height()
}

fn detail_header(
    ui: &mut Ui,
    tones: &Tones,
    file: &UploadFileProgress,
    detail: &Detail<'_>,
    actions: &mut Vec<Action>,
) {
    let state = effective_state(file);
    let can_control = matches!(
        state,
        UploadFileState::Queued
            | UploadFileState::Sending
            | UploadFileState::Pausing
            | UploadFileState::Paused
    );
    // nothing to pause or cancel: it is not sent until the user decides
    let undecided = state == UploadFileState::Unverified;
    let is_paused = state == UploadFileState::Paused;
    let pausing = detail.pausing || state == UploadFileState::Pausing;
    let action_label = match (is_paused, pausing) {
        (true, true) => "Resuming...",
        (false, true) => "Pausing...",
        (true, false) => "Resume upload",
        (false, false) => "Pause upload",
    };
    let action_icon = if is_paused {
        widgets::icon::PLAY
    } else {
        widgets::icon::STOP
    };
    // The name has the whole width; the buttons share the row below it.
    ui.add(
        Label::new(
            RichText::new(&file.name)
                .font(widgets::semibold(18.0))
                .color(tones.text),
        )
        .truncate(),
    )
    .on_hover_text(file.name.as_str());
    if file.direct.is_some() {
        widgets::badge(ui, "Direct", widgets::Tone::Accent);
    }
    let cancel_label = if detail.canceling {
        "Cancelling..."
    } else {
        "Cancel upload"
    };
    ui.horizontal(|ui| {
        let reserve = if can_control {
            cancel_width(ui, cancel_label)
                + ui.spacing().item_spacing.x
                + action_button_width(ui, action_icon, action_label)
                + theme::space::L
        } else {
            0.0
        };
        ui.vertical(|ui| {
            ui.set_max_width((ui.available_width() - reserve).max(0.0));
            let size = size_text(file.size);
            let line = match (effective_state(file), state_timer(file, detail.now_ms)) {
                (UploadFileState::Confirmed, _) | (_, None) => size,
                (_, Some(timer)) => trf("{} · {}", &[size, timer]),
            };
            widgets::muted(ui, line);
        });
        if can_control {
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if cancel_button(ui, tones, cancel_label, !detail.canceling).clicked()
                    && let Some((drive, node)) = detail.key.clone()
                {
                    actions.push(Action::CancelUploadExact {
                        drive,
                        node,
                        path: file.path.clone(),
                        publication_id: file.publication_id,
                    });
                }
                if upload_action_button(ui, Kind::Secondary, action_icon, action_label, !pausing)
                    .clicked()
                    && let Some((drive, node)) = detail.key.clone()
                {
                    actions.push(Action::SetUploadPaused {
                        drive,
                        node,
                        path: file.path.clone(),
                        publication_id: file.publication_id,
                        paused: !is_paused,
                    });
                }
            });
        }
    });
    if state == UploadFileState::Failed {
        if let Some(reason) = failure_reason(file) {
            widgets::muted(ui, reason);
        }
        if upload_action_button(
            ui,
            Kind::Secondary,
            widgets::icon::PLAY,
            "Try again",
            !detail.pausing,
        )
        .clicked()
            && let Some((drive, node)) = detail.key.clone()
        {
            actions.push(Action::SetUploadPaused {
                drive,
                node,
                path: file.path.clone(),
                publication_id: file.publication_id,
                paused: false,
            });
        }
    }
    if undecided {
        widgets::muted(
            ui,
            "Open Drives and choose Check recovered files to queue or discard them.",
        );
    }
}

fn action_button_width(ui: &Ui, icon: &str, label: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text =
        ui.painter()
            .layout_no_wrap(tr(label).into_owned(), font.clone(), Color32::PLACEHOLDER);
    let glyph = ui.painter().layout_no_wrap(
        icon.to_owned(),
        widgets::icon_font(font.size + 1.0),
        Color32::PLACEHOLDER,
    );
    2.0 * ui.spacing().button_padding.x + glyph.size().x + theme::space::S + text.size().x
}

fn upload_action_button(
    ui: &mut Ui,
    kind: Kind,
    icon: &str,
    label: &str,
    enabled: bool,
) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = CANCEL_HEIGHT;
        widgets::button(ui, kind, Some(icon), label, enabled)
    })
    .inner
}

/// (icon width, label width) of the cancel button's content.
fn cancel_metrics(ui: &Ui, label: &str) -> (f32, f32) {
    let painter = ui.painter();
    let icon = painter
        .layout_no_wrap(
            widgets::icon::CLOSE.to_owned(),
            widgets::icon_font(14.0),
            Color32::PLACEHOLDER,
        )
        .size()
        .x;
    let text = painter
        .layout_no_wrap(
            label.to_owned(),
            widgets::semibold(14.0),
            Color32::PLACEHOLDER,
        )
        .size()
        .x;
    (icon, text)
}

fn cancel_width(ui: &Ui, label: &str) -> f32 {
    let (icon, text) = cancel_metrics(ui, label);
    16.0 + icon + 8.0 + text + 16.0
}

/// The 44 px cancel button of the details panel.
fn cancel_button(ui: &mut Ui, tones: &Tones, label: &str, enabled: bool) -> egui::Response {
    let label = tr(label).into_owned();
    let (icon_width, _) = cancel_metrics(ui, &label);
    let width = cancel_width(ui, &label);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, CANCEL_HEIGHT), sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label.as_str()));
    if ui.is_rect_visible(rect) {
        let fill = if enabled && response.hovered() {
            tones.danger_fill.gamma_multiply(1.2)
        } else {
            tones.danger_fill
        };
        let color = if enabled { tones.danger } else { tones.muted };
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(TILE_RADIUS),
            fill,
            Stroke::new(1.0, color),
            StrokeKind::Inside,
        );
        let middle = rect.center().y;
        painter.text(
            Pos2::new(rect.left() + 16.0, middle),
            Align2::LEFT_CENTER,
            widgets::icon::CLOSE,
            widgets::icon_font(14.0),
            color,
        );
        painter.text(
            Pos2::new(rect.left() + 16.0 + icon_width + 8.0, middle),
            Align2::LEFT_CENTER,
            &label,
            widgets::semibold(14.0),
            color,
        );
        if response.has_focus() {
            // the 2 px outline of a focused file row, so the keyboard position stays visible
            painter.rect_stroke(
                rect.expand(2.0),
                CornerRadius::same(TILE_RADIUS.saturating_add(2)),
                Stroke::new(2.0, tones.focus),
                StrokeKind::Outside,
            );
        }
    }
    response
}

struct Step {
    title: String,
    detail: String,
    state: StepState,
}

fn step_views(file: &UploadFileProgress, speed: Option<u64>, now_ms: i64) -> [Step; 4] {
    let states = step_states(file);
    let total = file.total_parts;
    let waiting = || tr("waiting").into_owned();
    let in_progress = || tr("in progress").into_owned();
    [
        Step {
            title: tr("Received from Windows").into_owned(),
            detail: if states[0] == StepState::Done {
                size_text(file.size)
            } else {
                waiting()
            },
            state: states[0],
        },
        Step {
            title: split_title(total, file.part_size_bytes),
            detail: match states[1] {
                StepState::Done => String::new(),
                StepState::Current => in_progress(),
                StepState::Waiting => waiting(),
            },
            state: states[1],
        },
        Step {
            title: tr("Sending to Telegram").into_owned(),
            detail: match states[2] {
                StepState::Done => parts_count(total, total, None),
                StepState::Current => parts_count(
                    file.confirmed_parts.min(total),
                    total,
                    speed.map(format_speed),
                ),
                StepState::Waiting => waiting(),
            },
            state: states[2],
        },
        Step {
            title: tr("Confirmed in Telegram").into_owned(),
            detail: match states[3] {
                StepState::Done => match file.finished_at_ms {
                    Some(_) => finished_line(file, now_ms),
                    None => tr("Done").into_owned(),
                },
                StepState::Current => in_progress(),
                StepState::Waiting => waiting(),
            },
            state: states[3],
        },
    ]
}

/// Parts done with the speed, like 25 de 141 partes · 31,5 MB/s, with the singular for one part.
fn parts_count(done: u32, total: u32, speed: Option<String>) -> String {
    let single = total == 1;
    let done = done.to_string();
    let total = total.to_string();
    match (single, speed) {
        (false, Some(speed)) => trf("{} of {} parts · {}", &[done, total, speed]),
        (true, Some(speed)) => trf("{} of {} part · {}", &[done, total, speed]),
        (false, None) => trf("{} of {} parts", &[done, total]),
        (true, None) => trf("{} of {} part", &[done, total]),
    }
}

fn step_row(
    ui: &mut Ui,
    tones: &Tones,
    step: &Step,
    connector: Option<Color32>,
    body: impl FnOnce(&mut Ui),
) {
    let mut marker = Rect::NOTHING;
    let row = ui.horizontal_top(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(STEP_MARKER, STEP_MARKER), Sense::hover());
        marker = rect;
        ui.add_space(theme::space::M);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_min_height(STEP_MARKER);
                let title_color = if step.state == StepState::Waiting {
                    tones.muted
                } else {
                    tones.text
                };
                // The detail keeps its width on the right; a long title is cut short before it.
                let detail_width = if step.detail.is_empty() {
                    0.0
                } else {
                    text_width(ui, &step.detail, TEXT_BODY) + theme::space::M
                };
                ui.scope(|ui| {
                    ui.set_max_width((ui.available_width() - detail_width).max(0.0));
                    ui.add(
                        Label::new(
                            RichText::new(&step.title)
                                .size(TEXT_STEP)
                                .color(title_color),
                        )
                        .truncate(),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !step.detail.is_empty() {
                        ui.add(Label::new(
                            RichText::new(&step.detail)
                                .size(TEXT_BODY)
                                .color(tones.muted),
                        ));
                    }
                });
            });
            body(ui);
            ui.add_space(STEP_GAP);
        });
    });
    let painter = ui.painter();
    if let Some(color) = connector {
        let x = marker.center().x;
        painter.line_segment(
            [
                Pos2::new(x, marker.bottom()),
                Pos2::new(x, row.response.rect.bottom()),
            ],
            Stroke::new(2.0, color),
        );
    }
    draw_marker(painter, marker, step.state, tones);
}

fn draw_marker(painter: &Painter, rect: Rect, state: StepState, tones: &Tones) {
    let center = rect.center();
    let radius = STEP_MARKER / 2.0;
    match state {
        StepState::Done => {
            painter.circle_filled(center, radius, tones.success_fill);
            painter.text(
                center,
                Align2::CENTER_CENTER,
                widgets::icon::DONE,
                widgets::icon_font(14.0),
                tones.success,
            );
        }
        StepState::Current => {
            painter.circle_filled(center, radius, tones.accent_soft);
            painter.circle_stroke(center, radius - 1.0, Stroke::new(2.0, tones.accent));
        }
        StepState::Waiting => {
            painter.circle_filled(center, radius, tones.card);
            painter.circle_stroke(center, radius - 1.0, Stroke::new(2.0, tones.waiting));
        }
    }
}

fn parts_body(ui: &mut Ui, tones: &Tones, file: &UploadFileProgress, grid_columns: &mut usize) {
    let states = part_states(file.total_parts, file.confirmed_parts, file.in_flight_parts);
    ui.add_space(theme::space::S);
    *grid_columns = part_grid(ui, tones, &states);
    ui.add_space(theme::space::S);
    legend(ui, tones);
}

fn part_grid(ui: &mut Ui, tones: &Tones, states: &[PartState]) -> usize {
    let width = ui.available_width();
    let columns = part_grid_columns(width);
    let rows = states.len().div_ceil(columns).max(1);
    let cell_width = ((width - PART_GAP * (columns - 1) as f32) / columns as f32).max(0.0);
    let height = rows as f32 * PART_HEIGHT + (rows - 1) as f32 * PART_GAP;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter();
    for (index, part) in states.iter().enumerate() {
        let x = rect.left() + (index % columns) as f32 * (cell_width + PART_GAP);
        let y = rect.top() + (index / columns) as f32 * (PART_HEIGHT + PART_GAP);
        let color = match part {
            PartState::Confirmed => tones.success,
            PartState::Sending => tones.accent,
            PartState::Queued => tones.queued,
        };
        painter.rect_filled(
            Rect::from_min_size(Pos2::new(x, y), vec2(cell_width, PART_HEIGHT)),
            CornerRadius::same(PART_RADIUS),
            color,
        );
    }
    columns
}

fn legend_item(ui: &mut Ui, tones: &Tones, color: Color32, label: &str) {
    // One item is one unit: its square and its label move to the next line together, and the
    // label never breaks inside its words.
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(PART_HEIGHT, PART_HEIGHT), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::same(PART_RADIUS), color);
        ui.add(
            Label::new(
                RichText::new(tr(label).into_owned())
                    .size(TEXT_CAPTION)
                    .color(tones.muted),
            )
            .wrap_mode(egui::TextWrapMode::Extend),
        );
    });
    ui.add_space(theme::space::M);
}

/// The legend under the grid.
fn legend(ui: &mut Ui, tones: &Tones) {
    let items = [
        (tones.success, "Confirmed part"),
        (tones.accent, "Sending now"),
        (tones.queued, "Queued"),
    ];
    ui.horizontal(|ui| {
        for (color, label) in items {
            legend_item(ui, tones, color, label);
        }
    });
}

#[cfg(test)]
mod tests;
