// Stub for the RED run: what the code does today.
#![allow(dead_code)]

use telefs_telegram::snapshot::{Head, RemoteRouting};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OtherUse {
    Used(String),
    Unused,
    Unknown,
}

pub(crate) fn routed_into(routing: &RemoteRouting, channel: i64) -> bool {
    (routing.folder_channels.values().map(|route| route.channel))
        .chain(routing.known_channels.iter().copied())
        .any(|used| used.id == channel)
}

pub(crate) fn published_use(
    head: Option<&Head>,
    _opened: bool,
    channel: i64,
    name: &str,
) -> OtherUse {
    if head.is_some_and(|head| routed_into(&head.routing, channel)) {
        OtherUse::Used(name.to_owned())
    } else {
        OtherUse::Unused
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telefs_telegram::snapshot::SnapshotRef;
    use telefs_telegram::transport::ChannelRef;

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

    #[test]
    fn a_list_that_names_the_channel_uses_it() {
        for encrypted in [false, true] {
            let head = head(encrypted, Some(CHANNEL));
            assert_eq!(
                published_use(Some(&head), false, CHANNEL, "d"),
                OtherUse::Used("d".to_owned())
            );
        }
    }

    #[test]
    fn an_encrypted_list_never_opened_here_is_not_known() {
        let sealed = head(true, None);
        assert_eq!(
            published_use(Some(&sealed), false, CHANNEL, "d"),
            OtherUse::Unknown
        );
        // Opened here, its routes are in this device's own record.
        assert_eq!(
            published_use(Some(&sealed), true, CHANNEL, "d"),
            OtherUse::Unused
        );
    }

    #[test]
    fn a_readable_list_that_does_not_name_the_channel_does_not_use_it() {
        for head in [head(false, None), head(false, Some(8)), head(true, Some(8))] {
            assert_eq!(
                published_use(Some(&head), false, CHANNEL, "d"),
                OtherUse::Unused
            );
        }
        assert_eq!(published_use(None, false, CHANNEL, "d"), OtherUse::Unused);
    }
}
