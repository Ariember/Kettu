//! Blocking `std::io::Read`/`std::io::Write` adapter for broker use over any byte stream.
//! Performs no network dialing, binding, or socket operations.

use std::fmt;
use std::io::{ErrorKind, Read, Write};

use serde_json::Value;

use crate::transport::framer::{FRAME_HEADER_BYTES, encode_stream_frame};

use super::ChannelError;
use super::noise::{
    HANDSHAKE_HASH_LEN, HandshakeInitiator, HandshakeOutcome, HandshakeResponder, InitiatorConfig,
    KEY_LEN, ResponderConfig, TransportSession,
};
use super::protocol::{Channel, ChannelConfig, ChannelMessage};

/// Writes a single Noise handshake or transport message with its 2-byte big-endian length prefix.
pub fn write_framed_message<W: Write>(writer: &mut W, payload: &[u8]) -> Result<(), ChannelError> {
    let framed = encode_stream_frame(payload)?;
    writer
        .write_all(&framed)
        .map_err(|err| ChannelError::Io(err.kind()))?;
    writer.flush().map_err(|err| ChannelError::Io(err.kind()))
}

/// Reads a single 2-byte big-endian length-prefixed Noise message.
///
/// Returns `Ok(None)` on a clean EOF at a frame boundary, or `Err(ChannelError::UnexpectedEof)`
/// when EOF arrives mid-header or mid-payload.
pub fn read_framed_message<R: Read>(reader: &mut R) -> Result<Option<Vec<u8>>, ChannelError> {
    let Some(header) = read_header_or_eof(reader)? else {
        return Ok(None);
    };
    let length = u16::from_be_bytes(header) as usize;
    let mut payload = vec![0u8; length];
    if let Err(err) = reader.read_exact(&mut payload) {
        return Err(if err.kind() == ErrorKind::UnexpectedEof {
            ChannelError::UnexpectedEof
        } else {
            ChannelError::Io(err.kind())
        });
    }
    Ok(Some(payload))
}

