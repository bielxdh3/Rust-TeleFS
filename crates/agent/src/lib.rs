//! The TeleFS agent: owns the volumes of one Windows user, mounts them through WinFsp, uploads in
//! the background and answers local IPC. The UI is a separate process and a separate stage.

pub mod agent;
pub mod config;
pub mod distribution;
pub mod drive;
mod folder_watch;
mod listing;
mod localday;
pub mod logging;
pub mod mounter;
pub mod proxy;
pub mod schedule;
pub mod snapshots;
mod speed;

pub use agent::{Agent, AgentDeps, Timings};
