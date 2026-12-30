//! N-API adapter. No Node buffers are retained across chunks or after EOF.
use kettu_host_core::protocol::AgentDecoder;
use napi::bindgen_prelude::{Error, Result, Uint8Array};
use napi_derive::napi;

#[napi]
pub struct NativeAgentDecoder {
    inner: AgentDecoder,
}

#[napi]
impl NativeAgentDecoder {
    #[napi(constructor)]
    pub fn new(protocol: String, max_bytes: u32) -> Result<Self> {
        let inner = AgentDecoder::new(&protocol, max_bytes as usize).map_err(Error::from_reason)?;
        Ok(Self { inner })
    }

    #[napi]
    pub fn push(&mut self, chunk: Uint8Array) -> Vec<Option<String>> {
        self.inner.push(chunk.as_ref())
    }

    #[napi]
    pub fn finish(&mut self) -> Vec<Option<String>> {
        self.inner.finish()
    }
}
