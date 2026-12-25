//! Current-user Windows DPAPI protection via `crypt32.dll`, wire-compatible with
//! .NET `ProtectedData::Protect/Unprotect` (`CurrentUser`, no optional entropy).
use std::ptr::{null, null_mut};

use napi::bindgen_prelude::{AsyncTask, Buffer, Env, Error, Result, Task};
use napi_derive::napi;
use windows_sys::Win32::Foundation::LocalFree;

const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

#[repr(C)]
struct DataBlob {
    cb_data: u32,
    pb_data: *mut u8,
}

#[link(name = "crypt32")]
unsafe extern "system" {
    fn CryptProtectData(
        p_data_in: *const DataBlob,
        sz_data_descr: *const u16,
        p_optional_entropy: *const DataBlob,
        pv_reserved: *mut core::ffi::c_void,
        p_prompt_struct: *const core::ffi::c_void,
        dw_flags: u32,
        p_data_out: *mut DataBlob,
    ) -> i32;

    fn CryptUnprotectData(
        p_data_in: *const DataBlob,
        ppsz_data_descr: *mut *mut u16,
        p_optional_entropy: *const DataBlob,
        pv_reserved: *mut core::ffi::c_void,
        p_prompt_struct: *const core::ffi::c_void,
        dw_flags: u32,
        p_data_out: *mut DataBlob,
    ) -> i32;
}

fn protect_sync(input: &[u8]) -> Result<Vec<u8>> {
    let len =
        u32::try_from(input.len()).map_err(|_| Error::from_reason("DPAPI input too large"))?;
    let mut empty = 0u8;
    let in_blob = DataBlob {
        cb_data: len,
        pb_data: if len == 0 {
            &mut empty
        } else {
            input.as_ptr() as *mut u8
        },
    };
    let mut out_blob = DataBlob {
        cb_data: 0,
        pb_data: null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            null(),
            null(),
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(Error::from_reason("DPAPI protect failed"));
    }
    let out = if out_blob.cb_data == 0 || out_blob.pb_data.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) }.to_vec()
    };
    if !out_blob.pb_data.is_null() {
        unsafe {
            LocalFree(out_blob.pb_data.cast());
        }
    }
    if out.is_empty() {
        return Err(Error::from_reason("DPAPI protect returned empty output"));
    }
    Ok(out)
}

fn unprotect_sync(input: &[u8]) -> Result<Vec<u8>> {
    let len =
        u32::try_from(input.len()).map_err(|_| Error::from_reason("DPAPI input too large"))?;
    if len == 0 {
        return Err(Error::from_reason("DPAPI input is empty"));
    }
    let in_blob = DataBlob {
        cb_data: len,
        pb_data: input.as_ptr() as *mut u8,
    };
    let mut out_blob = DataBlob {
        cb_data: 0,
        pb_data: null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            null_mut(),
            null(),
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(Error::from_reason("DPAPI unprotect failed"));
    }
    let out = if out_blob.cb_data == 0 || out_blob.pb_data.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) }.to_vec()
    };
    if !out_blob.pb_data.is_null() {
        unsafe {
            // Zero plaintext bytes before releasing Windows heap memory.
            std::ptr::write_bytes(out_blob.pb_data, 0, out_blob.cb_data as usize);
            LocalFree(out_blob.pb_data.cast());
        }
    }
    Ok(out)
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
    type Output = Vec<u8>;
    type JsValue = Buffer;

    fn compute(&mut self) -> Result<Vec<u8>> {
        if self.protect {
            protect_sync(&self.data)
        } else {
            unprotect_sync(&self.data)
        }
    }

    fn resolve(&mut self, _env: Env, output: Vec<u8>) -> Result<Buffer> {
        Ok(output.into())
    }
}

#[cfg(test)]
mod tests {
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
        assert!(unprotect_sync(&tampered).is_err());
        assert!(unprotect_sync(b"").is_err());
    }
}
