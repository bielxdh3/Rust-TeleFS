//! What is already known of each chat shown as folders, kept on disk: a chat is listed in full
//! once, then only for newer messages, with a rare full pass to notice deletions.

use crate::snapshots::now_ms;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use telefs_telegram::error::{Action, classify};
use telefs_telegram::transport::{ChatDocument, Transport, Wanted};

/// Passes between two full listings (about an hour at the default interval).
const FULL_EVERY_PASSES: u32 = 60;
/// How long to leave a chat alone when Telegram cut a listing without saying for how long.
const CUT_LISTING_WAIT: Duration = Duration::from_secs(60);
const TOO_SLOW: &str = "Telegram did not finish listing this chat; the previous folder was kept";

#[derive(Serialize, Deserialize)]
struct Known {
    version: u32,
    full_at_ms: i64,
    documents: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    id: i32,
    name: String,
    size: u64,
    mime: Option<String>,
    own: bool,
}

impl From<ChatDocument> for Entry {
    fn from(d: ChatDocument) -> Self {
        Self {
            id: d.message_id,
            name: d.name,
            size: d.size,
            mime: d.mime_type,
            own: d.telefs_owned,
        }
    }
}

pub(crate) struct Listings {
    dir: PathBuf,
    wait_until: Mutex<HashMap<i64, Instant>>,
}

impl Listings {
    pub(crate) fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            wait_until: Default::default(),
        }
    }

    /// One file per chat and filters: a filtered listing never answers for another.
    fn file(&self, dialog: i64, wanted: Wanted) -> PathBuf {
        let Wanted {
            photos,
            videos,
            other,
            since,
        } = wanted;
        self.dir.join(format!(
            "imported-listing-{dialog}-{}{}{}-{since}.json",
            u8::from(photos),
            u8::from(videos),
            u8::from(other)
        ))
    }

    /// The next refresh of `dialog` lists it in full again.
    pub(crate) fn forget(&self, dialog: i64) {
        let prefix = format!("imported-listing-{dialog}-");
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return; // nothing was ever listed
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix)
                && let Err(e) = std::fs::remove_file(entry.path())
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("could not drop the listing of chat {dialog}: {e}");
            }
        }
    }

    /// Every document of `dialog`, newest first.
    pub(crate) async fn documents<T: Transport>(
        &self,
        transport: &T,
        dialog: i64,
        every: Duration,
        wanted: Wanted,
    ) -> Result<Vec<ChatDocument>, String> {
        // an unreadable or old file is only a cache: list in full again
        let known = std::fs::read(self.file(dialog, wanted))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Known>(&bytes).ok())
            .filter(|known| known.version == 1);
        let waiting = self
            .wait_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&dialog)
            .is_some_and(|until| Instant::now() < *until);
        if waiting {
            return known.map(documents_of).ok_or_else(|| TOO_SLOW.into());
        }
        let full_every = every.saturating_mul(FULL_EVERY_PASSES).as_millis() as i64;
        let now = now_ms();
        let newer_than = known
            .as_ref()
            .filter(|known| now.saturating_sub(known.full_at_ms) < full_every)
            .map(|known| known.documents.iter().map(|d| d.id).max().unwrap_or(0));
        let listing = transport
            .list_wanted_documents(dialog, newer_than.unwrap_or(0), usize::MAX, wanted)
            .await;
        let listing = match listing {
            Ok(listing) if !listing.truncated => listing,
            Ok(_) => {
                self.wait(dialog, CUT_LISTING_WAIT);
                return Err(TOO_SLOW.into());
            }
            Err(error) => {
                if let Action::Flood(secs) = classify(&error) {
                    self.wait(dialog, Duration::from_secs(u64::from(secs)));
                }
                return Err(error.to_string());
            }
        };
        let mut documents: Vec<Entry> = listing.documents.into_iter().map(Entry::from).collect();
        let full_at_ms = match (newer_than, known) {
            (Some(_), Some(known)) => {
                if documents.is_empty() {
                    return Ok(documents_of(known));
                }
                documents.extend(known.documents);
                known.full_at_ms
            }
            _ => now,
        };
        let known = Known {
            version: 1,
            full_at_ms,
            documents,
        };
        if let Err(e) = self.save(dialog, wanted, &known) {
            tracing::warn!("could not keep the listing of chat {dialog}: {e}");
        }
        Ok(documents_of(known))
    }

    fn wait(&self, dialog: i64, how_long: Duration) {
        self.wait_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(dialog, Instant::now() + how_long);
    }

    fn save(&self, dialog: i64, wanted: Wanted, known: &Known) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let file = self.file(dialog, wanted);
        let tmp = file.with_extension("json.tmp");
        telefs_core::write_synced(&tmp, &serde_json::to_vec(known)?)?;
        std::fs::rename(&tmp, file)
    }
}

fn documents_of(known: Known) -> Vec<ChatDocument> {
    known
        .documents
        .into_iter()
        .map(|d| ChatDocument {
            message_id: d.id,
            name: d.name,
            size: d.size,
            mime_type: d.mime,
            telefs_owned: d.own,
        })
        .collect()
}
