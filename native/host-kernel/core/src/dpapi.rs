//! Current-user Windows DPAPI protection via `windows-sys` (`crypt32.dll`),
//! wire-compatible with .NET `ProtectedData::Protect/Unprotect` (`CurrentUser`,
//! no optional entropy, `CRYPTPROTECT_UI_FORBIDDEN`).

use std::error::Error;
use std::ffi::c_void;
use std::fmt;
use std::ptr::{from_mut, null, null_mut};
use std::sync::atomic::{Ordering, compiler_fence};

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_PROMPTSTRUCT, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    CryptUnprotectData,
};

/// Headroom above `MAX_DPAPI_PLAINTEXT_BYTES` for DPAPI envelope metadata.
pub const DPAPI_ENVELOPE_OVERHEAD_BYTES: usize = 64 * 1024;
/// Maximum plaintext size accepted by [`protect`] and returned by [`unprotect`].
pub const MAX_DPAPI_PLAINTEXT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum ciphertext size produced by [`protect`] and accepted by [`unprotect`].
pub const MAX_DPAPI_CIPHERTEXT_BYTES: usize =
    MAX_DPAPI_PLAINTEXT_BYTES + DPAPI_ENVELOPE_OVERHEAD_BYTES;

/// Bounded error categories returned by Windows DPAPI operations without exposing secrets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DpapiError {
    InputEmpty,
    InputTooLarge,
    OutputEmpty,
    OutputTooLarge,
    ProtectFailed,
    UnprotectFailed,
}

impl DpapiError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::InputEmpty => "DPAPI input is empty",
            Self::InputTooLarge => "DPAPI input too large",
            Self::OutputEmpty => "DPAPI protect returned empty output",
            Self::OutputTooLarge => "DPAPI output too large",
            Self::ProtectFailed => "DPAPI protect failed",
            Self::UnprotectFailed => "DPAPI unprotect failed",
        }
    }
}

impl fmt::Display for DpapiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl Error for DpapiError {}

