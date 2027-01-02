//! Core of a remote-backed virtual drive: catalog, cache, upload queue and volume facade.
//! No network and no Windows-only APIs.

pub mod boot;
pub mod cache;
pub mod catalog;
pub mod crypto;
pub mod db;
pub mod error;
mod fsio;
pub mod path;
pub mod queue;
pub mod storage;
mod stream;
pub mod upgrade;
pub mod volume;

pub use fsio::write_synced;
