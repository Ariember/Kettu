//! Bounded single-buffer byte stream assembler for control-lane downloads and streamed responses.
//!
//! Wraps [`kettu_host_core::transport::transfer::ByteAssembler`] for N-API without
//! retaining per-frame JS arrays or double-copying on stream completion.

use kettu_host_core::transport::transfer::{ByteAssembler, MAX_ASSEMBLER_BYTES};
use napi::bindgen_prelude::{Result, Uint8Array};
use napi_derive::napi;

use super::transfer_error_into_napi;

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
            ByteAssembler::new(expected_size as usize, limit).map_err(transfer_error_into_napi)?;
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
            .map_err(transfer_error_into_napi)?;
        Ok(total as u32)
    }

    #[napi]
    pub fn finish(&mut self) -> Result<Uint8Array> {
        let out = self.inner.finish().map_err(transfer_error_into_napi)?;
        Ok(Uint8Array::new(out))
    }

    #[napi]
    pub fn reset(&mut self) {
        self.inner.reset();
    }
}
