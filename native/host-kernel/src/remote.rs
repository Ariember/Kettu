//! Length-prefixed binary stream framing for Noise transports (SSH, WSL, direct TCP, loopback).
//! Each frame is a 2-byte big-endian unsigned length prefix followed by the payload bytes.

use napi::Status;
use napi::bindgen_prelude::{Buffer, Error, Result, Uint8Array};
use napi_derive::napi;

const HEADER_BYTES: usize = 2;
const MAX_NOISE_MESSAGE: usize = u16::MAX as usize;
const DEFAULT_MAX_BUFFERED_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONFIGURED_BUFFER_BYTES: usize = 64 * 1024 * 1024;

// Limit JS objects as well as raw bytes when many tiny frames arrive together.
const MAX_BATCH: usize = 128;
const COMPACT_THRESHOLD: usize = 8 * 1024;
const SHRINK_CAPACITY_THRESHOLD: usize = 128 * 1024;
const SHRINK_TARGET_CAPACITY: usize = HEADER_BYTES + MAX_NOISE_MESSAGE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FramerError {
    MessageTooLong,
    InvalidBufferLimit,
    BufferLimitExceeded,
}

fn to_napi_error(error: FramerError) -> Error {
    match error {
        FramerError::MessageTooLong => Error::new(Status::InvalidArg, "Noise message is too long"),
        FramerError::InvalidBufferLimit => {
            Error::new(Status::InvalidArg, "Invalid stream framer buffer limit")
        }
        FramerError::BufferLimitExceeded => {
            Error::from_reason("Stream framer buffer limit exceeded")
        }
    }
}

/// Frames one Noise message with its 2-byte big-endian length header in a single allocation.
fn encode_frame_bytes(payload: &[u8]) -> std::result::Result<Vec<u8>, FramerError> {
    let length = u16::try_from(payload.len()).map_err(|_| FramerError::MessageTooLong)?;
    let mut framed = Vec::with_capacity(HEADER_BYTES + payload.len());
    framed.extend_from_slice(&length.to_be_bytes());
    framed.extend_from_slice(payload);
    Ok(framed)
}

/// Incremental bounded deframer for 2-byte big-endian length-prefixed binary streams.
struct StreamFramer {
    pending: Vec<u8>,
    head: usize,
    max_buffered_bytes: usize,
}

impl StreamFramer {
    fn new(max_buffered_bytes: usize) -> std::result::Result<Self, FramerError> {
        if !(HEADER_BYTES..=MAX_CONFIGURED_BUFFER_BYTES).contains(&max_buffered_bytes) {
            return Err(FramerError::InvalidBufferLimit);
        }
        Ok(Self {
            pending: Vec::new(),
            head: 0,
            max_buffered_bytes,
        })
    }

    fn buffered_len(&self) -> usize {
        self.pending.len() - self.head
    }

    fn reset(&mut self) {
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
        while out.len() < MAX_BATCH && bytes.len() - consumed >= HEADER_BYTES {
            let size = u16::from_be_bytes([bytes[consumed], bytes[consumed + 1]]) as usize;
            let start = consumed + HEADER_BYTES;
            let Some(frame) = bytes.get(start..start + size) else {
                break;
            };
            out.push(frame.to_vec());
            consumed = start + size;
        }
        (out, consumed)
    }

