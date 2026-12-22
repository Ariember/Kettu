//! Bounded single-buffer byte stream assembler for control-lane downloads and streamed responses.
//!
//! Accumulates incoming frames directly into one capacity-bounded `Vec<u8>` without
//! retaining per-frame JS arrays or double-copying on stream completion. Initial
//! reservation is capped to avoid allocation DoS from overstated declared sizes.

use napi::bindgen_prelude::{Result, Uint8Array};
use napi_derive::napi;

use super::{DEFAULT_CHUNK_BYTES, MAX_ASSEMBLER_BYTES, TransferError, TransferResult};

#[derive(Debug)]
pub(super) struct ByteAssembler {
    expected_size: usize,
    received: usize,
    buf: Vec<u8>,
    finished: bool,
}

impl ByteAssembler {
    pub(super) fn new(expected_size: usize, max_bytes: usize) -> TransferResult<Self> {
        if max_bytes > MAX_ASSEMBLER_BYTES {
            return Err(TransferError::InvalidArg(
                "Invalid byte assembler maxBytes limit",
            ));
        }
        if expected_size > max_bytes {
            return Err(TransferError::SizeOverflow);
        }
        // Cap initial reservation so a peer declaring a large size cannot force
        // immediate upfront allocation before sending actual bytes.
        let initial_cap = expected_size.min(DEFAULT_CHUNK_BYTES);
        Ok(Self {
            expected_size,
            received: 0,
            buf: Vec::with_capacity(initial_cap),
            finished: false,
        })
    }

    pub(super) fn received(&self) -> usize {
        self.received
    }

    pub(super) fn expected_size(&self) -> usize {
        self.expected_size
    }

    pub(super) fn push(&mut self, chunk: &[u8]) -> TransferResult<usize> {
        if self.finished {
            return Err(TransferError::Closed);
        }
        let next = self
            .received
            .checked_add(chunk.len())
            .ok_or(TransferError::SizeOverflow)?;
        if next > self.expected_size {
            return Err(TransferError::SizeOverflow);
        }
        if !chunk.is_empty() {
            if self.buf.capacity() < next {
                // Grow geometrically while never overshooting `expected_size`.
                let target_cap = self
                    .buf
                    .capacity()
                    .saturating_mul(2)
                    .max(next)
                    .min(self.expected_size);
                self.buf
                    .reserve_exact(target_cap.saturating_sub(self.buf.len()));
            }
            self.buf.extend_from_slice(chunk);
            self.received = next;
        }
        Ok(self.received)
    }

    pub(super) fn finish(&mut self) -> TransferResult<Vec<u8>> {
        if self.finished {
            return Err(TransferError::Closed);
        }
        if self.received != self.expected_size {
            return Err(TransferError::SizeMismatch {
                received: self.received as u64,
                expected: self.expected_size as u64,
            });
        }
        self.finished = true;
        let mut out = std::mem::take(&mut self.buf);
        out.shrink_to_fit();
        Ok(out)
    }

    pub(super) fn reset(&mut self) {
        self.finished = true;
        self.received = 0;
        self.buf.clear();
        self.buf.shrink_to_fit();
    }
}

#[napi]
pub struct NativeByteAssembler {
    inner: ByteAssembler,
}

#[napi]
impl NativeByteAssembler {
    #[napi(constructor)]
    pub fn new(expected_size: u32, max_bytes: Option<u32>) -> Result<Self> {
        let limit = max_bytes.map_or(MAX_ASSEMBLER_BYTES, |v| v as usize);
        let inner =
            ByteAssembler::new(expected_size as usize, limit).map_err(TransferError::into_napi)?;
        Ok(Self { inner })
    }

    #[napi(getter)]
    pub fn received(&self) -> u32 {
        self.inner.received() as u32
    }

    #[napi(getter)]
    pub fn expected_size(&self) -> u32 {
        self.inner.expected_size() as u32
    }

    #[napi]
    pub fn push(&mut self, chunk: Uint8Array) -> Result<u32> {
        let total = self
            .inner
            .push(chunk.as_ref())
            .map_err(TransferError::into_napi)?;
        Ok(total as u32)
    }

    #[napi]
    pub fn finish(&mut self) -> Result<Uint8Array> {
        let out = self.inner.finish().map_err(TransferError::into_napi)?;
        Ok(Uint8Array::new(out))
    }

    #[napi]
    pub fn reset(&mut self) {
        self.inner.reset();
    }
}
