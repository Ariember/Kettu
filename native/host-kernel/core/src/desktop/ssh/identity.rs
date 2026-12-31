//! Authenticated outbound [`HubIdentity`] loading and creation for SSH/WSL desktop hosts.
//!
//! Stores the outbound X25519 device key at `<profile>/remote/device-key.json` in the v1 format
//! of `src/host-services/remote-identity.ts` and `native/desktop/preview/live-remote-hub.ts`,
//! sealed via [`CredentialCipher`] (Windows DPAPI through [`SystemCredentialCipher`]).
//! Isolated from inbound `remote/identity.json`, fails closed without overwriting damaged files,
//! refuses plaintext creation without OS encryption, rejects symlinks/reparse points/hardlinks,
//! and scrubs temporary key buffers with volatile zero writes.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::alphabet::STANDARD as BASE64_ALPHABET;
use base64::engine::general_purpose::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde_json::{Value, json};
use snow::params::NoiseParams;

use crate::desktop::account::vault::{
    CredentialCipher, SystemCredentialCipher, zero_bytes, zero_string,
};
use crate::transport::channel::{KEY_LEN, NoisePattern, StaticKeypair};

use super::hub::HubIdentity;
use super::vault::{
    is_regular_single_link_file, is_symlink_or_reparse, json_i64_opt, open_regular_readonly,
    utf16_len,
};
#[cfg(windows)]
use super::vault::{windows_handle_nlink, windows_path_nlink};

const IDENTITY_VERSION: i64 = 1;
const REMOTE_DIR: &str = "remote";
const DEVICE_KEY_FILE: &str = "device-key.json";
const MAX_STORED_CHARS: usize = 4096;
const MAX_IDENTITY_FILE_BYTES: u64 = 16 * 1024;
const CANONICAL_KEY_B64_LEN: usize = 44;

const OPERATION_RESTRICTED: &str = "operation_restricted";
const HOST_START_FAILED: &str = "host_start_failed";

const CANONICAL_BASE64: GeneralPurpose = GeneralPurpose::new(
    &BASE64_ALPHABET,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical)
        .with_decode_allow_trailing_bits(false),
);

static IDENTITY_CREATE_LOCK: Mutex<()> = Mutex::new(());

/// Returns `<profile>/remote/device-key.json`.
pub fn device_key_path(profile: &Path) -> PathBuf {
    profile.join(REMOTE_DIR).join(DEVICE_KEY_FILE)
}

/// Loads the outbound [`HubIdentity`] from `<profile>/remote/device-key.json`, or generates and
/// persists a new OS-encrypted X25519 identity when absent.
pub fn load_or_create(profile: &Path) -> Result<HubIdentity, &'static str> {
    load_or_create_with_cipher(profile, &SystemCredentialCipher)
}

/// Loads an existing outbound [`HubIdentity`] from `<profile>/remote/device-key.json` without
/// creating directories, writing files, or mutating disk.
pub fn load_existing_readonly(profile: &Path) -> Result<Option<HubIdentity>, &'static str> {
    load_existing_readonly_with_cipher(profile, &SystemCredentialCipher)
}

pub(crate) fn load_existing_readonly_with_cipher(
    profile: &Path,
    cipher: &dyn CredentialCipher,
) -> Result<Option<HubIdentity>, &'static str> {
    let key_file = validate_identity_paths(profile)?;
    load_existing_inner(&key_file, cipher)
}

pub(crate) fn load_or_create_with_cipher(
    profile: &Path,
    cipher: &dyn CredentialCipher,
) -> Result<HubIdentity, &'static str> {
    let key_file = validate_identity_paths(profile)?;
    if let Some(existing) = load_existing_inner(&key_file, cipher)? {
        return Ok(existing);
    }

    let _guard = IDENTITY_CREATE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    let key_file = validate_identity_paths(profile)?;
    if let Some(existing) = load_existing_inner(&key_file, cipher)? {
        return Ok(existing);
    }

    // Refuse plaintext persistence before creating `<profile>/remote` or generating key files.
    if !cipher.available() || cipher.plain_text() {
        return Err(OPERATION_RESTRICTED);
    }

    let (identity, serialized) = create_sealed_identity_doc(cipher)?;
    let target = ensure_private_remote_dir(profile)?.join(DEVICE_KEY_FILE);
    check_regular_or_missing(&target)?;
    check_regular_or_missing(&target.with_file_name("device-key.json.tmp"))?;

    if publish_new_file(&target, serialized.as_bytes())? {
        return Ok(identity);
    }
    // Another process provisioned `device-key.json` concurrently; reuse the persisted key.
    drop(identity);
    check_regular_or_missing(&target)?;
    load_existing_inner(&target, cipher)?.ok_or(HOST_START_FAILED)
}

