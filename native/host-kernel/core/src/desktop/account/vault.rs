//! System credential vault primitives for the local desktop account and sync services.
//!
//! Mirrors `native/desktop/preview/live-identity-cipher.ts`,
//! `native/desktop/preview/live-sync-preferences.ts`, `src/host-services/account/store.ts`,
//! and `native/host-kernel/core/src/dpapi.rs`.
//!
//! Security invariants:
//! - On Windows, encrypts/decrypts with current-user DPAPI (`CryptProtectData` /
//!   `CryptUnprotectData`, `CRYPTPROTECT_UI_FORBIDDEN`, wire-compatible with .NET `ProtectedData`).
//! - On platforms without OS encryption, NEVER writes plaintext sync grants or sync keys;
//!   `available()` returns `false` and `plain_text()` returns `true`.
//! - Plaintext buffers are scrubbed with volatile zero writes before release.
//! - Decrypted master keys and refresh tokens are never logged or returned in wire snapshots.

use std::io;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::store::{
    MAX_STORED_TOKEN_CHARS, OPERATION_RESTRICTED, REQUEST_FAILED, StoredAccount, check_store_file,
    is_permission_error, json_i64_opt, read_checked_file, sha256_hex, utf16_len, write_file_atomic,
};

const GRANT_VERSION: i64 = 1;
const KEY_FILE_VERSION: i64 = 1;
const SYNC_MASTER_KEY_BYTES: usize = 32;
const MAX_GRANT_FILE_BYTES: u64 = 32 * 1024;
const MAX_GRANT_SEALED_CHARS: usize = 16_384;
const MAX_KEY_FILE_BYTES: u64 = 16 * 1024;
const MAX_KEY_FILE_CHARS: usize = 4096;

/// Volatile zeroing of sensitive byte slices to resist dead-store elimination.
pub fn zero_bytes(buf: &mut [u8]) {
    #[cfg(windows)]
    {
        crate::dpapi::zero_bytes(buf);
    }
    #[cfg(not(windows))]
    {
        for b in buf.iter_mut() {
            // SAFETY: Volatile write to a valid mutable byte reference.
            unsafe {
                std::ptr::write_volatile(b, 0);
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

/// Scrubs a `String`'s UTF-8 backing buffer with NUL bytes and clears it.
pub fn zero_string(s: &mut String) {
    // SAFETY: All-zero bytes are valid UTF-8 (ASCII NUL).
    unsafe {
        zero_bytes(s.as_bytes_mut());
    }
    s.clear();
}

/// Owned sensitive byte buffer that scrubs itself on drop and omits contents from `Debug`.
pub struct SecretBytes {
    inner: Vec<u8>,
}

impl SecretBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { inner: bytes }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.inner
    }

    pub fn as_str(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.inner)
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        zero_bytes(&mut self.inner);
    }
}

impl std::fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretBytes")
            .field("len", &self.inner.len())
            .finish()
    }
}

/// Abstract system credential encryption cipher matching `IdentityCipher` in TypeScript.
pub trait CredentialCipher: Sync {
    /// Returns `true` when platform-backed encryption is available without falling back to clear text.
    fn available(&self) -> bool;

    /// Returns `true` when this cipher does not provide OS-backed encryption.
    fn plain_text(&self) -> bool {
        !self.available()
    }

    /// Encrypts `plaintext` for the current local OS user.
    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str>;

    /// Decrypts `ciphertext` previously sealed by this cipher.
    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str>;
}

/// Default OS credential cipher matching `native/desktop/preview/live-identity-cipher.ts`.
pub struct SystemCredentialCipher;

impl CredentialCipher for SystemCredentialCipher {
    fn available(&self) -> bool {
        cfg!(windows)
    }

    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        #[cfg(windows)]
        {
            crate::dpapi::protect(plaintext).map_err(|_| REQUEST_FAILED)
        }
        #[cfg(not(windows))]
        {
            let _ = plaintext;
            Err(OPERATION_RESTRICTED)
        }
    }

    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
        #[cfg(windows)]
        {
            crate::dpapi::unprotect(ciphertext).map_err(|_| REQUEST_FAILED)
        }
        #[cfg(not(windows))]
        {
            let _ = ciphertext;
            Err(OPERATION_RESTRICTED)
        }
    }
}

/// Sealed account refresh token representation matching `src/host-services/account/store.ts`.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedAccountToken {
    pub token: String,
    pub encrypted: bool,
    pub plain_text: bool,
}

