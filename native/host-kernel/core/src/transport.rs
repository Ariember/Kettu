//! Shared pure-Rust remote transport primitives used by both `kettu-host-kernel`
//! (N-API async host services) and `kettu-desktop` (cold GPUI services).
//!
//! Contains raw RFC 1951 channel compression, 2-byte length-prefixed Noise stream
//! framing, bounded transfer assembly/validation/hashing, and SSH subprocess
//! validation, command construction, and diagnostic buffering.

pub mod codec;
pub mod framer;
pub mod ssh;
pub mod transfer;
