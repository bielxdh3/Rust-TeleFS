//! Which remote catalog snapshots may still be restored, so which obsolete remote parts must stay.
//!
//! Core deletes an obsolete part only if it became obsolete before the volume's snapshot floor
//! (`Volume::set_snapshot_floor`). A snapshot holds the catalog as it was when it was exported, so
//! every part it references was still live then: keeping the floor at or below the export time of
//! the OLDEST snapshot the channel still retains (the head and its fallback, see
//! `SnapshotStore::publish`) keeps every part a restore could need. The ledger is a small file per
//! drive so the floor survives agent restarts and catalog restores.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    /// Retained snapshots: snapshot message id and export time (ms) of the catalog it holds.
    /// 0 means unknown, which holds every deletion back until that snapshot is retired.
    pub retained: Vec<(i32, i64)>,
    /// Set from just before an export until its publication is known to have succeeded: a
    /// publish that failed late may still have moved the head to that snapshot.
    pub pending: Option<i64>,
    /// Hex identity (see `telefs_core::volume::catalog_identity`, which ignores access times) of the catalog the newest published
    /// snapshot holds. Unknown (`None`) when it was not recorded.
    #[serde(default)]
    pub published_fingerprint: Option<String>,
}

impl Ledger {
    /// A drive whose snapshot history is not known (no or damaged ledger): nothing obsolete is
    /// deleted until the next successful publication tells which snapshots are retained.
    pub fn unknown() -> Self {
        Self {
            retained: Vec::new(),
            pending: Some(0),
            published_fingerprint: None,
        }
    }

    /// The snapshot floor to give the volume (`None`: no snapshot can reference anything).
    pub fn floor(&self) -> Option<i64> {
        self.retained.iter().map(|r| r.1).chain(self.pending).min()
    }

    /// About to export the catalog for a new snapshot at (or after) `now_ms`.
    pub fn exporting(&self, now_ms: i64) -> Self {
        let pending = self.pending.unwrap_or_else(|| {
            let latest = self.retained.iter().map(|snapshot| snapshot.1).max();
            latest.map_or(now_ms, |last| now_ms.max(last.saturating_add(1)))
        });
        Self {
            retained: self.retained.clone(),
            pending: Some(pending),
            published_fingerprint: self.published_fingerprint.clone(),
        }
    }

    /// A publication succeeded: `head_msg` (exported at `export_ms`) is the head now, and
    /// `prev_msg` the fallback it kept. Everything older was retired by the publication.
    pub fn published(&self, export_ms: i64, head_msg: i32, prev_msg: Option<i32>) -> Self {
        let mut retained = Vec::with_capacity(2);
        if let Some(p) = prev_msg {
            let ms = self.retained.iter().find(|r| r.0 == p).map_or(0, |r| r.1);
            retained.push((p, ms));
        }
        retained.push((head_msg, export_ms));
        Self {
            retained,
            pending: None,
            published_fingerprint: None,
        }
    }

    /// Record the identity of the catalog the snapshot just published holds.
    pub fn with_published_fingerprint(mut self, fingerprint: &[u8; 32]) -> Self {
        self.published_fingerprint = Some(fingerprint_hex(fingerprint));
        self
    }

    /// Is the catalog with this identity exactly what the newest published snapshot holds?
    pub fn is_published(&self, fingerprint: &[u8; 32]) -> bool {
        self.pending.is_none()
            && self.published_fingerprint.as_deref() == Some(&fingerprint_hex(fingerprint))
    }

    /// The ledger for a reader: one that cannot be read counts as unknown, which keeps all parts.
    pub fn load(path: &Path) -> Self {
        Self::try_load(path).unwrap_or_else(|e| {
            tracing::warn!("{e}; keeping all obsolete parts");
            Self::unknown()
        })
    }