/// Scrubs sensitive bytes with volatile writes to resist dead-store elimination.
pub fn zero_bytes(buf: &mut [u8]) {
    for byte in buf {
        // SAFETY: `byte` is a valid mutable reference to an initialized `u8`.
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Owns a `CRYPT_INTEGER_BLOB` allocated by DPAPI, scrubbing and freeing it on drop.
struct LocalBlobGuard {
    blob: CRYPT_INTEGER_BLOB,
}

impl LocalBlobGuard {
    fn new(blob: CRYPT_INTEGER_BLOB) -> Self {
        Self { blob }
    }

    fn len(&self) -> usize {
        self.blob.cbData as usize
    }

    fn is_malformed(&self) -> bool {
        self.blob.cbData > 0 && self.blob.pbData.is_null()
    }

    fn as_slice(&self) -> &[u8] {
        if self.blob.cbData == 0 || self.blob.pbData.is_null() {
            &[]
        } else {
            // SAFETY: DPAPI allocated `cbData` readable bytes at `pbData` and this guard
            // owns the allocation until `Drop`.
            unsafe { std::slice::from_raw_parts(self.blob.pbData, self.blob.cbData as usize) }
        }
    }
}

impl Drop for LocalBlobGuard {
    fn drop(&mut self) {
        if !self.blob.pbData.is_null() {
            if self.blob.cbData > 0 {
                // SAFETY: `pbData` points to `cbData` writable bytes owned by this guard.
                let bytes = unsafe {
                    std::slice::from_raw_parts_mut(self.blob.pbData, self.blob.cbData as usize)
                };
                zero_bytes(bytes);
            }
            // SAFETY: `pbData` was allocated by `CryptProtectData`/`CryptUnprotectData`
            // and must be released with `LocalFree`.
            unsafe {
                LocalFree(self.blob.pbData.cast());
            }
            self.blob.pbData = null_mut();
            self.blob.cbData = 0;
        }
    }
}

/// Encrypts `input` for the current Windows user using the default size bounds.
pub fn protect(input: &[u8]) -> Result<Vec<u8>, DpapiError> {
    protect_bounded(input, MAX_DPAPI_PLAINTEXT_BYTES, MAX_DPAPI_CIPHERTEXT_BYTES)
}

/// Decrypts `input` previously sealed for the current Windows user using the default size bounds.
pub fn unprotect(input: &[u8]) -> Result<Vec<u8>, DpapiError> {
    unprotect_bounded(input, MAX_DPAPI_CIPHERTEXT_BYTES, MAX_DPAPI_PLAINTEXT_BYTES)
}

/// Encrypts `input` for the current Windows user while enforcing explicit input and output bounds.
pub fn protect_bounded(
    input: &[u8],
    max_plaintext: usize,
    max_ciphertext: usize,
) -> Result<Vec<u8>, DpapiError> {
    if input.len() > max_plaintext {
        return Err(DpapiError::InputTooLarge);
    }
    let len = u32::try_from(input.len()).map_err(|_| DpapiError::InputTooLarge)?;
    let mut empty = 0u8;
    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: if len == 0 {
            &mut empty
        } else {
            input.as_ptr().cast_mut()
        },
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: `in_blob` references valid memory for `len` bytes and `out_blob` is stack-allocated.
    // DPAPI does not mutate `in_blob` or its backing bytes.
    let ok = unsafe {
        CryptProtectData(
            from_mut(&mut in_blob),
            null(),
            null_mut::<CRYPT_INTEGER_BLOB>(),
            null_mut::<c_void>(),
            null_mut::<CRYPTPROTECT_PROMPTSTRUCT>(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(DpapiError::ProtectFailed);
    }
    let out_guard = LocalBlobGuard::new(out_blob);
    if out_guard.is_malformed() {
        return Err(DpapiError::ProtectFailed);
    }
    if out_guard.len() == 0 {
        return Err(DpapiError::OutputEmpty);
    }
    if out_guard.len() > max_ciphertext {
        return Err(DpapiError::OutputTooLarge);
    }
    Ok(out_guard.as_slice().to_vec())
}

/// Decrypts `input` for the current Windows user while enforcing explicit input and output bounds.
pub fn unprotect_bounded(
    input: &[u8],
    max_ciphertext: usize,
    max_plaintext: usize,
) -> Result<Vec<u8>, DpapiError> {
    if input.is_empty() {
        return Err(DpapiError::InputEmpty);
    }
    if input.len() > max_ciphertext {
        return Err(DpapiError::InputTooLarge);
    }
    let len = u32::try_from(input.len()).map_err(|_| DpapiError::InputTooLarge)?;
    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: `in_blob` references valid memory for `len` bytes and `out_blob` is stack-allocated.
    // DPAPI does not mutate `in_blob` or its backing bytes.
    let ok = unsafe {
        CryptUnprotectData(
            from_mut(&mut in_blob),
            null_mut(),
            null_mut::<CRYPT_INTEGER_BLOB>(),
            null_mut::<c_void>(),
            null_mut::<CRYPTPROTECT_PROMPTSTRUCT>(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(DpapiError::UnprotectFailed);
    }
    let out_guard = LocalBlobGuard::new(out_blob);
    if out_guard.is_malformed() {
        return Err(DpapiError::UnprotectFailed);
    }
    if out_guard.len() > max_plaintext {
        return Err(DpapiError::OutputTooLarge);
    }
    Ok(out_guard.as_slice().to_vec())
}

#[cfg(test)]
mod tests {
    use super::{
        DPAPI_ENVELOPE_OVERHEAD_BYTES, DpapiError, MAX_DPAPI_CIPHERTEXT_BYTES,
        MAX_DPAPI_PLAINTEXT_BYTES, protect, protect_bounded, unprotect, unprotect_bounded,
        zero_bytes,
    };

    #[test]
    fn round_trips_synthetic_bytes_and_empty_input() {
        let plain = b"synthetic\0binary\xffpayload:http://user:pass@example.invalid:9191";
        let sealed_a = protect(plain).expect("protect synthetic payload");
        let sealed_b = protect(plain).expect("protect synthetic payload second time");
        assert_ne!(sealed_a.as_slice(), plain);
        assert_ne!(sealed_a, sealed_b);
        assert!(sealed_a.len() <= MAX_DPAPI_CIPHERTEXT_BYTES);

        let mut opened = unprotect(&sealed_a).expect("unprotect synthetic payload");
        assert_eq!(opened.as_slice(), plain);
        zero_bytes(&mut opened);
        assert!(opened.iter().all(|&b| b == 0));

        let empty_sealed = protect(b"").expect("protect empty");
        assert!(!empty_sealed.is_empty());
        assert_eq!(unprotect(&empty_sealed).expect("unprotect empty"), b"");
    }

    #[test]
    fn rejects_empty_tampered_truncated_and_garbage_ciphertext() {
        assert_eq!(unprotect(b""), Err(DpapiError::InputEmpty));
        assert_eq!(
            unprotect(b"not-a-dpapi-envelope"),
            Err(DpapiError::UnprotectFailed)
        );

        let sealed = protect(b"synthetic-integrity-check").expect("protect");

        let mut tail_tampered = sealed.clone();
        *tail_tampered.last_mut().expect("non-empty") ^= 0xff;
        assert_eq!(unprotect(&tail_tampered), Err(DpapiError::UnprotectFailed));

        let mut head_tampered = sealed.clone();
        head_tampered[0] ^= 0xff;
        assert_eq!(unprotect(&head_tampered), Err(DpapiError::UnprotectFailed));

        let truncated = &sealed[..sealed.len() / 2];
        assert_eq!(unprotect(truncated), Err(DpapiError::UnprotectFailed));
    }

    #[test]
    fn enforces_input_and_output_bounds_without_leaking_buffers() {
        assert_eq!(
            MAX_DPAPI_CIPHERTEXT_BYTES,
            MAX_DPAPI_PLAINTEXT_BYTES + DPAPI_ENVELOPE_OVERHEAD_BYTES
        );

        let over_plain = vec![0x41u8; MAX_DPAPI_PLAINTEXT_BYTES + 1];
        assert_eq!(protect(&over_plain), Err(DpapiError::InputTooLarge));

        let over_cipher = vec![0x42u8; MAX_DPAPI_CIPHERTEXT_BYTES + 1];
        assert_eq!(unprotect(&over_cipher), Err(DpapiError::InputTooLarge));

        let plain = b"synthetic-bounded-secret-payload";
        assert_eq!(
            protect_bounded(plain, 8, MAX_DPAPI_CIPHERTEXT_BYTES),
            Err(DpapiError::InputTooLarge)
        );
        assert_eq!(
            protect_bounded(plain, MAX_DPAPI_PLAINTEXT_BYTES, 4),
            Err(DpapiError::OutputTooLarge)
        );

        let sealed = protect(plain).expect("protect synthetic bounded payload");
        assert_eq!(
            unprotect_bounded(&sealed, sealed.len() - 1, MAX_DPAPI_PLAINTEXT_BYTES),
            Err(DpapiError::InputTooLarge)
        );
        assert_eq!(
            unprotect_bounded(&sealed, MAX_DPAPI_CIPHERTEXT_BYTES, plain.len() - 1),
            Err(DpapiError::OutputTooLarge)
        );
        assert_eq!(
            unprotect_bounded(&sealed, sealed.len(), plain.len()),
            Ok(plain.to_vec())
        );
    }

    #[test]
    fn zero_bytes_and_error_messages_behave_as_expected() {
        let mut empty = [];
        zero_bytes(&mut empty);

        let mut buf = [0x11u8, 0x22, 0x33, 0x44];
        zero_bytes(&mut buf);
        assert_eq!(buf, [0, 0, 0, 0]);

        for err in [
            DpapiError::InputEmpty,
            DpapiError::InputTooLarge,
            DpapiError::OutputEmpty,
            DpapiError::OutputTooLarge,
            DpapiError::ProtectFailed,
            DpapiError::UnprotectFailed,
        ] {
            assert_eq!(err.to_string(), err.message());
            assert!(!err.message().is_empty());
        }
    }
}