fn read_header_or_eof<R: Read>(
    reader: &mut R,
) -> Result<Option<[u8; FRAME_HEADER_BYTES]>, ChannelError> {
    let mut header = [0u8; FRAME_HEADER_BYTES];
    let mut filled = 0usize;
    while filled < FRAME_HEADER_BYTES {
        match reader.read(&mut header[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(ChannelError::UnexpectedEof);
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(ChannelError::Io(err.kind())),
        }
    }
    Ok(Some(header))
}

/// Blocking Noise-encrypted channel over caller-supplied `Read` and `Write` handles.
pub struct BlockingChannel<R, W> {
    reader: R,
    writer: W,
    channel: Channel,
}

impl<R: Read, W: Write> BlockingChannel<R, W> {
    /// Runs the initiator side of an `IK` or `IKpsk1` handshake over `reader`/`writer` and
    /// returns the ready encrypted channel along with handshake metadata and remote payload.
    pub fn connect_initiator(
        mut reader: R,
        mut writer: W,
        config: InitiatorConfig<'_>,
        handshake_payload: &[u8],
        channel_config: ChannelConfig,
    ) -> Result<(Self, HandshakeOutcome), ChannelError> {
        channel_config.validate()?;
        let mut initiator = HandshakeInitiator::new(config)?;
        let msg1 = initiator.write_message_1(handshake_payload)?;
        write_framed_message(&mut writer, &msg1)?;
        let msg2 = read_framed_message(&mut reader)?.ok_or(ChannelError::UnexpectedEof)?;
        let (remote_payload, session) = initiator.read_message_2(&msg2)?;
        let outcome = HandshakeOutcome {
            remote_static_key: *session.remote_static_key(),
            handshake_hash: *session.handshake_hash(),
            remote_payload,
        };
        let channel = Self::from_session(reader, writer, session, channel_config)?;
        Ok((channel, outcome))
    }

    /// Runs the responder side of an `IK` or `IKpsk1` handshake over `reader`/`writer`,
    /// authorizing the peer's static key via `accept` before emitting message 2.
    pub fn accept_responder<F>(
        mut reader: R,
        mut writer: W,
        config: ResponderConfig<'_>,
        accept: F,
        response_payload: &[u8],
        channel_config: ChannelConfig,
    ) -> Result<(Self, HandshakeOutcome), ChannelError>
    where
        F: FnOnce(&[u8; KEY_LEN]) -> bool,
    {
        channel_config.validate()?;
        let mut responder = HandshakeResponder::new(config)?;
        let msg1 = read_framed_message(&mut reader)?.ok_or(ChannelError::UnexpectedEof)?;
        let first = responder.read_message_1(&msg1, accept)?;
        let (msg2, session) = responder.write_message_2(response_payload)?;
        write_framed_message(&mut writer, &msg2)?;
        let outcome = HandshakeOutcome {
            remote_static_key: first.remote_static_key,
            handshake_hash: *session.handshake_hash(),
            remote_payload: first.payload,
        };
        let channel = Self::from_session(reader, writer, session, channel_config)?;
        Ok((channel, outcome))
    }

    /// Wraps an already-completed [`TransportSession`] over `reader`/`writer`.
    pub fn from_session(
        reader: R,
        writer: W,
        session: TransportSession,
        channel_config: ChannelConfig,
    ) -> Result<Self, ChannelError> {
        let channel = Channel::new(session, channel_config)?;
        Ok(Self {
            reader,
            writer,
            channel,
        })
    }

    /// Sends one channel message (JSON or byte-stream chunk) and flushes the underlying writer.
    pub fn send(&mut self, message: &ChannelMessage) -> Result<(), ChannelError> {
        let writer = &mut self.writer;
        self.channel.send(message, |sealed| {
            let framed = encode_stream_frame(&sealed)?;
            writer
                .write_all(&framed)
                .map_err(|err| ChannelError::Io(err.kind()))
        })?;
        if let Err(err) = self.writer.flush() {
            return Err(self.channel.fail(ChannelError::Io(err.kind())));
        }
        Ok(())
    }

    /// Convenience helper to send a JSON value.
    pub fn send_json(&mut self, value: &Value) -> Result<(), ChannelError> {
        self.send(&ChannelMessage::Json(value.clone()))
    }

    /// Convenience helper to send a byte-stream payload.
    pub fn send_bytes(&mut self, stream: u32, data: &[u8]) -> Result<(), ChannelError> {
        self.send(&ChannelMessage::Bytes {
            stream,
            data: data.to_vec(),
        })
    }

    /// Reads and decrypts the next complete channel message, joining fragments as needed.
    ///
    /// Returns `Ok(None)` on a clean EOF between messages, or `Err` on truncated streams,
    /// decryption failures, or protocol violations (failing closed).
    pub fn recv(&mut self) -> Result<Option<ChannelMessage>, ChannelError> {
        if self.channel.is_closed() {
            return Err(self.channel.closed_error());
        }
        loop {
            let frame = match read_framed_message(&mut self.reader) {
                Ok(Some(frame)) => frame,
                Ok(None) => {
                    if self.channel.has_partial_message() {
                        return Err(self.channel.fail(ChannelError::UnexpectedEof));
                    }
                    self.channel.close();
                    return Ok(None);
                }
                Err(err) => return Err(self.channel.fail(err)),
            };
            if let Some(message) = self.channel.receive_frame(&frame)? {
                return Ok(Some(message));
            }
        }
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

    pub fn close(&mut self) {
        self.channel.close();
    }

    pub fn into_inner(self) -> (R, W) {
        (self.reader, self.writer)
    }
}

impl<R, W> fmt::Debug for BlockingChannel<R, W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlockingChannel")
            .field("channel", &self.channel)
            .finish()
    }
}
