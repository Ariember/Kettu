//! Shared pure-Rust primitives used by both `kettu-host-kernel` and `kettu-desktop`.

#![cfg_attr(feature = "desktop", recursion_limit = "512")]

#[cfg(feature = "desktop")]
pub mod desktop;
#[cfg(windows)]
pub mod dpapi;
pub mod git;
pub mod protocol;
pub mod pty;
pub mod screen;
pub mod search;
pub mod send_ledger;
pub mod send_recovery;
#[cfg(feature = "remote")]
pub mod transport;
pub mod turn_dispatch;
pub mod turn_lifecycle;
pub mod worktree_fs;

pub use search::{count_match_byte_spans, find_match_byte_spans, is_fast_foldable};
