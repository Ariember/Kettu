//! Interoperable framed channel transport matching `src/shared/remote/channel.ts`.
//!
//! Each encrypted Noise transport message carries a padded plaintext frame:
//! `[flags: u8][payload_len: u16 big-endian][payload][zero padding]`, padded up to
//! powers of two in `[256..=65519]` so relays only observe coarse frame buckets.

use std::fmt;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::transport::codec::{deflate_raw_bytes, inflate_raw_bytes};
use crate::transport::framer::{
    DEFAULT_MAX_BUFFERED_BYTES, FRAME_HEADER_BYTES, MAX_CONFIGURED_BUFFER_BYTES, MAX_NOISE_MESSAGE,
    StreamFramer, encode_stream_frame,
};

use super::ChannelError;
use super::noise::{HANDSHAKE_HASH_LEN, KEY_LEN, TAG_LEN, TransportSession, zero_bytes};

/// Maximum assembled or inflated channel message size (32 MiB).
pub const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
/// Largest plaintext frame inside a 65535-byte Noise transport message (`65535 - 16`).
pub const MAX_FRAME_PLAINTEXT: usize = MAX_NOISE_MESSAGE - TAG_LEN;
/// Smallest padded plaintext frame size.
pub const MIN_FRAME_PLAINTEXT: usize = 256;
/// Channel frame header size: 1 byte flags + 2 bytes big-endian payload length.
pub const FRAME_HEADER_LEN: usize = 3;
/// Largest payload slice carried by a single channel frame (`65519 - 3`).
pub const MAX_FRAME_PAYLOAD: usize = MAX_FRAME_PLAINTEXT - FRAME_HEADER_LEN;
/// Leading big-endian stream id size for `BYTES` messages.
pub const STREAM_ID_LEN: usize = 4;
/// Maximum byte-stream payload that fits in a single frame (`65516 - 4`).
pub const BYTES_PER_FRAME: usize = MAX_FRAME_PAYLOAD - STREAM_ID_LEN;
/// JSON payloads strictly longer than 1 KiB are compressed with raw RFC 1951 DEFLATE.
pub const COMPRESS_THRESHOLD_BYTES: usize = 1024;
/// Default sending-key rekey threshold in padded plaintext bytes (1 GiB).
pub const DEFAULT_REKEY_BYTES: u64 = 1024 * 1024 * 1024;
/// Default sending-key rekey interval (1 hour).
pub const DEFAULT_REKEY_INTERVAL: Duration = Duration::from_secs(60 * 60);

const KIND_MASK: u8 = 0b11;
const KIND_JSON: u8 = 0;
const KIND_DEFLATED_JSON: u8 = 1;
const KIND_BYTES: u8 = 2;
const FLAG_REKEY: u8 = 0x40;
const FLAG_MORE: u8 = 0x80;
const KNOWN_FLAGS: u8 = KIND_MASK | FLAG_REKEY | FLAG_MORE;

/// Application message carried over the encrypted channel.
#[derive(Debug, Clone, PartialEq)]
pub enum ChannelMessage {
    Json(Value),
    Bytes { stream: u32, data: Vec<u8> },
}

/// Configuration for channel rekeying and stream deframing bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelConfig {
    /// Padded plaintext bytes encrypted under one sending key before rekeying.
    pub rekey_bytes: u64,
    /// Elapsed time before a sending key rekeys on the next frame.
    pub rekey_interval: Duration,
    /// Upper bound on buffered stream bytes for `FramedChannel`.
    pub max_buffered_bytes: usize,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            rekey_bytes: DEFAULT_REKEY_BYTES,
            rekey_interval: DEFAULT_REKEY_INTERVAL,
            max_buffered_bytes: DEFAULT_MAX_BUFFERED_BYTES,
        }
    }
}

impl ChannelConfig {
    pub(super) fn validate(&self) -> Result<(), ChannelError> {
        if self.rekey_bytes == 0 {
            return Err(ChannelError::InvalidConfig(
                "Channel rekey byte threshold must be positive",
            ));
        }
        if !(FRAME_HEADER_BYTES..=MAX_CONFIGURED_BUFFER_BYTES).contains(&self.max_buffered_bytes) {
            return Err(ChannelError::InvalidConfig(
                "Invalid stream framer buffer limit",
            ));
        }
        Ok(())
    }
}

struct PartialMessage {
    kind: u8,
    body: Vec<u8>,
}

