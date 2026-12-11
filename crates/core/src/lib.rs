//! Core of a remote-backed virtual drive: catalog, cache, upload queue and volume facade.
//! No network and no Windows-only APIs.

pub mod catalog;
pub mod db;
pub mod error;
pub mod path;
