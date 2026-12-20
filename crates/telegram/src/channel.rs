//! Storage channel handling. Nothing here runs by itself: the user explicitly asks to create a
//! channel, to list candidates, or to mark one of their own channels. Discovery only looks at
//! the channels the user created (`owned_channels`) and reads the marker in their description.

use crate::error::TgError;
use crate::transport::{ChannelInfo, ChannelRef, Transport};
use std::sync::Arc;

const MARKER_PREFIX: &str = "telefs-volume:";
const MARKER_VERSION: u32 = 1;

/// Identifies a TeleFS storage channel (written in its description).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeMarker {
    pub version: u32,
    pub volume_id: String,
}

impl VolumeMarker {
    pub fn new_random() -> Result<Self, TgError> {
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).map_err(|e| TgError::Other(e.to_string()))?;
        Ok(Self {
            version: MARKER_VERSION,
            volume_id: b.iter().map(|x| format!("{x:02x}")).collect(),
        })
    }

    pub fn render(&self) -> String {
        format!(
            "{MARKER_PREFIX}{}:{} - TeleFS private storage, do not delete messages by hand",
            self.version, self.volume_id
        )
    }

    /// The first well-formed marker in `about` (earlier malformed mentions are skipped).
    pub fn parse(about: &str) -> Option<Self> {
        about.split(MARKER_PREFIX).skip(1).find_map(|rest| {
            let token = rest.split_whitespace().next()?;
            let (version, id) = token.split_once(':')?;
            let ok =
                !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric());
            if !ok {
                return None;
            }
            Some(Self {
                version: version.parse().ok()?,
                volume_id: id.to_owned(),
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredVolume {
    pub channel: ChannelInfo,
    pub marker: VolumeMarker,
    /// The marker's format is newer than this build understands.
    pub unsupported: bool,
}

pub struct ChannelManager<T> {
    transport: Arc<T>,
}

impl<T: Transport> ChannelManager<T> {
    pub fn new(transport: Arc<T>) -> Self {
        Self { transport }
    }

    /// The user's own channels that carry a TeleFS marker. Read-only.
    pub async fn discover(&self) -> Result<Vec<DiscoveredVolume>, TgError> {
        Ok(self
            .transport
            .owned_channels()
            .await?
            .into_iter()
            .filter_map(|channel| {
                let marker = VolumeMarker::parse(&channel.about)?;
                Some(DiscoveredVolume {
                    unsupported: marker.version > MARKER_VERSION,
                    channel,
                    marker,
                })
            })
            .collect())
    }

    /// Explicit user action: create a private broadcast channel for a new volume.
    pub async fn create(&self, title: &str) -> Result<(ChannelInfo, VolumeMarker), TgError> {
        let marker = VolumeMarker::new_random()?;
        let channel = self
            .transport
            .create_channel(title, &marker.render())
            .await?;
        Ok((channel, marker))
    }

    /// Explicit user action: turn one of the user's own channels into a volume channel.
    /// Refuses a channel that already belongs to a volume.
    pub async fn mark_existing(&self, channel: &ChannelInfo) -> Result<VolumeMarker, TgError> {
        if VolumeMarker::parse(&channel.about).is_some() {
            return Err(TgError::Other(
                "the channel already carries a volume marker".into(),
            ));
        }
        let marker = VolumeMarker::new_random()?;
        let about = if channel.about.is_empty() {
            marker.render()
        } else {
            format!("{}\n{}", channel.about, marker.render())
        };
        self.transport.set_about(channel.channel, &about).await?;
        Ok(marker)
    }

    pub fn channel_ref(volume: &DiscoveredVolume) -> ChannelRef {
        volume.channel.channel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeTransport;

    #[test]
    fn marker_roundtrip_and_parsing_rules() {
        let m = VolumeMarker::new_random().unwrap();
        assert_eq!(m.volume_id.len(), 32);
        assert_eq!(VolumeMarker::parse(&m.render()), Some(m.clone()));
        assert_eq!(
            VolumeMarker::parse(&format!("my notes\n{}", m.render())),
            Some(m)
        );
        let m = VolumeMarker::new_random().unwrap();
        assert_eq!(
            VolumeMarker::parse(&format!(
                "telefs-volume:oops telefs-volume:x:y {}",
                m.render()
            )),
            Some(m),
            "a malformed earlier mention does not hide the real marker"
        );
        for bad in [
            "",
            "hello",
            "telefs-volume:",
            "telefs-volume:x:abc",
            "telefs-volume:1:",
            "telefs-volume:1:a/b",
        ] {
            assert_eq!(VolumeMarker::parse(bad), None, "{bad:?}");
        }
        assert_ne!(
            VolumeMarker::new_random().unwrap(),
            VolumeMarker::new_random().unwrap()
        );
    }

    #[tokio::test]
    async fn discovery_is_read_only_and_finds_only_marked_channels() {
        let t = Arc::new(FakeTransport::new());
        t.seed_channel("family photos", "my channel");
        let (mine, marker) = ChannelManager::new(t.clone())
            .create("TeleFS drive")
            .await
            .unwrap();
        t.seed_channel("future", "telefs-volume:9:abcdef0123");
        let found = ChannelManager::new(t.clone()).discover().await.unwrap();
        assert_eq!(found.len(), 2);
        let ours = found
            .iter()
            .find(|v| v.channel.channel == mine.channel)
            .unwrap();
        assert_eq!((ours.marker.clone(), ours.unsupported), (marker, false));
        assert!(
            found.iter().any(|v| v.unsupported),
            "newer formats are flagged, not used"
        );
        assert_eq!(
            t.calls("create_channel"),
            1,
            "only the explicit create call"
        );
        assert_eq!(t.calls("owned_channels"), 1);
        assert_eq!(
            t.calls("get_message") + t.calls("send_text") + t.calls("set_about"),
            0
        );
    }

    #[tokio::test]
    async fn create_writes_the_marker_into_the_description() {
        let t = Arc::new(FakeTransport::new());
        let (c, m) = ChannelManager::new(t.clone())
            .create("Drive")
            .await
            .unwrap();
        assert_eq!(
            VolumeMarker::parse(&t.about_of(c.channel.id).unwrap()),
            Some(m)
        );
    }

    #[tokio::test]
    async fn marking_an_existing_channel_is_explicit_and_not_repeatable() {
        let t = Arc::new(FakeTransport::new());
        let own = t.seed_channel("old", "some text");
        let mgr = ChannelManager::new(t.clone());
        assert!(
            mgr.discover().await.unwrap().is_empty(),
            "unmarked channels are never picked up"
        );
        let m = mgr.mark_existing(&own).await.unwrap();
        let about = t.about_of(own.channel.id).unwrap();
        assert!(about.starts_with("some text\n") && about.contains(&m.volume_id));
        let again = ChannelInfo { about, ..own };
        assert!(mgr.mark_existing(&again).await.is_err());
        assert_eq!(mgr.discover().await.unwrap().len(), 1);
    }
}