impl std::fmt::Debug for SealedAccountToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedAccountToken")
            .field("encrypted", &self.encrypted)
            .field("plain_text", &self.plain_text)
            .finish()
    }
}

/// Seals a refresh token for `remote/account.json` using the platform cipher when available,
/// matching `sealToken()` in `src/host-services/account/store.ts`.
pub fn seal_account_token(
    token: &str,
    cipher: &dyn CredentialCipher,
) -> Result<SealedAccountToken, &'static str> {
    if token.is_empty() || utf16_len(token) > MAX_STORED_TOKEN_CHARS {
        return Err(REQUEST_FAILED);
    }
    if cipher.available() {
        let encrypted_bytes = cipher.encrypt(token.as_bytes())?;
        let encoded = STANDARD.encode(encrypted_bytes);
        if utf16_len(&encoded) > MAX_STORED_TOKEN_CHARS {
            return Err(REQUEST_FAILED);
        }
        Ok(SealedAccountToken {
            token: encoded,
            encrypted: true,
            plain_text: cipher.plain_text(),
        })
    } else {
        Ok(SealedAccountToken {
            token: token.to_owned(),
            encrypted: false,
            plain_text: true,
        })
    }
}

/// Opens a stored refresh token from `remote/account.json`, matching `openToken()` in
/// `src/host-services/account/store.ts`. Returned bytes scrub themselves on drop.
pub fn open_account_token(
    stored: &StoredAccount,
    cipher: &dyn CredentialCipher,
) -> Result<SecretBytes, &'static str> {
    if !stored.encrypted {
        return Ok(SecretBytes::new(stored.token.as_bytes().to_vec()));
    }
    if !cipher.available() {
        return Err(OPERATION_RESTRICTED);
    }
    let ciphertext = STANDARD
        .decode(stored.token.as_bytes())
        .map_err(|_| REQUEST_FAILED)?;
    let plain = cipher.decrypt(&ciphertext)?;
    Ok(SecretBytes::new(plain))
}

/// Error category when reading a sealed local grant (`desktop-preferences.json` or `backend-*.json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrantReadError {
    Permissions,
    Restricted,
    Storage,
}

/// Reads and verifies a sealed local grant file matching `readLocalGrant()` in
/// `native/desktop/preview/live-sync-preferences.ts`.
///
/// Format on disk: `{"sealed": "<base64>"}`.
/// Decrypted payload: `{"version": 1, "accountId": "<binding>", "preferences": <Value>}`.
pub fn read_local_grant(
    file: &Path,
    cipher: &dyn CredentialCipher,
    expected_binding: &str,
) -> Result<Option<Value>, &'static str> {
    match read_local_grant_detailed(file, cipher, expected_binding) {
        Ok(val) => Ok(val),
        Err(GrantReadError::Restricted) => Err(OPERATION_RESTRICTED),
        Err(GrantReadError::Permissions | GrantReadError::Storage) => Err(REQUEST_FAILED),
    }
}

pub(crate) fn read_local_grant_detailed(
    file: &Path,
    cipher: &dyn CredentialCipher,
    expected_binding: &str,
) -> Result<Option<Value>, GrantReadError> {
    let bytes = match read_checked_file(file, MAX_GRANT_FILE_BYTES) {
        Ok(None) => return Ok(None),
        Ok(Some(bytes)) => bytes,
        Err(err) => return Err(classify_io_grant_error(&err)),
    };
    if !cipher.available() || cipher.plain_text() {
        return Err(GrantReadError::Storage);
    }
    let text = String::from_utf8(bytes).map_err(|_| GrantReadError::Storage)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let raw: Value = serde_json::from_str(trimmed).map_err(|_| GrantReadError::Storage)?;
    let obj = raw.as_object().ok_or(GrantReadError::Storage)?;
    let sealed = obj
        .get("sealed")
        .and_then(Value::as_str)
        .ok_or(GrantReadError::Storage)?;
    if sealed.is_empty() || sealed.len() > MAX_GRANT_SEALED_CHARS {
        return Err(GrantReadError::Storage);
    }
    let ciphertext = STANDARD
        .decode(sealed.as_bytes())
        .map_err(|_| GrantReadError::Storage)?;
    let mut plain = cipher
        .decrypt(&ciphertext)
        .map_err(|_| GrantReadError::Storage)?;
    let parsed_res = std::str::from_utf8(&plain)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    zero_bytes(&mut plain);

    let parsed = parsed_res.ok_or(GrantReadError::Storage)?;
    let parsed_obj = parsed.as_object().ok_or(GrantReadError::Storage)?;
    if json_i64_opt(parsed_obj.get("version")) != Some(GRANT_VERSION) {
        return Err(GrantReadError::Storage);
    }
    if parsed_obj.get("accountId").and_then(Value::as_str) != Some(expected_binding) {
        return Err(GrantReadError::Storage);
    }
    let preferences = parsed_obj
        .get("preferences")
        .cloned()
        .ok_or(GrantReadError::Storage)?;
    Ok(Some(preferences))
}