fn create_sealed_identity_doc(
    cipher: &dyn CredentialCipher,
) -> Result<(HubIdentity, String), &'static str> {
    let params: NoiseParams = NoisePattern::Ik
        .protocol_name()
        .parse()
        .map_err(|_| HOST_START_FAILED)?;
    let mut kp = snow::Builder::new(params)
        .generate_keypair()
        .map_err(|_| HOST_START_FAILED)?;
    let priv_res = <[u8; KEY_LEN]>::try_from(kp.private.as_slice());
    let pub_res = <[u8; KEY_LEN]>::try_from(kp.public.as_slice());
    zero_bytes(&mut kp.private);
    let (Ok(mut private), Ok(public)) = (priv_res, pub_res) else {
        return Err(HOST_START_FAILED);
    };
    if private == [0u8; KEY_LEN] || public == [0u8; KEY_LEN] {
        zero_bytes(&mut private);
        return Err(HOST_START_FAILED);
    }

    let keypair_res = StaticKeypair::from_raw_parts(private, public);
    let mut private_b64 = STANDARD.encode(private);
    zero_bytes(&mut private);
    let Ok(keypair) = keypair_res else {
        zero_string(&mut private_b64);
        return Err(HOST_START_FAILED);
    };
    let identity = HubIdentity::new(keypair);

    let sealed_res = cipher.encrypt(private_b64.as_bytes());
    zero_string(&mut private_b64);
    let sealed = sealed_res.map_err(|_| HOST_START_FAILED)?;
    if cipher.plain_text() || sealed.is_empty() {
        return Err(OPERATION_RESTRICTED);
    }
    let encoded = STANDARD.encode(&sealed);
    if utf16_len(&encoded) > MAX_STORED_CHARS {
        return Err(HOST_START_FAILED);
    }
    let mut serialized = serde_json::to_string_pretty(&json!({
        "version": IDENTITY_VERSION,
        "privateKey": encoded,
        "encrypted": true,
        "plainText": false,
    }))
    .map_err(|_| HOST_START_FAILED)?;
    serialized.push('\n');
    Ok((identity, serialized))
}

fn load_existing_inner(
    key_file: &Path,
    cipher: &dyn CredentialCipher,
) -> Result<Option<HubIdentity>, &'static str> {
    let Some(bytes) = read_checked_identity_file(key_file)? else {
        return Ok(None);
    };
    let mut text = String::from_utf8(bytes).map_err(|err| {
        let mut raw = err.into_bytes();
        zero_bytes(&mut raw);
        HOST_START_FAILED
    })?;
    let parsed = serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text))
        .map_err(|_| HOST_START_FAILED);
    zero_string(&mut text);

    let mut raw = parsed?;
    let outcome = (|| {
        let obj = raw.as_object().ok_or(HOST_START_FAILED)?;
        if json_i64_opt(obj.get("version")) != Some(IDENTITY_VERSION) {
            return Err(HOST_START_FAILED);
        }
        let encrypted = obj
            .get("encrypted")
            .and_then(Value::as_bool)
            .ok_or(HOST_START_FAILED)?;
        let _plain_text = obj
            .get("plainText")
            .and_then(Value::as_bool)
            .ok_or(HOST_START_FAILED)?;
        let stored = obj
            .get("privateKey")
            .and_then(Value::as_str)
            .ok_or(HOST_START_FAILED)?;
        if stored.is_empty() || utf16_len(stored) > MAX_STORED_CHARS {
            return Err(HOST_START_FAILED);
        }
        let mut private = if encrypted {
            if !cipher.available() {
                return Err(HOST_START_FAILED);
            }
            let ct = CANONICAL_BASE64
                .decode(stored.as_bytes())
                .map_err(|_| HOST_START_FAILED)?;
            if ct.is_empty() {
                return Err(HOST_START_FAILED);
            }
            let mut plain = cipher.decrypt(&ct).map_err(|_| HOST_START_FAILED)?;
            let res = std::str::from_utf8(&plain)
                .map_err(|_| HOST_START_FAILED)
                .and_then(decode_canonical_private_key);
            zero_bytes(&mut plain);
            res?
        } else {
            decode_canonical_private_key(stored)?
        };
        let identity = HubIdentity::from_private_bytes(private).map_err(|_| HOST_START_FAILED);
        zero_bytes(&mut private);
        identity
    })();
    zero_json_strings(&mut raw);
    outcome.map(Some)
}

