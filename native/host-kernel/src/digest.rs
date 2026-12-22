//! Hash the exact byte range held by the host without copying or encoding it as JSON.
use napi::bindgen_prelude::{AsyncTask, Buffer, Env, Result, Task, Uint8Array};
use napi_derive::napi;
use sha2::{Digest, Sha256};

// A remote ZIP stream feeds one bounded 64 KiB chunk at a time.
#[napi]
pub fn crc32_update(crc: u32, chunk: Uint8Array) -> u32 {
    let mut hasher = crc32fast::Hasher::new_with_initial(crc);
    hasher.update(&chunk);
    hasher.finalize()
}

pub struct DigestTask(Buffer);

#[napi]
pub fn sha256(data: Buffer) -> AsyncTask<DigestTask> {
    AsyncTask::new(DigestTask(data))
}

impl Task for DigestTask {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<String> {
        Ok(format!("{:x}", Sha256::digest(&self.0)))
    }

    fn resolve(&mut self, _env: Env, digest: String) -> Result<String> {
        Ok(digest)
    }
}
