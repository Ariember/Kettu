//! Current-user Windows DPAPI protection via `kettu_host_core::dpapi`, wire-compatible with
//! .NET `ProtectedData::Protect/Unprotect` (`CurrentUser`, no optional entropy).

use kettu_host_core::dpapi::{protect, unprotect, zero_bytes};
use napi::bindgen_prelude::{AsyncTask, Buffer, Env, Error, Result, Task};
use napi_derive::napi;

fn protect_sync(input: &[u8]) -> Result<Vec<u8>> {
    protect(input).map_err(|err| Error::from_reason(err.message()))
}

fn unprotect_sync(input: &[u8]) -> Result<Vec<u8>> {
    unprotect(input).map_err(|err| Error::from_reason(err.message()))
}

pub struct DpapiOutput(Vec<u8>);

impl Drop for DpapiOutput {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            zero_bytes(&mut self.0);
        }
    }
}

pub struct DpapiTask {
    protect: bool,
    data: Buffer,
}

#[napi]
pub fn dpapi_protect(data: Buffer) -> AsyncTask<DpapiTask> {
    AsyncTask::new(DpapiTask {
        protect: true,
        data,
    })
}

#[napi]
pub fn dpapi_unprotect(data: Buffer) -> AsyncTask<DpapiTask> {
    AsyncTask::new(DpapiTask {
        protect: false,
        data,
    })
}

impl Task for DpapiTask {
    type Output = DpapiOutput;
    type JsValue = Buffer;

    fn compute(&mut self) -> Result<DpapiOutput> {
        let bytes = if self.protect {
            protect_sync(&self.data)?
        } else {
            unprotect_sync(&self.data)?
        };
        Ok(DpapiOutput(bytes))
    }

    fn resolve(&mut self, _env: Env, mut output: DpapiOutput) -> Result<Buffer> {
        Ok(std::mem::take(&mut output.0).into())
    }
}

#[cfg(test)]
mod tests {
    use kettu_host_core::dpapi::{MAX_DPAPI_CIPHERTEXT_BYTES, MAX_DPAPI_PLAINTEXT_BYTES};

    use super::{protect_sync, unprotect_sync};

    #[test]
    fn round_trips_secrets_and_rejects_tampering() {
        let plain = b"http://test:secret@proxy.invalid:9191";
        let sealed = protect_sync(plain).expect("protect secret");
        assert_ne!(sealed.as_slice(), plain);
        let opened = unprotect_sync(&sealed).expect("unprotect secret");
        assert_eq!(opened.as_slice(), plain);

        let empty_sealed = protect_sync(b"").expect("protect empty");
        assert_eq!(unprotect_sync(&empty_sealed).expect("unprotect empty"), b"");

        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 0xff;
        assert_eq!(
            unprotect_sync(&tampered).unwrap_err().reason,
            "DPAPI unprotect failed"
        );
        assert_eq!(
            unprotect_sync(b"").unwrap_err().reason,
            "DPAPI input is empty"
        );

        let over_plain = vec![0x61u8; MAX_DPAPI_PLAINTEXT_BYTES + 1];
        assert_eq!(
            protect_sync(&over_plain).unwrap_err().reason,
            "DPAPI input too large"
        );
        let over_cipher = vec![0x62u8; MAX_DPAPI_CIPHERTEXT_BYTES + 1];
        assert_eq!(
            unprotect_sync(&over_cipher).unwrap_err().reason,
            "DPAPI input too large"
        );
    }
}
