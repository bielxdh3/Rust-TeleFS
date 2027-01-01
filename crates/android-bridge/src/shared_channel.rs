//! Whether another drive keeps folder files in a channel that is about to be deleted. The phone
//! and the PC decide alike: `crates/android-bridge/src/shared_channel.rs` and
//! `crates/agent/src/agent/shared_channel.rs` hold the same rules.

use telefs_telegram::error::TgError;
use telefs_telegram::snapshot::{Head, RemoteRouting};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OtherUse {
    Used,
    Unused,
    /// Its list is encrypted and this device never opened it: nothing says either way.
    Unknown,
}

pub(crate) fn routed_into(routing: &RemoteRouting, channel: i64) -> bool {
    (routing.folder_channels.values().map(|route| route.channel))
        .chain(routing.known_channels.iter().copied())
        .any(|used| used.id == channel)
}

/// What the latest list of another drive says. `known_here`: this device has had that drive open
/// and the list is no newer than the one it last restored or published, so its own record of the
/// routes counts too. An encrypted list publishes no routes in clear.
pub(crate) fn published_use(head: Option<&Head>, known_here: bool, channel: i64) -> OtherUse {
    match head {
        Some(head) if routed_into(&head.routing, channel) => OtherUse::Used,
        Some(head) if head.encrypted && !known_here && head.routing == RemoteRouting::default() => {
            OtherUse::Unknown
        }
        _ => OtherUse::Unused,
    }
}

/// An answer a deleted channel gives, and so can one this account merely cannot reach: it is gone
/// only if the account's own channels no longer have it.
pub(crate) fn may_be_gone(error: &TgError) -> bool {
    matches!(
        error.name(),
        Some("CHANNEL_PRIVATE" | "CHANNEL_INVALID" | "CHAT_FORBIDDEN")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drives::{Device, Registry};
    use crate::runtime::{Cancellation, wait};
    use std::sync::Arc;
    use telefs_core::crypto::{KdfParams, MemoryKeyStore, create_key};
    use telefs_telegram::snapshot::{SnapshotRef, SnapshotStore};
    use telefs_telegram::storage::{StorageConfig, TelegramStorage};
    use telefs_telegram::testing::FakeTransport;
    use telefs_telegram::transport::ChannelRef;
    use tokio_util::sync::CancellationToken;

    const CHANNEL: i64 = 7;

    fn head(encrypted: bool, routes_to: Option<i64>) -> Head {
        let known_channels = routes_to
            .map(|id| ChannelRef { id, access_hash: 1 })
            .into_iter()
            .collect();
        Head {
            v: 2,
            seq: 1,
            time: 0,
            snapshot: SnapshotRef {
                msg: 1,
                len: 1,
                b3: String::new(),
                taken_ms: 0,
            },
            sync_position: None,
            encrypted,
            prev: None,
            routing: RemoteRouting {
                known_channels,
                ..RemoteRouting::default()
            },
            prev_routing: RemoteRouting::default(),
            key_envelope: None,
            password_hint: None,
        }
    }

    /// This phone's record of the routes is older than an encrypted list published since.
    #[test]
    fn an_encrypted_list_published_since_this_phone_posted_one_is_not_known() {
        let dir = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeTransport::new());
        let device = Device {
            total_memory_bytes: 2 << 30,
            free_storage_bytes: 16 << 30,
            boot_count: Some(1),
        };
        let phone = Registry::new(dir.path(), fake.clone(), device);
        let cancel = Cancellation::new();
        let target = phone.create("Target", &cancel).unwrap();
        let other = phone.create("Other", &cancel).unwrap();
        phone.open(&other.id, None, &cancel).map(drop).unwrap();
        let channel = ChannelRef {
            id: other.channel_id,
            access_hash: other.access_hash,
        };
        let storage = TelegramStorage::new(
            fake,
            channel,
            StorageConfig::default(),
            CancellationToken::new(),
        );
        let kdf = KdfParams {
            memory_kib: 8,
            iterations: 1,
            parallelism: 1,
        };
        let key = create_key(&MemoryKeyStore::new(), "password", kdf).unwrap();
        let store = SnapshotStore::new(storage, Some(key));
        let publish = || {
            wait(store.publish(b"catalog", 0)).unwrap();
            wait(store.latest()).unwrap().unwrap().0
        };
        let posted = publish().to_string();
        let record = dir.path().join("drives").join(&other.id).join("published");
        std::fs::write(record, posted).unwrap();
        let answer = || {
            let token = CancellationToken::new();
            phone.used_by_another(&target, &token).unwrap()
        };
        assert_eq!(answer(), OtherUse::Unused);
        publish();
        assert_eq!(answer(), OtherUse::Unknown);
    }

    #[test]
    fn a_list_that_names_the_channel_uses_it() {
        for encrypted in [false, true] {
            let head = head(encrypted, Some(CHANNEL));
            assert_eq!(published_use(Some(&head), false, CHANNEL), OtherUse::Used);
        }
    }

    #[test]
    fn an_encrypted_list_never_opened_here_is_not_known() {
        let sealed = head(true, None);
        assert_eq!(
            published_use(Some(&sealed), false, CHANNEL),
            OtherUse::Unknown
        );
        // Opened here, its routes are in this device's own record.
        assert_eq!(
            published_use(Some(&sealed), true, CHANNEL),
            OtherUse::Unused
        );
    }

    #[test]
    fn a_readable_list_that_does_not_name_the_channel_does_not_use_it() {
        for head in [head(false, None), head(false, Some(8)), head(true, Some(8))] {
            assert_eq!(published_use(Some(&head), false, CHANNEL), OtherUse::Unused);
        }
        assert_eq!(published_use(None, false, CHANNEL), OtherUse::Unused);
    }
}
