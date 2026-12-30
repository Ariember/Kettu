//! Shared pure-Rust primitives used by both `kettu-host-kernel` and `kettu-desktop`.

#![cfg_attr(feature = "desktop", recursion_limit = "512")]

#[cfg(feature = "desktop")]
pub mod desktop;
pub mod search;

pub use search::{count_match_byte_spans, find_match_byte_spans, is_fast_foldable};
