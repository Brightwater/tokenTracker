//! Shared collector engine, configuration, quota probing, and OS setup helpers.
//!
//! Used by both the standalone `tokenTracker-collector` CLI binary and the
//! bundled local collector inside `tokenTracker-app`.

mod activity;
pub mod config;
pub(crate) mod fs_util;
pub mod observe;
pub mod quota;
pub mod service;
pub mod setup;
mod titles;
pub mod tokscale;
mod watcher;

/// Convenience result alias used across collector modules.
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
