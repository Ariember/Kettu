//! Safe system credential storage for `<profile>/ssh-secrets.json`.
//!
//! Mirrors `src/host-services/ssh-secrets.ts`, `native/desktop/preview/live-identity-cipher.ts`,
//! and `native/host-kernel/core/src/dpapi.rs`.
//!
//! Security invariants:
//! - On Windows, encrypts/decrypts with current-user DPAPI (`CryptProtectData` /
//!   `CryptUnprotectData`, `CRYPTPROTECT_UI_FORBIDDEN`, wire-compatible with .NET `ProtectedData`).
//! - On platforms without OS encryption, NEVER falls back to plaintext writes and returns
//!   `Err("operation_restricted")` for secret-bearing writes.
//! - Zeroes plaintext buffers in memory before releasing them.
//! - Never returns secrets in errors, logs, or wire replies.
//! - Never overwrites or quarantines unreadable, corrupt, undecryptable, or newer-version files.

use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use super::vault::{
    MAX_SECRETS_FILE_BYTES, UNSUPPORTED_VERSION, check_all_store_paths, json_i64_opt,
    read_checked_file, write_file_atomic,
};

const VERSION: i64 = 1;
const MAX_KEY_BYTES: usize = 64 * 1024;
const MAX_PASS_BYTES: usize = 4096;
const MAX_SEALED_CHARS: usize = 32 * 1024 * 1024;
const MAX_ID_CHARS: usize = 128;

const OPERATION_RESTRICTED: &str = "operation_restricted";
const REQUEST_FAILED: &str = "request_failed";
const INVALID_REQUEST: &str = "invalid_request";

pub(crate) fn zero_string(s: &mut String) {
    // SAFETY: Writing ASCII NUL bytes keeps the UTF-8 buffer valid.
    unsafe {
        zero_bytes(s.as_bytes_mut());
    }
    s.clear();
}