    /// [`Ledger::load`] for a caller that saves what it read back: a failed read is an error. A
    /// missing or damaged file is unknown, and saving over it is how it recovers.
    pub fn try_load(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(b) => Ok(serde_json::from_slice(&b).unwrap_or_else(|e| {
                tracing::warn!(
                    "{} is damaged ({e}); keeping all obsolete parts",
                    path.display()
                );
                Self::unknown()
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::unknown()),
            Err(e) => Err(format!("cannot read {}: {e}; try again", path.display())),
        }
    }

    /// Temp file + rename, like the drive registry.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let dir = path.parent().ok_or("no parent directory")?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let json = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }
}

pub fn fingerprint_hex(fingerprint: &[u8; 32]) -> String {
    fingerprint.iter().map(|b| format!("{b:02x}")).collect()
}

/// Wall-clock ms, the clock core stamps exports and obsolete parts with.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_published_catalog_identity_counts_as_saved() {
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let published = Ledger::default().published(5, 1, None);
        assert!(!published.is_published(&a), "no identity was recorded");
        let published = published.with_published_fingerprint(&a);
        assert!(published.is_published(&a));
        assert!(!published.is_published(&b), "the catalog changed since");
        assert!(
            !published.exporting(9).is_published(&a),
            "a publish is in flight"
        );
        assert!(!Ledger::unknown().is_published(&a));
        let old: Ledger = serde_json::from_str(r#"{"retained":[[1,5]],"pending":null}"#).unwrap();
        assert!(
            !old.is_published(&a),
            "a ledger from before the identity existed"
        );
    }

    #[test]
    fn a_fresh_channel_allows_deletions_and_an_unknown_history_holds_them() {
        assert_eq!(Ledger::default().floor(), None);
        assert_eq!(Ledger::unknown().floor(), Some(0));
    }

    #[test]
    fn the_floor_follows_the_oldest_retained_snapshot() {
        let l = Ledger::default().exporting(100);
        assert_eq!(l.floor(), Some(100), "the snapshot being made is protected");
        let l = l.published(105, 1, None);
        assert_eq!((l.floor(), l.pending), (Some(105), None));
        let l = l.exporting(200).published(205, 2, Some(1));
        assert_eq!(l.retained, vec![(1, 105), (2, 205)]);
        assert_eq!(l.floor(), Some(105), "the fallback snapshot still counts");
        let l = l.exporting(300).published(305, 3, Some(2));
        assert_eq!(l.floor(), Some(205), "snapshot 1 was retired");
    }

    #[test]
    fn an_unknown_fallback_holds_deletions_until_it_is_retired() {
        let l = Ledger::unknown().exporting(100).published(105, 7, Some(6));
        assert_eq!(
            l.floor(),
            Some(0),
            "what snapshot 6 references is not known"
        );
        let l = l.exporting(200).published(205, 8, Some(7));
        assert_eq!(l.floor(), Some(105));
    }

    #[test]
    fn a_failed_publication_keeps_its_export_protected() {
        let l = Ledger::default().exporting(100).published(105, 1, None);
        let failed = l.exporting(200); // never published (or the outcome is unknown)
        assert_eq!(failed.floor(), Some(105));
        let again = failed.exporting(300);
        assert_eq!(again.pending, Some(200), "the earliest unknown export wins");
        // the head may be the snapshot of the failed attempt: it maps to "unknown"
        let l = again.published(305, 3, Some(2));
        assert_eq!(l.floor(), Some(0));
    }

    #[test]
    fn a_backward_wall_clock_does_not_lower_the_retention_floor() {
        let retained = Ledger::default().exporting(1_000).published(1_000, 1, None);
        let after_clock_rollback = retained.exporting(500);

        assert_eq!(after_clock_rollback.floor(), Some(1_000));
        assert_eq!(after_clock_rollback.pending, Some(1_001));
    }

    #[test]
    fn missing_or_damaged_files_mean_unknown_and_saves_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x").join("snapshots.json");
        assert_eq!(Ledger::load(&p), Ledger::unknown());
        let l = Ledger::default().exporting(1).published(2, 3, None);
        l.save(&p).unwrap();
        assert_eq!(Ledger::load(&p), l);
        std::fs::write(&p, b"{nope").unwrap();
        assert_eq!(Ledger::load(&p), Ledger::unknown());
    }
}
