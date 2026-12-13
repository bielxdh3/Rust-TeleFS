//! Mounting is behind a trait so the agent is tested without a driver. The production
//! implementation wraps `telefs_fs::Mount` (this process only serves; it never does I/O on its
//! own volume).

use std::time::Duration;
use telefs_core::storage::RemoteStorage;
use telefs_core::volume::Volume;
use telefs_ipc::protocol::DriveOptions;

pub trait MountHandle: Send {
    /// The mount point in use (`*:` resolved to a letter).
    fn mount_point(&self) -> String;
    /// Stop serving; waits up to `timeout` for open handles. Returns whether all were closed.
    fn unmount(&mut self, timeout: Duration) -> bool;
}

pub trait Mounter<S: RemoteStorage>: Send + Sync + 'static {
    fn mount(
        &self,
        volume: Volume<S>,
        options: &DriveOptions,
    ) -> Result<Box<dyn MountHandle>, String>;
}

#[cfg(windows)]
pub use win::WinFspMounter;

#[cfg(windows)]
mod win {
    use super::*;
    use telefs_fs::{Mount, MountOptions};

    /// Production mounter: WinFsp through `telefs-fs`.
    pub struct WinFspMounter;

    struct Handle<S: RemoteStorage>(Mount<S>);

    impl<S: RemoteStorage> MountHandle for Handle<S> {
        fn mount_point(&self) -> String {
            self.0.mount_point().to_owned()
        }

        fn unmount(&mut self, _timeout: Duration) -> bool {
            self.0.unmount().drained
        }
    }

    impl<S: RemoteStorage> Mounter<S> for WinFspMounter {
        fn mount(
            &self,
            volume: Volume<S>,
            options: &DriveOptions,
        ) -> Result<Box<dyn MountHandle>, String> {
            let opts = MountOptions {
                mount_point: options.mount_point.clone(),
                label: options.label.clone(),
                ..Default::default()
            };
            let m = Mount::start(volume, None, opts).map_err(|e| e.to_string())?;
            Ok(Box::new(Handle(m)))
        }
    }
}