pub(crate) fn zero_bytes(buf: &mut [u8]) {
    #[cfg(windows)]
    {
        crate::dpapi::zero_bytes(buf);
    }
    #[cfg(not(windows))]
    {
        for b in buf.iter_mut() {
            // SAFETY: Volatile write prevents dead-store elimination of secret scrubbing.
            unsafe {
                std::ptr::write_volatile(b, 0);
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

/// Secret material for one SSH credential, zeroed on drop.
#[derive(Clone, Default)]
pub(crate) struct SshCredentialSecret {
    pub(crate) private_key: Option<String>,
    pub(crate) passphrase: Option<String>,
    pub(crate) password: Option<String>,
}

impl SshCredentialSecret {
    pub(crate) fn is_empty(&self) -> bool {
        self.private_key.as_deref().is_none_or(str::is_empty)
            && self.passphrase.as_deref().is_none_or(str::is_empty)
            && self.password.as_deref().is_none_or(str::is_empty)
    }
}

impl Drop for SshCredentialSecret {
    fn drop(&mut self) {
        if let Some(ref mut v) = self.private_key {
            zero_string(v);
        }
        if let Some(ref mut v) = self.passphrase {
            zero_string(v);
        }
        if let Some(ref mut v) = self.password {
            zero_string(v);
        }
    }
}

impl std::fmt::Debug for SshCredentialSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshCredentialSecret")
            .field("has_private_key", &self.private_key.is_some())
            .field("has_passphrase", &self.passphrase.is_some())
            .field("has_password", &self.password.is_some())
            .finish()
    }
}

/// Abstract system encryption cipher so production uses Windows DPAPI and tests can inject
/// deterministic ciphers without touching OS keychains or leaking plaintext.
pub(crate) trait SecretCipher: Sync {
    fn can_encrypt(&self) -> bool;
    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str>;
    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str>;
}

/// Default OS cipher matching `native/desktop/preview/live-identity-cipher.ts`.
pub(crate) struct SystemCipher;

impl SecretCipher for SystemCipher {
    fn can_encrypt(&self) -> bool {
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

/// Loaded in-memory view of `<profile>/ssh-secrets.json`.
pub(crate) struct SshSecretsStore {
    secrets: BTreeMap<String, SshCredentialSecret>,
    plain_text: bool,
    can_encrypt: bool,
}

impl SshSecretsStore {
    /// Loads and validates `<profile>/ssh-secrets.json` without ever overwriting or quarantining
    /// damaged or undecryptable files.
    pub(crate) fn load(profile: &Path, cipher: &dyn SecretCipher) -> Result<Self, &'static str> {
        let can_encrypt = cipher.can_encrypt();
        let path = profile.join("ssh-secrets.json");
        let Some(bytes) = read_checked_file(&path, MAX_SECRETS_FILE_BYTES)? else {
            return Ok(Self {
                secrets: BTreeMap::new(),
                plain_text: !can_encrypt,
                can_encrypt,
            });
        };
        let mut text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(err) => {
                let mut raw_bytes = err.into_bytes();
                zero_bytes(&mut raw_bytes);
                return Err(REQUEST_FAILED);
            }
        };
        let parse_result = {
            let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
            serde_json::from_str::<Value>(trimmed).map_err(|_| REQUEST_FAILED)
        };
        zero_string(&mut text);
        let mut raw = parse_result?;
        let outcome = (|| {
            let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
            match json_i64_opt(obj.get("version")) {
                Some(VERSION) => {}
                Some(v) if v > VERSION => return Err(UNSUPPORTED_VERSION),
                _ => return Err(REQUEST_FAILED),
            }
            let encrypted = obj
                .get("encrypted")
                .and_then(Value::as_bool)
                .ok_or(REQUEST_FAILED)?;
            let plain_text_flag = obj
                .get("plainText")
                .and_then(Value::as_bool)
                .ok_or(REQUEST_FAILED)?;
            let payload = obj.get("payload").ok_or(REQUEST_FAILED)?;

            if encrypted {
                if !can_encrypt {
                    return Err(OPERATION_RESTRICTED);
                }
                let sealed = payload.as_str().ok_or(REQUEST_FAILED)?;
                if sealed.len() > MAX_SEALED_CHARS {
                    return Err(REQUEST_FAILED);
                }
                let ciphertext = STANDARD
                    .decode(sealed.as_bytes())
                    .map_err(|_| REQUEST_FAILED)?;
                let mut decrypted = cipher.decrypt(&ciphertext)?;
                let decoded_res = parse_secrets_json_bytes(&decrypted);
                zero_bytes(&mut decrypted);
                let secrets = decoded_res?;
                Ok(Self {
                    secrets,
                    plain_text: plain_text_flag,
                    can_encrypt,
                })
            } else {
                let secrets = sanitize_secrets_map(payload).ok_or(REQUEST_FAILED)?;
                Ok(Self {
                    secrets,
                    plain_text: true,
                    can_encrypt,
                })
            }
        })();
        zero_json_strings(&mut raw);
        outcome
    }

    pub(crate) fn can_encrypt(&self) -> bool {
        self.can_encrypt
    }

    pub(crate) fn is_plain_text(&self) -> bool {
        self.plain_text
    }

    pub(crate) fn has(&self, id: &str) -> bool {
        self.secrets.contains_key(id)
    }

    pub(crate) fn get(&self, id: &str) -> Option<&SshCredentialSecret> {
        self.secrets.get(id)
    }

    /// Sets or clears a credential's secret and persists `<profile>/ssh-secrets.json` atomically
    /// with OS encryption. Never writes plaintext secrets.
    pub(crate) fn set(
        &mut self,
        profile: &Path,
        cipher: &dyn SecretCipher,
        id: &str,
        secret: SshCredentialSecret,
    ) -> Result<(), &'static str> {
        if !self.can_encrypt || !cipher.can_encrypt() {
            return Err(OPERATION_RESTRICTED);
        }
        if let Some(ref key) = secret.private_key
            && key.len() > MAX_KEY_BYTES
        {
            return Err(INVALID_REQUEST);
        }
        if let Some(ref pass) = secret.passphrase
            && pass.len() > MAX_PASS_BYTES
        {
            return Err(INVALID_REQUEST);
        }
        if let Some(ref pw) = secret.password
            && pw.len() > MAX_PASS_BYTES
        {
            return Err(INVALID_REQUEST);
        }

        let clean = SshCredentialSecret {
            private_key: secret.private_key.clone().filter(|s| !s.is_empty()),
            passphrase: secret.passphrase.clone().filter(|s| !s.is_empty()),
            password: secret.password.clone().filter(|s| !s.is_empty()),
        };

        let prev = self.secrets.get(id).cloned();
        if clean.is_empty() {
            self.secrets.remove(id);
        } else {
            self.secrets.insert(id.to_owned(), clean);
        }

        if let Err(err) = self.persist(profile, cipher) {
            match prev {
                Some(old) => {
                    self.secrets.insert(id.to_owned(), old);
                }
                None => {
                    self.secrets.remove(id);
                }
            }
            return Err(err);
        }
        Ok(())
    }

    /// Removes one credential's secret (if present) and persists `<profile>/ssh-secrets.json`.
    pub(crate) fn delete(
        &mut self,
        profile: &Path,
        cipher: &dyn SecretCipher,
        id: &str,
    ) -> Result<(), &'static str> {
        let Some(prev) = self.secrets.remove(id) else {
            return Ok(());
        };
        if !self.can_encrypt || !cipher.can_encrypt() {
            self.secrets.insert(id.to_owned(), prev);
            return Err(OPERATION_RESTRICTED);
        }
        if let Err(err) = self.persist(profile, cipher) {
            self.secrets.insert(id.to_owned(), prev);
            return Err(err);
        }
        Ok(())
    }

    /// Removes multiple credential secrets in a single atomic persistence pass.
    pub(crate) fn delete_many(
        &mut self,
        profile: &Path,
        cipher: &dyn SecretCipher,
        ids: &[String],
    ) -> Result<(), &'static str> {
        let mut removed = Vec::new();
        for id in ids {
            if let Some(prev) = self.secrets.remove(id) {
                removed.push((id.clone(), prev));
            }
        }
        if removed.is_empty() {
            return Ok(());
        }
        if !self.can_encrypt || !cipher.can_encrypt() {
            for (id, prev) in removed {
                self.secrets.insert(id, prev);
            }
            return Err(OPERATION_RESTRICTED);
        }
        if let Err(err) = self.persist(profile, cipher) {
            for (id, prev) in removed {
                self.secrets.insert(id, prev);
            }
            return Err(err);
        }
        Ok(())
    }

    fn persist(&mut self, profile: &Path, cipher: &dyn SecretCipher) -> Result<(), &'static str> {
        if !cipher.can_encrypt() {
            return Err(OPERATION_RESTRICTED);
        }
        check_all_store_paths(profile)?;

        let mut payload_map = Map::new();
        for (id, entry) in &self.secrets {
            let mut item = Map::new();
            if let Some(ref v) = entry.private_key {
                item.insert("privateKey".to_owned(), Value::String(v.clone()));
            }
            if let Some(ref v) = entry.passphrase {
                item.insert("passphrase".to_owned(), Value::String(v.clone()));
            }
            if let Some(ref v) = entry.password {
                item.insert("password".to_owned(), Value::String(v.clone()));
            }
            if !item.is_empty() {
                payload_map.insert(id.clone(), Value::Object(item));
            }
        }

        let mut payload_val = Value::Object(payload_map);
        let plain_json_res = serde_json::to_string(&payload_val);
        zero_json_strings(&mut payload_val);
        let mut plain_json = plain_json_res.map_err(|_| REQUEST_FAILED)?;
        let sealed_res = cipher.encrypt(plain_json.as_bytes());
        zero_string(&mut plain_json);
        let sealed = sealed_res.map_err(|_| REQUEST_FAILED)?;

        let encoded = STANDARD.encode(&sealed);
        let doc = json!({
            "version": VERSION,
            "encrypted": true,
            "plainText": false,
            "payload": encoded,
        });
        let mut serialized = serde_json::to_string_pretty(&doc).map_err(|_| REQUEST_FAILED)?;
        serialized.push('\n');
        write_file_atomic(&profile.join("ssh-secrets.json"), serialized.as_bytes())?;
        self.plain_text = false;
        Ok(())
    }
}

