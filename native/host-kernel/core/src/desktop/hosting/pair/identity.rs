//! Secure inbound host identity storage at `<profile>/remote/identity.json`.
//!
//! Interoperable with `src/host-services/remote-identity.ts` and
//! `native/desktop/preview/live-identity-cipher.ts`.
//!
//! Security invariants:
//! - Strictly isolated from outbound `remote/device-key.json` and `remote/relay-key.json`.
//! - Never overwrites or quarantines unreadable, corrupt, undecryptable, or newer-version files.
//! - Generating and saving a new key is permitted only when `remote/identity.json` is absent AND
//!   no existing paired devices exist on disk (and `remote/devices.json` is not corrupt or newer).
//! - Refuses plaintext key creation on platforms without OS encryption (`operation_restricted`).
//! - Scrubs all temporary secret buffers with volatile zero writes.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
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

use super::super::fs_safe::{
    HOST_START_FAILED, JsonRead, MAX_SMALL_JSON_BYTES, OPERATION_RESTRICTED, check_hosting_paths,
    check_profile_path, prepare_hosting_folder, read_checked_file, read_json_file, tmp_sibling,
};
use super::super::parse::{json_safe_i64, utf16_len};
use super::super::store::{DEVICES_SCHEMA_VERSION, assert_supported_devices_version};

const IDENTITY_VERSION: i64 = 1;
const REMOTE_DIR: &str = "remote";
const IDENTITY_FILE: &str = "identity.json";
const DEVICES_FILE: &str = "devices.json";
const MAX_STORED_CHARS: usize = 4096;
const MAX_IDENTITY_FILE_BYTES: u64 = 16 * 1024;
const CANONICAL_KEY_B64_LEN: usize = 44;

const CANONICAL_BASE64: GeneralPurpose = GeneralPurpose::new(
    &BASE64_ALPHABET,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical)
        .with_decode_allow_trailing_bits(false),
);

static HOST_IDENTITY_CREATE_LOCK: Mutex<()> = Mutex::new(());

/// Loaded inbound host static X25519 identity.
pub(super) struct HostIdentity {
    pub(super) static_key: StaticKeypair,
    pub(super) plain_text: bool,
}

/// Loads `<profile>/remote/identity.json`, or generates and persists a new OS-encrypted host key
/// only when no existing identity file and no existing paired devices exist.
pub(super) fn load_or_create_host_identity(profile: &Path) -> Result<HostIdentity, &'static str> {
    load_or_create_host_identity_with_cipher(profile, &SystemCredentialCipher)
}

pub(super) fn load_or_create_host_identity_with_cipher(
    profile: &Path,
    cipher: &dyn CredentialCipher,
) -> Result<HostIdentity, &'static str> {
    check_hosting_paths(profile)?;
    assert_supported_devices_version(profile)?;

    let key_file = profile.join(REMOTE_DIR).join(IDENTITY_FILE);
    if let Some(existing) = load_existing_identity(&key_file, cipher)? {
        return Ok(existing);
    }

    let _guard = HOST_IDENTITY_CREATE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    check_hosting_paths(profile)?;
    assert_supported_devices_version(profile)?;
    if let Some(existing) = load_existing_identity(&key_file, cipher)? {
        return Ok(existing);
    }

    // Never mint a fresh host key when paired devices already exist or devices.json is unreadable:
    // generating a replacement identity would silently orphan previously paired devices.
    ensure_no_existing_devices(profile)?;

    // Refuse plaintext persistence before creating `<profile>/remote` or generating key files.
    if !cipher.available() || cipher.plain_text() {
        return Err(OPERATION_RESTRICTED);
    }

    let (identity, serialized) = create_sealed_identity_doc(cipher)?;
    prepare_hosting_folder(profile)?;
    check_profile_path(&key_file, false)?;
    check_profile_path(&tmp_sibling(&key_file), false)?;

    if publish_new_file(&key_file, serialized.as_bytes())? {
        return Ok(identity);
    }

    // Another process created `remote/identity.json` concurrently; reuse the persisted key.
    drop(identity);
    check_profile_path(&key_file, false)?;
    load_existing_identity(&key_file, cipher)?.ok_or(HOST_START_FAILED)
}