fn decode_canonical_private_key(raw: &str) -> Result<[u8; KEY_LEN], &'static str> {
    if raw.len() != CANONICAL_KEY_B64_LEN {
        return Err(HOST_START_FAILED);
    }
    let mut decoded = CANONICAL_BASE64
        .decode(raw.as_bytes())
        .map_err(|_| HOST_START_FAILED)?;
    let key_res = <[u8; KEY_LEN]>::try_from(decoded.as_slice());
    zero_bytes(&mut decoded);
    let Ok(key) = key_res else {
        return Err(HOST_START_FAILED);
    };
    if key == [0u8; KEY_LEN] {
        return Err(HOST_START_FAILED);
    }
    Ok(key)
}

fn zero_json_strings(value: &mut Value) {
    match value {
        Value::String(s) => zero_string(s),
        Value::Array(items) => items.iter_mut().for_each(zero_json_strings),
        Value::Object(map) => map.values_mut().for_each(zero_json_strings),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn validate_profile_dir(profile: &Path) -> Result<(), &'static str> {
    let raw = profile.to_str().ok_or(OPERATION_RESTRICTED)?;
    if raw.trim().is_empty()
        || raw.contains('\0')
        || raw.chars().any(char::is_control)
        || !profile.is_absolute()
    {
        return Err(OPERATION_RESTRICTED);
    }
    let meta = fs::symlink_metadata(profile).map_err(|_| OPERATION_RESTRICTED)?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

fn check_dir_or_missing(path: &Path) -> Result<bool, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !is_symlink_or_reparse(&meta) && meta.is_dir() => Ok(true),
        Ok(_) => Err(OPERATION_RESTRICTED),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(HOST_START_FAILED),
    }
}

fn check_regular_or_missing(path: &Path) -> Result<bool, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            #[cfg(windows)]
            if windows_path_nlink(path) != Some(1) {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(HOST_START_FAILED),
    }
}

fn validate_identity_paths(profile: &Path) -> Result<PathBuf, &'static str> {
    validate_profile_dir(profile)?;
    let remote_dir = profile.join(REMOTE_DIR);
    let key_file = remote_dir.join(DEVICE_KEY_FILE);
    if check_dir_or_missing(&remote_dir)? {
        check_regular_or_missing(&key_file)?;
        check_regular_or_missing(&remote_dir.join("device-key.json.tmp"))?;
    }
    Ok(key_file)
}

fn ensure_private_remote_dir(profile: &Path) -> Result<PathBuf, &'static str> {
    let remote_dir = profile.join(REMOTE_DIR);
    if !check_dir_or_missing(&remote_dir)? {
        match fs::create_dir(&remote_dir) {
            Ok(()) => {}
            Err(err)
                if err.kind() == io::ErrorKind::AlreadyExists
                    && check_dir_or_missing(&remote_dir)? => {}
            Err(_) => return Err(HOST_START_FAILED),
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&remote_dir, fs::Permissions::from_mode(0o700))
            .map_err(|_| HOST_START_FAILED)?;
    }
    Ok(remote_dir)
}