fn zero_json_strings(value: &mut Value) {
    match value {
        Value::String(s) => zero_string(s),
        Value::Array(items) => {
            for item in items {
                zero_json_strings(item);
            }
        }
        Value::Object(map) => {
            for val in map.values_mut() {
                zero_json_strings(val);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn parse_secrets_json_bytes(
    bytes: &[u8],
) -> Result<BTreeMap<String, SshCredentialSecret>, &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let mut raw: Value = serde_json::from_str(text).map_err(|_| REQUEST_FAILED)?;
    let res = sanitize_secrets_map(&raw).ok_or(REQUEST_FAILED);
    zero_json_strings(&mut raw);
    res
}

fn sanitize_secrets_map(raw: &Value) -> Option<BTreeMap<String, SshCredentialSecret>> {
    let obj = raw.as_object()?;
    let mut out = BTreeMap::new();
    for (id, entry) in obj {
        if id.is_empty() || id.encode_utf16().count() > MAX_ID_CHARS {
            continue;
        }
        let Some(rec) = entry.as_object() else {
            continue;
        };
        let mut clean = SshCredentialSecret::default();
        if let Some(v) = rec.get("privateKey").and_then(Value::as_str)
            && !v.is_empty()
        {
            clean.private_key = Some(v.to_owned());
        }
        if let Some(v) = rec.get("passphrase").and_then(Value::as_str)
            && !v.is_empty()
        {
            clean.passphrase = Some(v.to_owned());
        }
        if let Some(v) = rec.get("password").and_then(Value::as_str)
            && !v.is_empty()
        {
            clean.password = Some(v.to_owned());
        }
        if !clean.is_empty() {
            out.insert(id.clone(), clean);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{SecretCipher, SystemCipher, zero_bytes, zero_string};

    #[test]
    fn zero_helpers_scrub_synthetic_buffers() {
        let mut bytes = b"synthetic-ssh-secret".to_vec();
        zero_bytes(&mut bytes);
        assert!(bytes.iter().all(|&b| b == 0));

        let mut text = String::from("synthetic-ssh-passphrase");
        zero_string(&mut text);
        assert!(text.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn system_cipher_delegates_to_core_dpapi() {
        use crate::dpapi::{MAX_DPAPI_CIPHERTEXT_BYTES, MAX_DPAPI_PLAINTEXT_BYTES};

        let cipher = SystemCipher;
        assert!(cipher.can_encrypt());

        let sample = b"synthetic-ssh-secrets-dpapi-payload";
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
    fn system_cipher_rejects_without_plaintext_fallback() {
        let cipher = SystemCipher;
        assert!(!cipher.can_encrypt());
        assert_eq!(cipher.encrypt(b"synthetic"), Err("operation_restricted"));
        assert_eq!(cipher.decrypt(b"synthetic"), Err("operation_restricted"));
    }

    #[test]
    fn load_fails_closed_on_corrupt_newer_and_undecryptable_files_without_mutation() {
        use super::{SshSecretsStore, UNSUPPORTED_VERSION};
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;
        use serde_json::json;
        use std::fs;
        use tempfile::tempdir;

        struct StubCipher {
            available: bool,
            fail_decrypt: bool,
        }
        impl SecretCipher for StubCipher {
            fn can_encrypt(&self) -> bool {
                self.available
            }
            fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
                if !self.available {
                    return Err("operation_restricted");
                }
                Ok(plaintext.to_vec())
            }
            fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
                if !self.available {
                    return Err("operation_restricted");
                }
                if self.fail_decrypt {
                    return Err("request_failed");
                }
                Ok(ciphertext.to_vec())
            }
        }

        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("ssh-secrets.json");
        let ok_cipher = StubCipher {
            available: true,
            fail_decrypt: false,
        };
        let failing_cipher = StubCipher {
            available: true,
            fail_decrypt: true,
        };
        let no_cipher = StubCipher {
            available: false,
            fail_decrypt: false,
        };

        fs::write(&path, "{bad").unwrap();
        assert_eq!(
            SshSecretsStore::load(dir.path(), &ok_cipher).err(),
            Some("request_failed")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "{bad");

        let newer = json!({
            "version": 2,
            "encrypted": true,
            "plainText": false,
            "payload": STANDARD.encode(b"{}")
        })
        .to_string();
        fs::write(&path, &newer).unwrap();
        assert_eq!(
            SshSecretsStore::load(dir.path(), &ok_cipher).err(),
            Some(UNSUPPORTED_VERSION)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), newer);

        let sealed = json!({
            "version": 1,
            "encrypted": true,
            "plainText": false,
            "payload": STANDARD.encode(b"{}")
        })
        .to_string();
        fs::write(&path, &sealed).unwrap();
        assert_eq!(
            SshSecretsStore::load(dir.path(), &no_cipher).err(),
            Some("operation_restricted")
        );
        assert_eq!(
            SshSecretsStore::load(dir.path(), &failing_cipher).err(),
            Some("request_failed")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), sealed);
    }
}