    /// Buffers raw bytes without decoding (used while a transport is paused).
    fn buffer(&mut self, chunk: &[u8]) -> std::result::Result<(), FramerError> {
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

    fn drain(&mut self) -> Vec<Vec<u8>> {
        let (out, consumed) = Self::decode(&self.pending[self.head..]);
        self.head += consumed;
        if self.head == self.pending.len() {
            self.pending.clear();
            self.head = 0;
            self.maybe_shrink();
        }
        out
    }

    fn push(&mut self, chunk: &[u8]) -> std::result::Result<Vec<Vec<u8>>, FramerError> {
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

#[napi]
pub fn encode_stream_frame(payload: Uint8Array) -> Result<Buffer> {
    let framed = encode_frame_bytes(payload.as_ref()).map_err(to_napi_error)?;
    Ok(Buffer::from(framed))
}

#[napi]
pub struct NativeStreamFramer {
    framer: StreamFramer,
}

#[napi]
impl NativeStreamFramer {
    #[napi(constructor)]
    pub fn new(max_buffered_bytes: Option<u32>) -> Result<Self> {
        let limit = max_buffered_bytes.map_or(DEFAULT_MAX_BUFFERED_BYTES, |value| value as usize);
        let framer = StreamFramer::new(limit).map_err(to_napi_error)?;
        Ok(Self { framer })
    }

    #[napi(getter)]
    pub fn buffered_bytes(&self) -> u32 {
        self.framer.buffered_len() as u32
    }

    #[napi]
    pub fn push(&mut self, chunk: Uint8Array) -> Result<Vec<Uint8Array>> {
        let frames = self.framer.push(chunk.as_ref()).map_err(to_napi_error)?;
        Ok(frames.into_iter().map(Uint8Array::new).collect())
    }

    #[napi]
    pub fn buffer(&mut self, chunk: Uint8Array) -> Result<()> {
        self.framer.buffer(chunk.as_ref()).map_err(to_napi_error)
    }

    #[napi]
    pub fn drain(&mut self) -> Vec<Uint8Array> {
        self.framer
            .drain()
            .into_iter()
            .map(Uint8Array::new)
            .collect()
    }

    #[napi]
    pub fn reset(&mut self) {
        self.framer.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_decodes_boundary_lengths() {
        let mut framer = StreamFramer::new(DEFAULT_MAX_BUFFERED_BYTES).unwrap();

        let empty = encode_frame_bytes(&[]).unwrap();
        assert_eq!(empty, vec![0x00, 0x00]);
        assert_eq!(framer.push(&empty).unwrap(), vec![Vec::<u8>::new()]);
        assert_eq!(framer.buffered_len(), 0);

        let max_payload = vec![0xab; MAX_NOISE_MESSAGE];
        let max_frame = encode_frame_bytes(&max_payload).unwrap();
        assert_eq!(max_frame.len(), HEADER_BYTES + MAX_NOISE_MESSAGE);
        assert_eq!(max_frame[0], 0xff);
        assert_eq!(max_frame[1], 0xff);
        assert_eq!(framer.push(&max_frame).unwrap(), vec![max_payload]);
        assert_eq!(framer.buffered_len(), 0);

        let oversized = vec![0u8; MAX_NOISE_MESSAGE + 1];
        assert_eq!(
            encode_frame_bytes(&oversized),
            Err(FramerError::MessageTooLong)
        );
    }

    #[test]
    fn reassembles_byte_by_byte_fragments_including_empty_frame() {
        let mut framer = StreamFramer::new(DEFAULT_MAX_BUFFERED_BYTES).unwrap();
        let mut wire = Vec::new();
        wire.extend_from_slice(&encode_frame_bytes(&[]).unwrap());
        wire.extend_from_slice(&encode_frame_bytes(b"hello").unwrap());
        wire.extend_from_slice(&encode_frame_bytes(&[1, 2, 3, 4]).unwrap());

        let mut received = Vec::new();
        for byte in &wire {
            received.extend(framer.push(&[*byte]).unwrap());
        }
        let expected = vec![Vec::<u8>::new(), b"hello".to_vec(), vec![1, 2, 3, 4]];
        assert_eq!(received, expected);
        assert_eq!(framer.buffered_len(), 0);
    }

    #[test]
    fn decodes_multi_frame_chunks_with_trailing_partial_and_completion() {
        let mut framer = StreamFramer::new(DEFAULT_MAX_BUFFERED_BYTES).unwrap();
        let f1 = encode_frame_bytes(b"alpha").unwrap();
        let f2 = encode_frame_bytes(b"beta").unwrap();
        let f3 = encode_frame_bytes(b"gamma-delta").unwrap();

        let mut chunk1 = Vec::new();
        chunk1.extend_from_slice(&f1);
        chunk1.extend_from_slice(&f2);
        chunk1.extend_from_slice(&f3[..1]);

        let out1 = framer.push(&chunk1).unwrap();
        assert_eq!(out1, vec![b"alpha".to_vec(), b"beta".to_vec()]);
        assert_eq!(framer.buffered_len(), 1);

        let f4 = encode_frame_bytes(b"omega").unwrap();
        let mut chunk2 = Vec::new();
        chunk2.extend_from_slice(&f3[1..]);
        chunk2.extend_from_slice(&f4);

        let out2 = framer.push(&chunk2).unwrap();
        assert_eq!(out2, vec![b"gamma-delta".to_vec(), b"omega".to_vec()]);
        assert_eq!(framer.buffered_len(), 0);
    }

    #[test]
    fn buffers_while_paused_and_drains_in_order() {
        let mut framer = StreamFramer::new(DEFAULT_MAX_BUFFERED_BYTES).unwrap();
        let f1 = encode_frame_bytes(b"first").unwrap();
        let f2 = encode_frame_bytes(b"second").unwrap();
        let f3 = encode_frame_bytes(b"third").unwrap();

        framer.buffer(&f1).unwrap();
        framer.buffer(&f2[..3]).unwrap();
        framer.buffer(&f2[3..]).unwrap();
        framer.buffer(&f3[..2]).unwrap();
        assert_eq!(framer.buffered_len(), f1.len() + f2.len() + 2);

        let drained = framer.drain();
        assert_eq!(drained, vec![b"first".to_vec(), b"second".to_vec()]);
        assert_eq!(framer.buffered_len(), 2);

        let completed = framer.push(&f3[2..]).unwrap();
        assert_eq!(completed, vec![b"third".to_vec()]);
        assert_eq!(framer.buffered_len(), 0);
    }

    #[test]
    fn batches_tiny_messages_without_losing_the_trailing_partial_frame() {
        let mut framer = StreamFramer::new(2048).unwrap();
        let wire = vec![0; 2 * (MAX_BATCH * 2 + 1) + 1];
        assert_eq!(framer.push(&wire).unwrap().len(), MAX_BATCH);
        assert_eq!(framer.drain().len(), MAX_BATCH);
        assert_eq!(framer.drain(), vec![Vec::<u8>::new()]);
        assert_eq!(framer.buffered_len(), 1);
        assert_eq!(framer.push(&[1, 42]).unwrap(), vec![vec![42]]);
    }

    #[test]
    fn enforces_buffer_limits_without_corrupting_state() {
        assert!(matches!(
            StreamFramer::new(0),
            Err(FramerError::InvalidBufferLimit)
        ));
        assert!(matches!(
            StreamFramer::new(1),
            Err(FramerError::InvalidBufferLimit)
        ));
        assert!(matches!(
            StreamFramer::new(MAX_CONFIGURED_BUFFER_BYTES + 1),
            Err(FramerError::InvalidBufferLimit)
        ));

        let mut framer = StreamFramer::new(8).unwrap();
        // Complete frames in a single chunk bypass the pending buffer on the fast path.
        let mut burst = Vec::new();
        for i in 0u8..4 {
            burst.extend_from_slice(&encode_frame_bytes(&[i; 6]).unwrap());
        }
        assert_eq!(framer.push(&burst).unwrap().len(), 4);
        assert_eq!(framer.buffered_len(), 0);

        // An incomplete frame exceeding the pending bound fails without mutating pending state.
        assert_eq!(framer.push(&[0x00]).unwrap().len(), 0);
        assert_eq!(framer.buffered_len(), 1);
        assert_eq!(
            framer.push(&[0x10, 1, 2, 3, 4, 5, 6, 7, 8]),
            Err(FramerError::BufferLimitExceeded)
        );
        assert_eq!(framer.buffered_len(), 1);

        // Paused raw buffering also enforces the bound.
        framer.reset();
        assert_eq!(framer.buffered_len(), 0);
        framer.buffer(&[0x00, 0x04, 1, 2]).unwrap();
        assert_eq!(
            framer.buffer(&[3, 4, 5, 6, 7]),
            Err(FramerError::BufferLimitExceeded)
        );
        assert_eq!(framer.buffered_len(), 4);
    }
}