fn read_checked_identity_file(path: &Path) -> Result<Option<Vec<u8>>, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(HOST_START_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) {
        return Err(OPERATION_RESTRICTED);
    }
    if lmeta.len() > MAX_IDENTITY_FILE_BYTES {
        return Err(HOST_START_FAILED);
    }
    let file = match open_regular_readonly(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => return Err(OPERATION_RESTRICTED),
        Err(_) => return Err(HOST_START_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| HOST_START_FAILED)?;
    if !is_regular_single_link_file(&fmeta) {
        return Err(OPERATION_RESTRICTED);
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if windows_handle_nlink(file.as_raw_handle()) != Some(1) {
            return Err(OPERATION_RESTRICTED);
        }
    }
    if fmeta.len() > MAX_IDENTITY_FILE_BYTES {
        return Err(HOST_START_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len() as usize);
    let ok = file
        .take(MAX_IDENTITY_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_ok()
        && bytes.len() as u64 <= MAX_IDENTITY_FILE_BYTES;
    if !ok {
        zero_bytes(&mut bytes);
        return Err(HOST_START_FAILED);
    }
    Ok(Some(bytes))
}

/// Atomically publishes a newly created identity file without overwriting any existing target.
/// Returns `Ok(true)` if created, or `Ok(false)` if another writer published the target first.
fn publish_new_file(target: &Path, bytes: &[u8]) -> Result<bool, &'static str> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let parent = target.parent().ok_or(OPERATION_RESTRICTED)?;
    if !check_dir_or_missing(parent)? {
        return Err(HOST_START_FAILED);
    }
    if check_regular_or_missing(target)? {
        return Ok(false);
    }
    check_regular_or_missing(&target.with_file_name("device-key.json.tmp"))?;

    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_path = target.with_file_name(format!(
        ".kettu-device-key-{}-{ts:x}-{id:x}.tmp",
        std::process::id()
    ));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path).map_err(|_| HOST_START_FAILED)?;
    let write_res = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err(HOST_START_FAILED);
    }

    let publish_res = publish_temp_exclusive(&tmp_path, target);
    if !matches!(publish_res, Ok(true)) {
        let _ = fs::remove_file(&tmp_path);
    }
    publish_res
}

#[cfg(windows)]
fn publish_temp_exclusive(tmp: &Path, target: &Path) -> Result<bool, &'static str> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let to_wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from_w = to_wide(tmp);
    let to_w = to_wide(target);
    // SAFETY: Both buffers are NUL-terminated UTF-16; flags == 0 omits MOVEFILE_REPLACE_EXISTING.
    if unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), 0) } != 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::AlreadyExists || matches!(err.raw_os_error(), Some(80 | 183)) {
        return Ok(false);
    }
    Err(HOST_START_FAILED)
}

#[cfg(unix)]
fn publish_temp_exclusive(tmp: &Path, target: &Path) -> Result<bool, &'static str> {
    match fs::hard_link(tmp, target) {
        Ok(()) => {
            let _ = fs::remove_file(tmp);
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(_) => Err(HOST_START_FAILED),
    }
}