fn ensure_no_existing_devices(profile: &Path) -> Result<(), &'static str> {
    let devices_file = profile.join(REMOTE_DIR).join(DEVICES_FILE);
    check_profile_path(&devices_file, false)?;
    match read_json_file(&devices_file, MAX_SMALL_JSON_BYTES) {
        JsonRead::Missing => Ok(()),
        JsonRead::Invalid => Err(HOST_START_FAILED),
        JsonRead::Ok(val) => {
            let Some(obj) = val.as_object() else {
                return Err(HOST_START_FAILED);
            };
            let Some(ver) = obj.get("version").and_then(json_safe_i64) else {
                return Err(HOST_START_FAILED);
            };
            if ver > DEVICES_SCHEMA_VERSION {
                return Err(OPERATION_RESTRICTED);
            }
            if ver != DEVICES_SCHEMA_VERSION {
                return Err(HOST_START_FAILED);
            }
            let Some(devices) = obj.get("devices").and_then(Value::as_array) else {
                return Err(HOST_START_FAILED);
            };
            if !devices.is_empty() {
                return Err(HOST_START_FAILED);
            }
            Ok(())
        }
    }
}

fn create_sealed_identity_doc(
    cipher: &dyn CredentialCipher,
) -> Result<(HostIdentity, String), &'static str> {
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
    let Ok(static_key) = keypair_res else {
        zero_string(&mut private_b64);
        return Err(HOST_START_FAILED);
    };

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
    Ok((
        HostIdentity {
            static_key,
            plain_text: false,
        },
        serialized,
    ))
}

fn load_existing_identity(
    key_file: &Path,
    cipher: &dyn CredentialCipher,
) -> Result<Option<HostIdentity>, &'static str> {
    let bytes = match read_checked_file(key_file, MAX_IDENTITY_FILE_BYTES) {
        Ok(None) => return Ok(None),
        Ok(Some(bytes)) => bytes,
        Err(err) if err.kind() == io::ErrorKind::InvalidInput => return Err(OPERATION_RESTRICTED),
        Err(_) => return Err(HOST_START_FAILED),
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
        let Some(ver) = obj.get("version").and_then(json_safe_i64) else {
            return Err(HOST_START_FAILED);
        };
        if ver > IDENTITY_VERSION {
            return Err(OPERATION_RESTRICTED);
        }
        if ver != IDENTITY_VERSION {
            return Err(HOST_START_FAILED);
        }
        let encrypted = obj
            .get("encrypted")
            .and_then(Value::as_bool)
            .ok_or(HOST_START_FAILED)?;
        let plain_text_flag = obj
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
        let (mut private, plain_text) = if encrypted {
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
            (res?, plain_text_flag)
        } else {
            (decode_canonical_private_key(stored)?, true)
        };
        let keypair_res = StaticKeypair::from_private(private).map_err(|_| HOST_START_FAILED);
        zero_bytes(&mut private);
        let static_key = keypair_res?;
        Ok(HostIdentity {
            static_key,
            plain_text,
        })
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

/// Atomically publishes a newly created identity file without overwriting any existing target.
/// Returns `Ok(true)` if created, or `Ok(false)` if another writer published the target first.
fn publish_new_file(target: &Path, bytes: &[u8]) -> Result<bool, &'static str> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let parent = target.parent().ok_or(OPERATION_RESTRICTED)?;
    check_profile_path(parent, true)?;
    check_profile_path(target, false)?;
    if fs::symlink_metadata(target).is_ok() {
        return Ok(false);
    }
    check_profile_path(&tmp_sibling(target), false)?;

    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_path: PathBuf = target.with_file_name(format!(
        ".kettu-host-identity-{}-{ts:x}-{id:x}.tmp",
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