/// Message-level channel state machine over Noise transport ciphertexts.
///
/// Any decryption, framing, padding, size, inflation, or JSON decode failure ends
/// the channel permanently (fail-closed) and drops its transport key state.
pub struct Channel {
    transport: Option<TransportSession>,
    remote_static_key: [u8; KEY_LEN],
    handshake_hash: [u8; HANDSHAKE_HASH_LEN],
    config: ChannelConfig,
    sent_on_key: u64,
    key_since: Instant,
    partial: Option<PartialMessage>,
    closed: bool,
    terminal_error: Option<ChannelError>,
}

impl Channel {
    pub fn new(session: TransportSession, config: ChannelConfig) -> Result<Self, ChannelError> {
        Self::new_at(session, config, Instant::now())
    }

    pub fn new_at(
        session: TransportSession,
        config: ChannelConfig,
        now: Instant,
    ) -> Result<Self, ChannelError> {
        config.validate()?;
        let remote_static_key = *session.remote_static_key();
        let handshake_hash = *session.handshake_hash();
        Ok(Self {
            transport: Some(session),
            remote_static_key,
            handshake_hash,
            config,
            sent_on_key: 0,
            key_since: now,
            partial: None,
            closed: false,
            terminal_error: None,
        })
    }

    pub const fn remote_static_key(&self) -> &[u8; KEY_LEN] {
        &self.remote_static_key
    }

    pub const fn handshake_hash(&self) -> &[u8; HANDSHAKE_HASH_LEN] {
        &self.handshake_hash
    }

    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    pub const fn has_partial_message(&self) -> bool {
        self.partial.is_some()
    }

    /// Cleanly closes the channel, dropping transport ciphers and any partial reassembly state.
    pub fn close(&mut self) {
        self.closed = true;
        self.transport = None;
        self.partial = None;
    }

    /// Encodes, optionally compresses, fragments, pads, and encrypts `message`, passing each
    /// Noise transport message to `on_frame` in wire order.
    ///
    /// Invalid or oversized messages fail before encrypting any frame without closing the channel.
    pub fn send<F>(&mut self, message: &ChannelMessage, on_frame: F) -> Result<(), ChannelError>
    where
        F: FnMut(Vec<u8>) -> Result<(), ChannelError>,
    {
        self.send_at(message, Instant::now(), on_frame)
    }

    /// Variant of [`Self::send`] using an explicit timestamp for deterministic rekey tests.
    pub fn send_at<F>(
        &mut self,
        message: &ChannelMessage,
        now: Instant,
        mut on_frame: F,
    ) -> Result<(), ChannelError>
    where
        F: FnMut(Vec<u8>) -> Result<(), ChannelError>,
    {
        if self.closed {
            return Err(self.closed_error());
        }
        let (kind, body) = encode_message(message)?;
        let mut offset = 0usize;
        loop {
            let chunk_len = (body.len() - offset).min(MAX_FRAME_PAYLOAD);
            let payload = &body[offset..offset + chunk_len];
            offset += chunk_len;
            let more = offset < body.len();
            let flags = kind | if more { FLAG_MORE } else { 0 };
            let sealed = self.encrypt_frame(flags, payload, now)?;
            if let Err(err) = on_frame(sealed) {
                // Outgoing nonce was already spent; fail closed so the stream cannot desync.
                return Err(self.fail(err));
            }
            if !more {
                break;
            }
        }
        Ok(())
    }

    /// Convenience wrapper around [`Self::send`] that collects the encrypted frames.
    pub fn send_to_vec(&mut self, message: &ChannelMessage) -> Result<Vec<Vec<u8>>, ChannelError> {
        self.send_to_vec_at(message, Instant::now())
    }

    /// Convenience wrapper around [`Self::send_at`] that collects the encrypted frames.
    pub fn send_to_vec_at(
        &mut self,
        message: &ChannelMessage,
        now: Instant,
    ) -> Result<Vec<Vec<u8>>, ChannelError> {
        let mut frames = Vec::new();
        self.send_at(message, now, |frame| {
            frames.push(frame);
            Ok(())
        })?;
        Ok(frames)
    }