#[cfg(not(any(windows, unix)))]
fn publish_temp_exclusive(_tmp: &Path, _target: &Path) -> Result<bool, &'static str> {
    Err(OPERATION_RESTRICTED)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::thread;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::{Value, json};
    use tempfile::tempdir;

    use crate::desktop::account::vault::CredentialCipher;
    use crate::desktop::ssh::hub::derive_host_id;

    use super::{
        device_key_path, load_existing_readonly, load_existing_readonly_with_cipher,
        load_or_create, load_or_create_with_cipher,
    };

    struct SyntheticCipher {
        available: bool,
        plain_text: bool,
        fail_encrypt: bool,
        fail_decrypt: bool,
        xor_mask: u8,
    }

    impl SyntheticCipher {
        fn encrypted() -> Self {
            Self {
                available: true,
                plain_text: false,
                fail_encrypt: false,
                fail_decrypt: false,
                xor_mask: 0x5a,
            }
        }

        fn unavailable() -> Self {
            Self {
                available: false,
                plain_text: true,
                fail_encrypt: true,
                fail_decrypt: true,
                xor_mask: 0,
            }
        }
    }

    impl CredentialCipher for SyntheticCipher {
        fn available(&self) -> bool {
            self.available
        }

        fn plain_text(&self) -> bool {
            self.plain_text
        }

        fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
            if !self.available || self.fail_encrypt {
                return Err("request_failed");
            }
            let mut out = b"SYNTH_SEAL:".to_vec();
            out.extend(plaintext.iter().map(|b| b ^ self.xor_mask));
            Ok(out)
        }

        fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
            if !self.available || self.fail_decrypt {
                return Err("request_failed");
            }
            let body = ciphertext
                .strip_prefix(b"SYNTH_SEAL:")
                .ok_or("request_failed")?;
            Ok(body.iter().map(|b| b ^ self.xor_mask).collect())
        }
    }

    fn decode_hex_32(hex: &str) -> [u8; 32] {
        assert_eq!(hex.len(), 64);
        let bytes = hex.as_bytes();
        let mut out = [0u8; 32];
        for (idx, chunk) in bytes.chunks_exact(2).enumerate() {
            let hi = (chunk[0] as char).to_digit(16).expect("hex") as u8;
            let lo = (chunk[1] as char).to_digit(16).expect("hex") as u8;
            out[idx] = (hi << 4) | lo;
        }
        out
    }

    fn write_device_key_raw(profile: &Path, body: &str) {
        let remote = profile.join("remote");
        fs::create_dir_all(&remote).expect("create remote dir");
        fs::write(remote.join("device-key.json"), body).expect("write device-key.json");
    }

    #[cfg(windows)]
    #[test]
    fn creates_dpapi_encrypted_device_key_and_reloads_identical_identity() {
        use crate::desktop::ssh::hub::HubIdentity;

        let tmp = tempdir().expect("tempdir");
        let first = load_or_create(tmp.path()).expect("create dpapi identity");
        assert_eq!(first.device_id().len(), 32);
        assert!(
            first
                .device_id()
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_eq!(first.device_id(), derive_host_id(first.public_key()));

        let key_file = device_key_path(tmp.path());
        let raw_text = fs::read_to_string(&key_file).expect("read device-key.json");
        assert!(raw_text.ends_with('\n'));
        let doc: Value = serde_json::from_str(&raw_text).expect("parse json");
        assert_eq!(doc["version"], 1);
        assert_eq!(doc["encrypted"], true);
        assert_eq!(doc["plainText"], false);

        // Verify TS-compatible DPAPI envelope: base64(CryptProtectData(utf8(base64(priv32)))).
        let sealed_b64 = doc["privateKey"].as_str().expect("sealed privateKey");
        let sealed = STANDARD.decode(sealed_b64).expect("decode sealed");
        let opened = crate::dpapi::unprotect(&sealed).expect("dpapi unprotect");
        let opened_b64 = std::str::from_utf8(&opened).expect("utf8 key b64");
        assert_eq!(opened_b64.len(), 44);
        let priv_bytes = STANDARD.decode(opened_b64).expect("decode raw key");
        assert_eq!(priv_bytes.len(), 32);
        let expected = HubIdentity::from_private_slice(&priv_bytes).expect("hub identity");
        assert_eq!(first.public_key(), expected.public_key());
        assert_eq!(first.device_id(), expected.device_id());

        let second = load_or_create(tmp.path()).expect("reload dpapi identity");
        assert_eq!(second.public_key(), first.public_key());
        assert_eq!(second.device_id(), first.device_id());
        assert_eq!(fs::read_to_string(&key_file).expect("re-read"), raw_text);

        let readonly = load_existing_readonly(tmp.path())
            .expect("readonly load")
            .expect("existing identity");
        assert_eq!(readonly.public_key(), first.public_key());
        assert_eq!(readonly.device_id(), first.device_id());
    }

    #[cfg(not(windows))]
    #[test]
    fn system_load_or_create_refuses_plaintext_creation_without_side_effects() {
        let tmp = tempdir().expect("tempdir");
        assert_eq!(
            load_or_create(tmp.path()).err(),
            Some("operation_restricted")
        );
        assert!(!tmp.path().join("remote").exists());
    }

    #[test]
    fn creates_and_reloads_with_synthetic_cipher_and_matches_noise_vector_derivation() {
        let tmp = tempdir().expect("tempdir");
        let cipher = SyntheticCipher::encrypted();

        let created = load_or_create_with_cipher(tmp.path(), &cipher).expect("create identity");
        assert_eq!(created.device_id().len(), 32);
        assert_eq!(created.device_id(), derive_host_id(created.public_key()));

        let key_file = device_key_path(tmp.path());
        let saved = fs::read_to_string(&key_file).expect("read saved file");
        let doc: Value = serde_json::from_str(&saved).expect("json");
        assert_eq!(doc["version"], 1);
        assert_eq!(doc["encrypted"], true);
        assert_eq!(doc["plainText"], false);
        assert_ne!(doc["privateKey"].as_str().unwrap().len(), 44);

        let reloaded = load_or_create_with_cipher(tmp.path(), &cipher).expect("reload identity");
        assert_eq!(reloaded.public_key(), created.public_key());
        assert_eq!(reloaded.device_id(), created.device_id());
        assert_eq!(fs::read_to_string(&key_file).expect("unchanged"), saved);

        // Public Noise_IK vector from `src/shared/remote/noise-vectors.json` (resp_static -> init_remote_static).
        let vec_priv =
            decode_hex_32("4a3acbfdb163dec651dfa3194dece676d437029c62a408b4c5ea9114246e4893");
        let vec_pub =
            decode_hex_32("31e0303fd6418d2f8c0e78b91f22e8caed0fbe48656dcf4767e4834f701b8f62");
        let vec_priv_b64 = STANDARD.encode(vec_priv);
        let sealed_vec = STANDARD.encode(
            cipher
                .encrypt(vec_priv_b64.as_bytes())
                .expect("encrypt vector"),
        );

        let vec_profile = tempdir().expect("vec profile");
        write_device_key_raw(
            vec_profile.path(),
            &format!(
                "{}\n",
                json!({
                    "version": 1,
                    "privateKey": sealed_vec,
                    "encrypted": true,
                    "plainText": false
                })
            ),
        );
        let loaded_vec =
            load_or_create_with_cipher(vec_profile.path(), &cipher).expect("load encrypted vector");
        assert_eq!(loaded_vec.public_key(), &vec_pub);
        assert_eq!(loaded_vec.public_key_base64(), STANDARD.encode(vec_pub));
        assert_eq!(loaded_vec.device_id(), derive_host_id(&vec_pub));
    }

    #[test]
    fn load_existing_readonly_has_zero_side_effects_when_missing() {
        let tmp = tempdir().expect("tempdir");
        let cipher = SyntheticCipher::encrypted();

        assert!(
            load_existing_readonly_with_cipher(tmp.path(), &cipher)
                .expect("readonly missing")
                .is_none()
        );
        assert!(!tmp.path().join("remote").exists());
        assert!(
            load_existing_readonly(tmp.path())
                .expect("system readonly missing")
                .is_none()
        );
        assert!(!tmp.path().join("remote").exists());
    }

    #[test]
    fn refuses_plaintext_creation_when_cipher_unavailable_but_reuses_existing_plaintext() {
        let tmp = tempdir().expect("tempdir");
        let unavailable = SyntheticCipher::unavailable();

        let err = load_or_create_with_cipher(tmp.path(), &unavailable)
            .err()
            .expect("must refuse plaintext creation");
        assert_eq!(err, "operation_restricted");
        assert!(!tmp.path().join("remote").exists());

        // Existing valid plaintext key provisioned by TS host/daemon is reused read-only.
        let vec_priv =
            decode_hex_32("4a3acbfdb163dec651dfa3194dece676d437029c62a408b4c5ea9114246e4893");
        let vec_pub =
            decode_hex_32("31e0303fd6418d2f8c0e78b91f22e8caed0fbe48656dcf4767e4834f701b8f62");
        let body = format!(
            "\u{feff}{}\n",
            json!({
                "version": 1,
                "privateKey": STANDARD.encode(vec_priv),
                "encrypted": false,
                "plainText": true
            })
        );
        write_device_key_raw(tmp.path(), &body);

        let ro = load_existing_readonly_with_cipher(tmp.path(), &unavailable)
            .expect("readonly plaintext")
            .expect("present");
        assert_eq!(ro.public_key(), &vec_pub);
        assert_eq!(ro.device_id(), derive_host_id(&vec_pub));

        let reused =
            load_or_create_with_cipher(tmp.path(), &unavailable).expect("reuse existing plaintext");
        assert_eq!(reused.public_key(), &vec_pub);
        assert_eq!(
            fs::read_to_string(device_key_path(tmp.path())).expect("file preserved"),
            body
        );
    }

    #[test]
    fn fails_closed_without_clobbering_on_corrupt_future_or_undecryptable_files() {
        let cipher = SyntheticCipher::encrypted();

        let dec_fail_dir = tempdir().expect("dec fail dir");
        let _created = load_or_create_with_cipher(dec_fail_dir.path(), &cipher).expect("create");
        let before = fs::read(device_key_path(dec_fail_dir.path())).expect("read before");
        let failing_decrypt = SyntheticCipher {
            fail_decrypt: true,
            ..SyntheticCipher::encrypted()
        };
        assert_eq!(
            load_or_create_with_cipher(dec_fail_dir.path(), &failing_decrypt).err(),
            Some("host_start_failed")
        );
        assert_eq!(
            load_or_create_with_cipher(dec_fail_dir.path(), &SyntheticCipher::unavailable()).err(),
            Some("host_start_failed")
        );
        assert_eq!(
            fs::read(device_key_path(dec_fail_dir.path())).expect("read after"),
            before
        );

        let zero_b64 = STANDARD.encode([0u8; 32]);
        let bad_sealed = STANDARD.encode(cipher.encrypt(b"not-a-32-byte-key").expect("encrypt"));
        let non_canonical_plain = {
            let mut s = STANDARD.encode([0x11u8; 32]);
            s.pop();
            s
        };
        let cases = [
            r#"{"version":999,"privateKey":"AA==","encrypted":false,"plainText":true}"#.to_owned(),
            r#"{"version":0,"privateKey":"AA==","encrypted":false,"plainText":true}"#.to_owned(),
            "{corrupt json".to_owned(),
            format!(
                r#"{{"version":1,"privateKey":"{zero_b64}","encrypted":false,"plainText":true}}"#
            ),
            format!(
                r#"{{"version":1,"privateKey":"{non_canonical_plain}","encrypted":false,"plainText":true}}"#
            ),
            format!(
                r#"{{"version":1,"privateKey":"{bad_sealed}","encrypted":true,"plainText":false}}"#
            ),
            r#"{"version":1,"privateKey":"not valid base64!","encrypted":true,"plainText":false}"#
                .to_owned(),
        ];

        for body in &cases {
            let dir = tempdir().expect("case dir");
            write_device_key_raw(dir.path(), body);
            assert_eq!(
                load_or_create_with_cipher(dir.path(), &cipher).err(),
                Some("host_start_failed")
            );
            assert_eq!(
                load_existing_readonly_with_cipher(dir.path(), &cipher).err(),
                Some("host_start_failed")
            );
            assert_eq!(
                fs::read_to_string(device_key_path(dir.path())).expect("preserved"),
                *body
            );
        }

        let enc_fail_dir = tempdir().expect("enc fail dir");
        let failing_encrypt = SyntheticCipher {
            fail_encrypt: true,
            ..SyntheticCipher::encrypted()
        };
        assert_eq!(
            load_or_create_with_cipher(enc_fail_dir.path(), &failing_encrypt).err(),
            Some("host_start_failed")
        );
        assert!(!device_key_path(enc_fail_dir.path()).exists());
    }

    #[test]
    fn rejects_relative_paths_invalid_nodes_hardlinks_and_symlinks() {
        let cipher = SyntheticCipher::encrypted();

        assert_eq!(
            load_or_create_with_cipher(Path::new("relative/profile"), &cipher).err(),
            Some("operation_restricted")
        );
        assert_eq!(
            load_or_create_with_cipher(Path::new(""), &cipher).err(),
            Some("operation_restricted")
        );

        let missing_dir = tempdir().expect("missing parent");
        let nonexistent = missing_dir.path().join("does-not-exist");
        assert_eq!(
            load_or_create_with_cipher(&nonexistent, &cipher).err(),
            Some("operation_restricted")
        );

        let file_remote = tempdir().expect("file remote");
        fs::write(file_remote.path().join("remote"), "not-a-dir").expect("write remote file");
        assert_eq!(
            load_or_create_with_cipher(file_remote.path(), &cipher).err(),
            Some("operation_restricted")
        );

        let dir_key = tempdir().expect("dir key");
        fs::create_dir_all(device_key_path(dir_key.path())).expect("mkdir key path");
        assert_eq!(
            load_or_create_with_cipher(dir_key.path(), &cipher).err(),
            Some("operation_restricted")
        );

        let tmp_dir_key = tempdir().expect("tmp dir key");
        fs::create_dir_all(
            tmp_dir_key
                .path()
                .join("remote")
                .join("device-key.json.tmp"),
        )
        .expect("mkdir legacy tmp");
        assert_eq!(
            load_or_create_with_cipher(tmp_dir_key.path(), &cipher).err(),
            Some("operation_restricted")
        );

        let hl_dir = tempdir().expect("hardlink dir");
        let _ = load_or_create_with_cipher(hl_dir.path(), &cipher).expect("create");
        let alias = hl_dir.path().join("alias.json");
        if fs::hard_link(device_key_path(hl_dir.path()), &alias).is_ok() {
            assert_eq!(
                load_or_create_with_cipher(hl_dir.path(), &cipher).err(),
                Some("operation_restricted")
            );
            assert_eq!(
                load_existing_readonly_with_cipher(hl_dir.path(), &cipher).err(),
                Some("operation_restricted")
            );
        }

        let sym_profile = tempdir().expect("symlink profile");
        let outside = tempdir().expect("outside dir");
        let link_path = sym_profile.path().join("remote");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(outside.path(), &link_path).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(outside.path(), &link_path).is_ok();
        #[cfg(not(any(unix, windows)))]
        let linked = false;
        if linked {
            assert_eq!(
                load_or_create_with_cipher(sym_profile.path(), &cipher).err(),
                Some("operation_restricted")
            );
            assert_eq!(
                load_existing_readonly_with_cipher(sym_profile.path(), &cipher).err(),
                Some("operation_restricted")
            );
        }
    }

    #[test]
    fn isolates_outbound_device_key_from_inbound_host_identity() {
        let tmp = tempdir().expect("tempdir");
        let cipher = SyntheticCipher::encrypted();
        let remote = tmp.path().join("remote");
        fs::create_dir_all(&remote).expect("mkdir remote");
        let inbound_path = remote.join("identity.json");
        let inbound_sentinel = "synthetic-inbound-host-identity-sentinel";
        fs::write(&inbound_path, inbound_sentinel).expect("write inbound sentinel");

        assert!(
            load_existing_readonly_with_cipher(tmp.path(), &cipher)
                .expect("readonly ignores identity.json")
                .is_none()
        );
        let outbound = load_or_create_with_cipher(tmp.path(), &cipher).expect("create outbound");
        assert_eq!(outbound.device_id().len(), 32);
        assert_eq!(
            fs::read_to_string(&inbound_path).expect("inbound untouched"),
            inbound_sentinel
        );
    }

    #[test]
    fn concurrent_load_or_create_converges_on_single_identity() {
        let tmp = tempdir().expect("tempdir");
        let profile = Arc::new(tmp.path().to_path_buf());
        let mut handles = Vec::new();
        for _ in 0..6 {
            let dir = Arc::clone(&profile);
            handles.push(thread::spawn(move || {
                let cipher = SyntheticCipher::encrypted();
                let id = load_or_create_with_cipher(&dir, &cipher).expect("concurrent load");
                (*id.public_key(), id.device_id().to_owned())
            }));
        }
        let results: Vec<([u8; 32], String)> = handles
            .into_iter()
            .map(|h| h.join().expect("thread join"))
            .collect();
        let first = &results[0];
        for entry in &results[1..] {
            assert_eq!(entry, first);
        }
        let persisted = load_existing_readonly_with_cipher(&profile, &SyntheticCipher::encrypted())
            .expect("readonly after concurrent")
            .expect("persisted");
        assert_eq!(persisted.public_key(), &first.0);
        assert_eq!(persisted.device_id(), first.1);
    }
}
