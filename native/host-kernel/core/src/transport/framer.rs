//! Length-prefixed binary stream framing for Noise transports (SSH, WSL, direct TCP, loopback).
//! Each frame is a 2-byte big-endian unsigned length prefix followed by the payload bytes.

pub const FRAME_HEADER_BYTES: usize = 2;
pub const MAX_NOISE_MESSAGE: usize = u16::MAX as usize;
pub const DEFAULT_MAX_BUFFERED_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CONFIGURED_BUFFER_BYTES: usize = 64 * 1024 * 1024;

// Limit caller allocations as well as raw bytes when many tiny frames arrive together.
pub const MAX_BATCH: usize = 128;
const COMPACT_THRESHOLD: usize = 8 * 1024;
const SHRINK_CAPACITY_THRESHOLD: usize = 128 * 1024;
const SHRINK_TARGET_CAPACITY: usize = FRAME_HEADER_BYTES + MAX_NOISE_MESSAGE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FramerError {
    MessageTooLong,
    InvalidBufferLimit,
    BufferLimitExceeded,
}

impl FramerError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::MessageTooLong => "Noise message is too long",
            Self::InvalidBufferLimit => "Invalid stream framer buffer limit",
            Self::BufferLimitExceeded => "Stream framer buffer limit exceeded",
        }
    }

    pub const fn is_invalid_arg(self) -> bool {
        matches!(self, Self::MessageTooLong | Self::InvalidBufferLimit)
    }
}

/// Frames one Noise message with its 2-byte big-endian length header in a single allocation.
pub fn encode_stream_frame(payload: &[u8]) -> Result<Vec<u8>, FramerError> {
    let length = u16::try_from(payload.len()).map_err(|_| FramerError::MessageTooLong)?;
    let mut framed = Vec::with_capacity(FRAME_HEADER_BYTES + payload.len());
    framed.extend_from_slice(&length.to_be_bytes());
    framed.extend_from_slice(payload);
    Ok(framed)
}

/// Incremental bounded deframer for 2-byte big-endian length-prefixed binary streams.
pub struct StreamFramer {
    pending: Vec<u8>,
    head: usize,
    max_buffered_bytes: usize,
}

impl StreamFramer {
    pub fn new(max_buffered_bytes: usize) -> Result<Self, FramerError> {
        if !(FRAME_HEADER_BYTES..=MAX_CONFIGURED_BUFFER_BYTES).contains(&max_buffered_bytes) {
            return Err(FramerError::InvalidBufferLimit);
        }
        Ok(Self {
            pending: Vec::new(),
            head: 0,
            max_buffered_bytes,
        })
    }

    pub fn buffered_len(&self) -> usize {
        self.pending.len() - self.head
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.pending.shrink_to_fit();
        self.head = 0;
    }

    fn compact(&mut self) {
        if self.head == 0 {
            return;
        }
        let remaining = self.buffered_len();
        if remaining == 0 {
            self.pending.clear();
        } else {
            self.pending.copy_within(self.head.., 0);
            self.pending.truncate(remaining);
        }
        self.head = 0;
    }

    fn maybe_shrink(&mut self) {
        if self.pending.is_empty() && self.pending.capacity() > SHRINK_CAPACITY_THRESHOLD {
            self.pending.shrink_to(SHRINK_TARGET_CAPACITY);
        }
    }

    fn decode(bytes: &[u8]) -> (Vec<Vec<u8>>, usize) {
        let mut out = Vec::new();
        let mut consumed = 0;
        while out.len() < MAX_BATCH && bytes.len() - consumed >= FRAME_HEADER_BYTES {
            let size = u16::from_be_bytes([bytes[consumed], bytes[consumed + 1]]) as usize;
            let start = consumed + FRAME_HEADER_BYTES;
            let Some(frame) = bytes.get(start..start + size) else {
                break;
            };
            out.push(frame.to_vec());
            consumed = start + size;
        }
        (out, consumed)
    }

    /// Buffers raw bytes without decoding (used while a transport is paused).
    pub fn buffer(&mut self, chunk: &[u8]) -> Result<(), FramerError> {
        if chunk.is_empty() {
            return Ok(());
        }
        let next_len = self
            .buffered_len()
            .checked_add(chunk.len())
            .ok_or(FramerError::BufferLimitExceeded)?;
        if next_len > self.max_buffered_bytes {
            return Err(FramerError::BufferLimitExceeded);
        }
        if self.head > 0
            && (self.head >= COMPACT_THRESHOLD
                || self.pending.len().saturating_add(chunk.len()) > self.max_buffered_bytes)
        {
            self.compact();
        }
        self.pending.extend_from_slice(chunk);
        Ok(())
    }

    pub fn drain(&mut self) -> Vec<Vec<u8>> {
        let (out, consumed) = Self::decode(&self.pending[self.head..]);
        self.head += consumed;
        if self.head == self.pending.len() {
            self.pending.clear();
            self.head = 0;
            self.maybe_shrink();
        }
        out
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Vec<u8>>, FramerError> {
        if self.buffered_len() > 0 {
            self.buffer(chunk)?;
            return Ok(self.drain());
        }
        // Whole frames in the incoming chunk need no intermediate copy.
        let (out, consumed) = Self::decode(chunk);
        self.buffer(&chunk[consumed..])?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_decodes_boundary_lengths() {
        let mut framer = StreamFramer::new(DEFAULT_MAX_BUFFERED_BYTES).unwrap();

        let empty = encode_stream_frame(&[]).unwrap();
        assert_eq!(empty, vec![0x00, 0x00]);
        assert_eq!(framer.push(&empty).unwrap(), vec![Vec::<u8>::new()]);
        assert_eq!(framer.buffered_len(), 0);

        let max_payload = vec![0xab; MAX_NOISE_MESSAGE];
        let max_frame = encode_stream_frame(&max_payload).unwrap();
        assert_eq!(max_frame.len(), FRAME_HEADER_BYTES + MAX_NOISE_MESSAGE);
        assert_eq!(max_frame[0], 0xff);
        assert_eq!(max_frame[1], 0xff);
        assert_eq!(framer.push(&max_frame).unwrap(), vec![max_payload]);
        assert_eq!(framer.buffered_len(), 0);

        assert_eq!(
            encode_stream_frame(&vec![0u8; MAX_NOISE_MESSAGE + 1]),
            Err(FramerError::MessageTooLong)
        );
    }

    #[test]
    fn batches_tiny_messages_and_enforces_buffer_limits() {
        let mut framer = StreamFramer::new(2048).unwrap();
        let wire = vec![0; 2 * (MAX_BATCH * 2 + 1) + 1];
        assert_eq!(framer.push(&wire).unwrap().len(), MAX_BATCH);
        assert_eq!(framer.drain().len(), MAX_BATCH);
        assert_eq!(framer.drain(), vec![Vec::<u8>::new()]);
        assert_eq!(framer.buffered_len(), 1);
        assert_eq!(framer.push(&[1, 42]).unwrap(), vec![vec![42]]);

        let mut tiny = StreamFramer::new(8).unwrap();
        assert_eq!(tiny.push(&[0x00]).unwrap().len(), 0);
        assert_eq!(
            tiny.push(&[0x10, 1, 2, 3, 4, 5, 6, 7, 8]),
            Err(FramerError::BufferLimitExceeded)
        );
        assert_eq!(tiny.buffered_len(), 1);
    }
}