    /// Decrypts, validates, and reassembles one Noise transport message from the peer.
    ///
    /// Returns `Ok(None)` when waiting for subsequent fragments (`MORE`), `Ok(Some(msg))`
    /// when a complete message is ready, or fails closed on any error.
    pub fn receive_frame(&mut self, sealed: &[u8]) -> Result<Option<ChannelMessage>, ChannelError> {
        if self.closed {
            return Err(self.closed_error());
        }
        let frame = match self.transport.as_mut() {
            Some(transport) => match transport.decrypt(sealed) {
                Ok(frame) => frame,
                Err(err) => return Err(self.fail(err)),
            },
            None => return Err(self.closed_error()),
        };
        let result = self.handle_decrypted_frame(&frame);
        match result {
            Ok(msg) => Ok(msg),
            Err(err) => Err(self.fail(err)),
        }
    }

    fn encrypt_frame(
        &mut self,
        flags: u8,
        payload: &[u8],
        now: Instant,
    ) -> Result<Vec<u8>, ChannelError> {
        let padded_len = padded_size(FRAME_HEADER_LEN + payload.len());
        let next_sent = self.sent_on_key.saturating_add(padded_len as u64);
        let rekey = next_sent >= self.config.rekey_bytes
            || now.saturating_duration_since(self.key_since) >= self.config.rekey_interval;

        let mut frame = vec![0u8; padded_len];
        frame[0] = flags | if rekey { FLAG_REKEY } else { 0 };
        let len_be = u16::try_from(payload.len())
            .map_err(|_| self.fail(ChannelError::FrameTooLong))?
            .to_be_bytes();
        frame[1] = len_be[0];
        frame[2] = len_be[1];
        frame[FRAME_HEADER_LEN..FRAME_HEADER_LEN + payload.len()].copy_from_slice(payload);

        let sealed = match self.transport.as_mut() {
            Some(transport) => {
                let encrypted = transport.encrypt(&frame);
                zero_bytes(&mut frame);
                match encrypted {
                    Ok(sealed) => {
                        if rekey {
                            transport.rekey_outgoing();
                            self.sent_on_key = 0;
                            self.key_since = now;
                        } else {
                            self.sent_on_key = next_sent;
                        }
                        sealed
                    }
                    Err(err) => return Err(self.fail(err)),
                }
            }
            None => {
                zero_bytes(&mut frame);
                return Err(self.closed_error());
            }
        };
        Ok(sealed)
    }

    fn handle_decrypted_frame(
        &mut self,
        frame: &[u8],
    ) -> Result<Option<ChannelMessage>, ChannelError> {
        if frame.len() < FRAME_HEADER_LEN {
            return Err(ChannelError::Protocol("Channel frame is too short"));
        }
        let flags = frame[0];
        let kind = flags & KIND_MASK;
        if (flags & !KNOWN_FLAGS) != 0 || kind == KIND_MASK {
            return Err(ChannelError::Protocol("Channel frame has unknown flags"));
        }
        let payload_len = u16::from_be_bytes([frame[1], frame[2]]) as usize;
        let end = FRAME_HEADER_LEN + payload_len;
        if end > frame.len() {
            return Err(ChannelError::Protocol(
                "Channel frame length is past the frame",
            ));
        }
        if frame[end..].iter().any(|&b| b != 0) {
            return Err(ChannelError::Protocol("Channel frame padding is not zero"));
        }
        if (flags & FLAG_REKEY) != 0
            && let Some(transport) = self.transport.as_mut()
        {
            transport.rekey_incoming();
        }

        let payload = &frame[FRAME_HEADER_LEN..end];
        let more = (flags & FLAG_MORE) != 0;

        if let Some(partial) = self.partial.as_mut() {
            if partial.kind != kind {
                return Err(ChannelError::Protocol(
                    "Channel message changes kind between frames",
                ));
            }
            let next_len = partial
                .body
                .len()
                .checked_add(payload.len())
                .ok_or(ChannelError::MessageTooLarge)?;
            if next_len > MAX_MESSAGE_BYTES {
                return Err(ChannelError::MessageTooLarge);
            }
            partial.body.extend_from_slice(payload);
            if more {
                return Ok(None);
            }
            let completed = self.partial.take().expect("partial message checked above");
            return decode_message(completed.kind, &completed.body).map(Some);
        }

        if payload.len() > MAX_MESSAGE_BYTES {
            return Err(ChannelError::MessageTooLarge);
        }
        if more {
            self.partial = Some(PartialMessage {
                kind,
                body: payload.to_vec(),
            });
            return Ok(None);
        }
        decode_message(kind, payload).map(Some)
    }

    pub(super) fn fail(&mut self, error: ChannelError) -> ChannelError {
        if !self.closed {
            self.closed = true;
            self.transport = None;
            self.partial = None;
            self.terminal_error = Some(error.clone());
        }
        self.closed_error()
    }