fn classify_io_grant_error(err: &io::Error) -> GrantReadError {
    if err.kind() == io::ErrorKind::InvalidInput {
        GrantReadError::Restricted
    } else if is_permission_error(err) {
        GrantReadError::Permissions
    } else {
        GrantReadError::Storage
    }
}

/// Seals and atomically writes a local grant file matching `saveLocalGrant()` in
/// `native/desktop/preview/live-sync-preferences.ts`.
///
/// Refuses plaintext/unavailable ciphers (`Err("operation_restricted")`) and never falls
/// back to plaintext writes.
pub fn save_local_grant(
    file: &Path,
    cipher: &dyn CredentialCipher,
    binding: &str,
    preferences: &Value,
) -> Result<(), &'static str> {
    if !cipher.available() || cipher.plain_text() {
        return Err(OPERATION_RESTRICTED);
    }
    check_store_file(file)?;
    let payload = json!({
        "version": GRANT_VERSION,
        "accountId": binding,
        "preferences": preferences,
    });
    let mut plain_json = serde_json::to_string(&payload).map_err(|_| REQUEST_FAILED)?;
    let sealed_res = cipher.encrypt(plain_json.as_bytes());
    zero_string(&mut plain_json);
    let sealed = sealed_res?;
    if cipher.plain_text() || sealed.is_empty() {
        return Err(OPERATION_RESTRICTED);
    }
    let encoded = STANDARD.encode(&sealed);
    if encoded.len() > MAX_GRANT_SEALED_CHARS {
        return Err(REQUEST_FAILED);
    }
    check_store_file(file)?;
    let doc = serde_json::to_string(&json!({ "sealed": encoded })).map_err(|_| REQUEST_FAILED)?;
    write_file_atomic(file, doc.as_bytes())
}

/// Read-only inspection outcome for `<profile>/sync/sync-key-<hash>.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncKeyInspection {
    Missing,
    Present,
    CipherUnavailable,
    Corrupt(&'static str),
}

/// Computes `keyHash(accountId)` matching `native/desktop/preview/live-config-sync.ts`.
pub(crate) fn sync_key_hash(account_id: &str) -> String {
    sha256_hex(account_id.as_bytes())[..16].to_owned()
}

/// Computes `accountDirHash(accountId)` matching `native/desktop/preview/live-config-sync.ts`.
pub(crate) fn sync_account_dir_hash(account_id: &str) -> String {
    sha256_hex(account_id.as_bytes())[..32].to_owned()
}

/// Inspects `<profile>/sync/sync-key-<keyHash>.json` read-only, verifying schema and decryptability
/// to a canonical 32-byte base64 master key, then immediately zeroing the decrypted key material.
pub(crate) fn inspect_sync_key_readonly(
    profile: &Path,
    account_id: &str,
    cipher: &dyn CredentialCipher,
) -> SyncKeyInspection {
    let key_file = profile
        .join("sync")
        .join(format!("sync-key-{}.json", sync_key_hash(account_id)));
    let bytes = match read_checked_file(&key_file, MAX_KEY_FILE_BYTES) {
        Ok(None) => return SyncKeyInspection::Missing,
        Ok(Some(bytes)) => bytes,
        Err(err) => {
            return if is_permission_error(&err) {
                SyncKeyInspection::Corrupt("permissions")
            } else {
                SyncKeyInspection::Corrupt("storage")
            };
        }
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return SyncKeyInspection::Corrupt("storage");
    };
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let Ok(raw) = serde_json::from_str::<Value>(trimmed) else {
        return SyncKeyInspection::Corrupt("storage");
    };
    let Some(master_key_b64) = parse_encrypted_stored_key(&raw) else {
        return SyncKeyInspection::Corrupt("storage");
    };
    if !cipher.available() || cipher.plain_text() {
        return SyncKeyInspection::CipherUnavailable;
    }
    let Ok(ciphertext) = STANDARD.decode(master_key_b64.as_bytes()) else {
        return SyncKeyInspection::Corrupt("storage");
    };
    let Ok(mut decrypted) = cipher.decrypt(&ciphertext) else {
        return SyncKeyInspection::Corrupt("key");
    };
    let valid = match std::str::from_utf8(&decrypted) {
        Ok(b64_key) => is_canonical_master_key_b64(b64_key),
        Err(_) => false,
    };
    zero_bytes(&mut decrypted);
    if valid {
        SyncKeyInspection::Present
    } else {
        SyncKeyInspection::Corrupt("key")
    }
}

