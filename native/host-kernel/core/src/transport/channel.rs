//! Paired `Noise_IK_25519_AESGCM_SHA256` and pairing `Noise_IKpsk1_25519_AESGCM_SHA256`
//! handshakes plus framed channel transport matching `src/shared/remote/noise.ts` and
//! `src/shared/remote/channel.ts`.
//!
//! Uses `snow` for all Noise cryptographic operations, `crate::transport::codec` for
//! bounded raw RFC 1951 JSON compression, and `crate::transport::framer` for 2-byte
//! length-prefixed stream framing. Performs no network I/O and never logs or persists keys.

mod blocking;
mod noise;
mod protocol;

#[cfg(test)]
mod tests;

use std::fmt;
use std::io;

use crate::transport::framer::FramerError;

pub use crate::transport::framer::{DEFAULT_MAX_BUFFERED_BYTES, MAX_NOISE_MESSAGE};

pub use blocking::{BlockingChannel, read_framed_message, write_framed_message};
pub use noise::{
    DEFAULT_PROLOGUE, DISCOVER_PROLOGUE, HANDSHAKE_HASH_LEN, HandshakeInitiator, HandshakeMessage1,
    HandshakeOutcome, HandshakeResponder, InitiatorConfig, KEY_LEN, NoisePattern, PSK_LEN, Psk,
    ResponderConfig, StaticKeypair, TAG_LEN, TransportSession,
};
pub use protocol::{
    BYTES_PER_FRAME, COMPRESS_THRESHOLD_BYTES, Channel, ChannelConfig, ChannelMessage,
    DEFAULT_REKEY_BYTES, DEFAULT_REKEY_INTERVAL, FRAME_HEADER_LEN, FramedChannel,
    MAX_FRAME_PAYLOAD, MAX_FRAME_PLAINTEXT, MAX_MESSAGE_BYTES, MIN_FRAME_PLAINTEXT, STREAM_ID_LEN,
};

/// Sanitized transport channel error that never exposes key material, payload bytes, or paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelError {
    InvalidConfig(&'static str),
    CryptoUnavailable,
    HandshakeFailed,
    StaticKeyRefused,
    EncryptFailed,
    DecryptFailed,
    MessageTooLarge,
    FrameTooLong,
    InflateLimitExceeded,
    CompressionFailed,
    DecompressionFailed,
    JsonEncode,
    JsonDecode,
    Protocol(&'static str),
    Framer(FramerError),
    UnexpectedEof,
    Io(io::ErrorKind),
    Closed,
}

impl ChannelError {
    /// Maps the error onto a sanitized wire error code.
    pub const fn safe_code(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) | Self::JsonEncode | Self::MessageTooLarge => "invalid_request",
            Self::StaticKeyRefused => "operation_restricted",
            Self::Closed | Self::UnexpectedEof => "session_closed",
            Self::CryptoUnavailable
            | Self::HandshakeFailed
            | Self::EncryptFailed
            | Self::DecryptFailed
            | Self::FrameTooLong
            | Self::InflateLimitExceeded
            | Self::CompressionFailed
            | Self::DecompressionFailed
            | Self::JsonDecode
            | Self::Protocol(_)
            | Self::Framer(_)
            | Self::Io(_) => "request_failed",
        }
    }

    /// Returns a human-readable diagnostic message free of secrets or payload content.
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::InvalidConfig(msg) => msg,
            Self::CryptoUnavailable => "Noise cryptographic backend is unavailable",
            Self::HandshakeFailed => "Noise handshake failed",
            Self::StaticKeyRefused => "Noise static key was refused",
            Self::EncryptFailed => "Noise message failed to encrypt",
            Self::DecryptFailed => "Noise message failed to decrypt",
            Self::MessageTooLarge => "Channel message is longer than 32 MiB",
            Self::FrameTooLong => "Noise message is too long",
            Self::InflateLimitExceeded => "Channel message inflates past 32 MiB",
            Self::CompressionFailed => "Channel message compression failed",
            Self::DecompressionFailed => "Channel message decompression failed",
            Self::JsonEncode => "Channel JSON message failed to encode",
            Self::JsonDecode => "Channel JSON message failed to decode",
            Self::Protocol(msg) => msg,
            Self::Framer(err) => err.message(),
            Self::UnexpectedEof => "Channel stream ended unexpectedly",
            Self::Io(_) => "Channel stream I/O failed",
            Self::Closed => "Channel is closed",
        }
    }
}

impl fmt::Display for ChannelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())
    }
}

impl std::error::Error for ChannelError {}

impl From<FramerError> for ChannelError {
    fn from(err: FramerError) -> Self {
        Self::Framer(err)
    }
}