    pub(super) fn closed_error(&self) -> ChannelError {
        self.terminal_error.clone().unwrap_or(ChannelError::Closed)
    }
}

impl fmt::Debug for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Channel")
            .field("closed", &self.closed)
            .field("has_partial", &self.partial.is_some())
            .finish()
    }
}

/// Pure feed-based framed channel combining [`Channel`] with [`StreamFramer`] for
/// 2-byte big-endian length-prefixed byte streams.
pub struct FramedChannel {
    channel: Channel,
    framer: StreamFramer,
    end_notified: bool,
}

impl FramedChannel {
    pub fn new(session: TransportSession, config: ChannelConfig) -> Result<Self, ChannelError> {
        Self::new_at(session, config, Instant::now())
    }

    pub fn new_at(
        session: TransportSession,
        config: ChannelConfig,
        now: Instant,
    ) -> Result<Self, ChannelError> {
        let framer = StreamFramer::new(config.max_buffered_bytes)?;
        let channel = Channel::new_at(session, config, now)?;
        Ok(Self {
            channel,
            framer,
            end_notified: false,
        })
    }

    pub const fn remote_static_key(&self) -> &[u8; KEY_LEN] {
        self.channel.remote_static_key()
    }

    pub const fn handshake_hash(&self) -> &[u8; HANDSHAKE_HASH_LEN] {
        self.channel.handshake_hash()
    }

    pub const fn is_closed(&self) -> bool {
        self.channel.is_closed()
    }

    pub fn buffered_bytes(&self) -> usize {
        self.framer.buffered_len()
    }

    /// Returns `true` when incomplete stream frame bytes or message fragments are buffered.
    pub fn has_pending_input(&self) -> bool {
        self.framer.buffered_len() > 0 || self.channel.has_partial_message()
    }

    /// Cleanly closes the channel and drops buffered bytes.
    pub fn close(&mut self) {
        self.framer.reset();
        self.channel.close();
    }

    /// Encrypts and 2-byte-length-frames `message`, emitting each framed chunk to `on_chunk`.
    pub fn send_framed<F>(
        &mut self,
        message: &ChannelMessage,
        on_chunk: F,
    ) -> Result<(), ChannelError>
    where
        F: FnMut(Vec<u8>) -> Result<(), ChannelError>,
    {
        self.send_framed_at(message, Instant::now(), on_chunk)
    }

    /// Variant of [`Self::send_framed`] with an explicit timestamp.
    pub fn send_framed_at<F>(
        &mut self,
        message: &ChannelMessage,
        now: Instant,
        mut on_chunk: F,
    ) -> Result<(), ChannelError>
    where
        F: FnMut(Vec<u8>) -> Result<(), ChannelError>,
    {
        self.channel.send_at(message, now, |sealed| {
            let framed = encode_stream_frame(&sealed)?;
            on_chunk(framed)
        })
    }

    /// Encrypts and frames `message` into a contiguous wire byte buffer.
    pub fn send_framed_bytes(&mut self, message: &ChannelMessage) -> Result<Vec<u8>, ChannelError> {
        let mut wire = Vec::new();
        self.send_framed(message, |framed| {
            wire.extend_from_slice(&framed);
            Ok(())
        })?;
        Ok(wire)
    }

    /// Feeds raw stream bytes into the bounded deframer and decrypts every complete frame.
    ///
    /// Delivers decoded messages in order to `on_message`. On any framing, decryption, or
    /// protocol error, closes the channel, notifies `on_end` at most once, and returns `Err`.
    pub fn feed<M, E>(
        &mut self,
        chunk: &[u8],
        mut on_message: M,
        mut on_end: E,
    ) -> Result<(), ChannelError>
    where
        M: FnMut(ChannelMessage),
        E: FnMut(&ChannelError),
    {
        if self.channel.is_closed() {
            return Err(self.channel.closed_error());
        }
        let first_batch = match self.framer.push(chunk) {
            Ok(frames) => frames,
            Err(err) => {
                let err = self.fail_and_notify(err.into(), &mut on_end);
                return Err(err);
            }
        };
        if let Err(err) = self.process_batch(first_batch, &mut on_message) {
            let err = self.fail_and_notify(err, &mut on_end);
            return Err(err);
        }
        // StreamFramer yields at most MAX_BATCH frames per call; keep draining while complete frames remain.
        while !self.channel.is_closed() && self.framer.buffered_len() >= FRAME_HEADER_BYTES {
            let batch = self.framer.drain();
            if batch.is_empty() {
                break;
            }
            if let Err(err) = self.process_batch(batch, &mut on_message) {
                let err = self.fail_and_notify(err, &mut on_end);
                return Err(err);
            }
        }
        Ok(())
    }