fn parse_encrypted_stored_key(raw: &Value) -> Option<&str> {
    let obj = raw.as_object()?;
    if json_i64_opt(obj.get("version")) != Some(KEY_FILE_VERSION) {
        return None;
    }
    if obj.get("encrypted").and_then(Value::as_bool) != Some(true)
        || obj.get("plainText").and_then(Value::as_bool) != Some(false)
    {
        return None;
    }
    let master_key = obj.get("masterKey")?.as_str()?;
    if master_key.is_empty()
        || master_key.len() > MAX_KEY_FILE_CHARS
        || !master_key.len().is_multiple_of(4)
        || !is_base64_chars(master_key)
    {
        return None;
    }
    Some(master_key)
}

fn is_base64_chars(text: &str) -> bool {
    let bytes = text.as_bytes();
    let pad_start = bytes.iter().position(|&b| b == b'=').unwrap_or(bytes.len());
    let pad_len = bytes.len() - pad_start;
    if pad_len > 2 {
        return false;
    }
    bytes[..pad_start]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/')
        && bytes[pad_start..].iter().all(|&b| b == b'=')
}

fn is_canonical_master_key_b64(text: &str) -> bool {
    let Ok(mut raw) = STANDARD.decode(text.as_bytes()) else {
        return false;
    };
    let ok = if raw.len() == SYNC_MASTER_KEY_BYTES {
        let mut reencoded = STANDARD.encode(&raw);
        let matches = reencoded == text;
        zero_string(&mut reencoded);
        matches
    } else {
        false
    };
    zero_bytes(&mut raw);
    ok
}

#[cfg(test)]
mod tests {
    use super::{CredentialCipher, SystemCredentialCipher, zero_bytes, zero_string};

    #[test]
    fn zero_helpers_scrub_synthetic_buffers() {
        let mut bytes = b"synthetic-vault-secret".to_vec();
        zero_bytes(&mut bytes);
        assert!(bytes.iter().all(|&b| b == 0));

        let mut text = String::from("synthetic-vault-token");
        zero_string(&mut text);
        assert!(text.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn system_credential_cipher_delegates_to_core_dpapi() {
        use crate::dpapi::{MAX_DPAPI_CIPHERTEXT_BYTES, MAX_DPAPI_PLAINTEXT_BYTES};

        let cipher = SystemCredentialCipher;
        assert!(cipher.available());
        assert!(!cipher.plain_text());

        let sample = b"synthetic-account-vault-dpapi-payload";
        let sealed = cipher.encrypt(sample).expect("encrypt");
        assert_ne!(sealed.as_slice(), sample);
        let opened = cipher.decrypt(&sealed).expect("decrypt");
        assert_eq!(opened.as_slice(), sample);

        let empty_sealed = cipher.encrypt(b"").expect("encrypt empty");
        assert_eq!(cipher.decrypt(&empty_sealed).expect("decrypt empty"), b"");

        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 0xff;
        assert_eq!(cipher.decrypt(&tampered), Err("request_failed"));
        assert_eq!(cipher.decrypt(b""), Err("request_failed"));
        assert_eq!(
            cipher.encrypt(&vec![0x41u8; MAX_DPAPI_PLAINTEXT_BYTES + 1]),
            Err("request_failed")
        );
        assert_eq!(
            cipher.decrypt(&vec![0x42u8; MAX_DPAPI_CIPHERTEXT_BYTES + 1]),
            Err("request_failed")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn system_credential_cipher_rejects_without_plaintext_fallback() {
        let cipher = SystemCredentialCipher;
        assert!(!cipher.available());
        assert!(cipher.plain_text());
        assert_eq!(cipher.encrypt(b"synthetic"), Err("operation_restricted"));
        assert_eq!(cipher.decrypt(b"synthetic"), Err("operation_restricted"));
    }
}
