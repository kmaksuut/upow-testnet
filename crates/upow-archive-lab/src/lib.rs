#![forbid(unsafe_code)]

//! Isolated Phase 8.9.4 experimental archive prototype for U-PoW.
//! Default build has no active experimental backend; enable `--features experimental-archive`.

#[cfg(feature = "experimental-archive")]
pub mod baselines;
#[cfg(feature = "experimental-archive")]
pub mod error;
#[cfg(feature = "experimental-archive")]
pub mod format;
#[cfg(feature = "experimental-archive")]
pub mod lean_container;
#[cfg(feature = "experimental-archive")]
pub mod planner;
#[cfg(feature = "experimental-archive")]
pub mod projection;
#[cfg(feature = "experimental-archive")]
pub mod split_seek;
#[cfg(feature = "experimental-archive")]
pub mod store;
#[cfg(feature = "experimental-archive")]
pub mod workloads;

/// Marker function available even when built inertly without `experimental-archive`.
pub const EXPERIMENTAL_DEFAULT_OFF: bool = !cfg!(feature = "experimental-archive");