    fn process_batch<M>(
        &mut self,
        frames: Vec<Vec<u8>>,
        on_message: &mut M,
    ) -> Result<(), ChannelError>
    where
        M: FnMut(ChannelMessage),
    {
        for frame in frames {
            if let Some(msg) = self.channel.receive_frame(&frame)? {
                on_message(msg);
            }
        }
        Ok(())
    }

    fn fail_and_notify<E>(&mut self, err: ChannelError, on_end: &mut E) -> ChannelError
    where
        E: FnMut(&ChannelError),
    {
        self.framer.reset();
        let terminal = self.channel.fail(err);
        if !self.end_notified {
            self.end_notified = true;
            on_end(&terminal);
        }
        terminal
    }
}

impl fmt::Debug for FramedChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FramedChannel")
            .field("channel", &self.channel)
            .field("buffered_bytes", &self.framer.buffered_len())
            .finish()
    }
}

/// Smallest power-of-two bucket in `[MIN_FRAME_PLAINTEXT..=MAX_FRAME_PLAINTEXT]` holding `length`.
pub(super) fn padded_size(length: usize) -> usize {
    let mut size = MIN_FRAME_PLAINTEXT;
    while size < length && size < MAX_FRAME_PLAINTEXT {
        size *= 2;
    }
    size.min(MAX_FRAME_PLAINTEXT)
}

fn encode_message(message: &ChannelMessage) -> Result<(u8, Vec<u8>), ChannelError> {
    match message {
        ChannelMessage::Json(value) => {
            let body = serde_json::to_vec(value).map_err(|_| ChannelError::JsonEncode)?;
            if body.len() > MAX_MESSAGE_BYTES {
                return Err(ChannelError::MessageTooLarge);
            }
            if body.len() > COMPRESS_THRESHOLD_BYTES {
                let deflated =
                    deflate_raw_bytes(&body).map_err(|_| ChannelError::CompressionFailed)?;
                if deflated.len() > MAX_MESSAGE_BYTES {
                    return Err(ChannelError::MessageTooLarge);
                }
                Ok((KIND_DEFLATED_JSON, deflated))
            } else {
                Ok((KIND_JSON, body))
            }
        }
        ChannelMessage::Bytes { stream, data } => {
            let Some(total) = STREAM_ID_LEN.checked_add(data.len()) else {
                return Err(ChannelError::MessageTooLarge);
            };
            if total > MAX_MESSAGE_BYTES {
                return Err(ChannelError::MessageTooLarge);
            }
            let mut body = Vec::with_capacity(total);
            body.extend_from_slice(&stream.to_be_bytes());
            body.extend_from_slice(data);
            Ok((KIND_BYTES, body))
        }
    }
}

fn decode_message(kind: u8, body: &[u8]) -> Result<ChannelMessage, ChannelError> {
    match kind {
        KIND_BYTES => {
            if body.len() < STREAM_ID_LEN {
                return Err(ChannelError::Protocol(
                    "Channel bytes message has no stream id",
                ));
            }
            let stream = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
            Ok(ChannelMessage::Bytes {
                stream,
                data: body[STREAM_ID_LEN..].to_vec(),
            })
        }
        KIND_JSON => {
            let text = std::str::from_utf8(body).map_err(|_| ChannelError::JsonDecode)?;
            let value = serde_json::from_str(text).map_err(|_| ChannelError::JsonDecode)?;
            Ok(ChannelMessage::Json(value))
        }
        KIND_DEFLATED_JSON => {
            let inflated = inflate_raw_bytes(body, MAX_MESSAGE_BYTES)
                .map_err(|_| ChannelError::DecompressionFailed)?
                .ok_or(ChannelError::InflateLimitExceeded)?;
            let text = std::str::from_utf8(&inflated).map_err(|_| ChannelError::JsonDecode)?;
            let value = serde_json::from_str(text).map_err(|_| ChannelError::JsonDecode)?;
            Ok(ChannelMessage::Json(value))
        }
        _ => Err(ChannelError::Protocol("Channel frame has unknown flags")),
    }
}
