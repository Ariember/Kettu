//! Safe local SSH key header inspection, key file discovery, OpenSSH key parsing,
//! and credential input validation.
//!
//! Mirrors `src/host-services/ssh-key-file.ts`, `src/host-services/ssh-key-parse.ts`,
//! `src/agent-host/ssh/local-keys.ts`, and `native/desktop/preview/live-ssh-credential.ts`.
//!
//! Invariants:
//! - Header inspection reads at most 2048 bytes and never returns private key bytes.
//! - Rejects symlinks, reparse points, hardlinks (`nlink != 1`), UNC paths, and Windows ADS.
//! - Validates private keys and OpenSSH/SHA256 agent key filters before any mutation.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use serde_json::{Map, Value};

use crate::transport::transfer::format_host_key_fingerprint;

use super::secrets::{SshCredentialSecret, zero_bytes, zero_string};
use super::vault::{
    is_regular_single_link_file, is_safe_string, normalize_ssh_agent_socket_path,
    open_regular_readonly, utf16_len,
};

pub(crate) const SSH_KEY_FILE_MAX_BYTES: u64 = 64 * 1024;
const SSH_KEY_HEADER_READ_BYTES: usize = 2048;
const MAX_KEY_PATH_CHARS: usize = 4096;
const MAX_PASS_BYTES: usize = 4096;
const MAX_PUBLIC_KEY_BYTES: usize = 16 * 1024;
const MAX_KEY_FILES: usize = 50;
const MAX_KEY_CANDIDATES: usize = 200;

const OPENSSH_MAGIC: &[u8] = b"openssh-key-v1\0";

const INVALID_REQUEST: &str = "invalid_request";
const UNEXPECTED_FIELD: &str = "unexpected_field";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const NOT_FOUND: &str = "not_found";

const KNOWN_OPENSSH_PUBKEY_ALGOS: &[&str] = &[
    "ssh-ed25519",
    "ssh-rsa",
    "ssh-dss",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
    "ssh-ed25519-cert-v01@openssh.com",
    "ssh-rsa-cert-v01@openssh.com",
    "ecdsa-sha2-nistp256-cert-v01@openssh.com",
    "ecdsa-sha2-nistp384-cert-v01@openssh.com",
    "ecdsa-sha2-nistp521-cert-v01@openssh.com",
    "sk-ssh-ed25519-cert-v01@openssh.com",
    "sk-ecdsa-sha2-nistp256-cert-v01@openssh.com",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeyFileStatus {
    Valid,
    Empty,
    UnsupportedPpk,
    PublicKey,
    UnsupportedFormat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeyFileInspection {
    pub(crate) status: KeyFileStatus,
    pub(crate) format: Option<&'static str>,
    pub(crate) encrypted: bool,
    pub(crate) algorithm: Option<String>,
}

impl KeyFileInspection {
    fn err(status: KeyFileStatus) -> Self {
        Self {
            status,
            format: None,
            encrypted: false,
            algorithm: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DerivedKeyInfo {
    pub(crate) algorithm: String,
    pub(crate) fingerprint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedPublicKeyFilter {
    pub(crate) normalized: String,
    pub(crate) algorithm: Option<String>,
    pub(crate) fingerprint: String,
}

/// Validated credential upsert payload ready for atomic vault/secrets persistence.
pub(crate) struct ValidatedCredentialUpsert {
    pub(crate) id: Option<String>,
    pub(crate) name: String,
    pub(crate) auth_type: String,
    pub(crate) private_key: Option<String>,
    pub(crate) passphrase: Option<String>,
    pub(crate) clear_passphrase: bool,
    pub(crate) password: Option<String>,
    pub(crate) key_file_path: Option<String>,
    pub(crate) key_algorithm: Option<String>,
    pub(crate) key_fingerprint: Option<String>,
    pub(crate) agent_provider: Option<String>,
    pub(crate) agent_socket_path: Option<String>,
    pub(crate) agent_public_key: Option<String>,
}

impl Drop for ValidatedCredentialUpsert {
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

pub(crate) fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(p));
        }
        if let (Some(drive), Some(path)) = (
            std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
            std::env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
        ) {
            let mut joined = drive;
            joined.push(path);
            return Some(PathBuf::from(joined));
        }
        None
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

pub(crate) fn normalize_ssh_key_file_path(raw: &str) -> String {
    normalize_ssh_agent_socket_path(raw)
}

/// Validates an SSH agent socket or Windows named pipe path for the given target platform.
pub(crate) fn is_ssh_agent_socket_path_for_platform(path: &str, windows: bool) -> bool {
    if path.is_empty() || utf16_len(path) > MAX_KEY_PATH_CHARS || path.contains(['\0', '\r', '\n'])
    {
        return false;
    }
    if windows {
        let bytes = path.as_bytes();
        // Matches `\\.\pipe\<name>` or `//./pipe/<name>` case-insensitively with a single segment.
        if bytes.len() < 10 {
            return false;
        }
        let is_sep = |b: u8| b == b'\\' || b == b'/';
        if !is_sep(bytes[0]) || !is_sep(bytes[1]) || bytes[2] != b'.' || !is_sep(bytes[3]) {
            return false;
        }
        if !bytes[4..8].eq_ignore_ascii_case(b"pipe") || !is_sep(bytes[8]) {
            return false;
        }
        let tail = &path[9..];
        !tail.is_empty() && !tail.contains(['/', '\\'])
    } else {
        path.starts_with('/') || path.starts_with("~/")
    }
}

fn is_absolute_for_platform(value: &str, windows: bool) -> bool {
    if windows {
        let bytes = value.as_bytes();
        (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'))
            || value.starts_with("\\\\")
    } else {
        value.starts_with('/')
    }
}

pub(crate) fn resolve_local_ssh_key_path(
    raw_path: &str,
    home: Option<&Path>,
    windows: bool,
) -> Option<String> {
    let normalized = normalize_ssh_key_file_path(raw_path);
    if normalized.is_empty()
        || utf16_len(&normalized) > MAX_KEY_PATH_CHARS
        || normalized.chars().any(char::is_control)
    {
        return None;
    }

    let expanded = if normalized == "~" {
        home?.to_str()?.to_owned()
    } else if let Some(rest) = normalized.strip_prefix("~/") {
        let base = home?.to_str()?;
        join_platform_str(base, rest, windows)
    } else if windows && let Some(rest) = normalized.strip_prefix("~\\") {
        let base = home?.to_str()?;
        join_platform_str(base, rest, windows)
    } else {
        normalized
    };

    if !is_absolute_for_platform(&expanded, windows) {
        return None;
    }
    Some(expanded)
}

fn join_platform_str(base: &str, tail: &str, windows: bool) -> String {
    let sep = if windows { '\\' } else { '/' };
    let clean_base = base.trim_end_matches(['/', '\\']);
    let clean_tail = tail.trim_start_matches(['/', '\\']);
    if windows {
        let tail_win = clean_tail.replace('/', "\\");
        format!("{clean_base}{sep}{tail_win}")
    } else {
        format!("{clean_base}{sep}{clean_tail}")
    }
}

/// Validates an explicitly selected key path (`selectedPath` in `live-ssh-credential.ts`).
pub(crate) fn selected_key_path(
    raw: &str,
    home: Option<&Path>,
    windows: bool,
) -> Result<String, &'static str> {
    if !is_safe_string(raw, MAX_KEY_PATH_CHARS) {
        return Err(INVALID_REQUEST);
    }
    let normalized = normalize_ssh_key_file_path(raw);
    let resolved = resolve_local_ssh_key_path(&normalized, home, windows).ok_or(INVALID_REQUEST)?;
    if resolved.starts_with("//") || resolved.starts_with("\\\\") {
        return Err(INVALID_REQUEST);
    }
    if windows && resolved.len() > 2 && resolved[2..].contains(':') {
        return Err(INVALID_REQUEST);
    }
    Ok(resolved)
}

fn read_ssh_string(buf: &[u8], offset: usize) -> Option<(&[u8], usize)> {
    if offset + 4 > buf.len() {
        return None;
    }
    let len = u32::from_be_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ]) as usize;
    let start = offset + 4;
    let end = start.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    Some((&buf[start..end], end))
}

fn is_base64_body_line(line: &str) -> bool {
    !line.is_empty()
        && line
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

fn parse_openssh_header(body_after_begin: &str) -> KeyFileInspection {
    let mut joined = String::new();
    for line in body_after_begin.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("-----END OPENSSH PRIVATE KEY-----") {
            break;
        }
        if !is_base64_body_line(trimmed) {
            return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
        }
        joined.push_str(trimmed);
    }
    let aligned_len = joined.len() - (joined.len() % 4);
    if aligned_len < 32 {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    }
    let Ok(raw) = STANDARD.decode(&joined.as_bytes()[..aligned_len]) else {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    };
    if raw.len() < OPENSSH_MAGIC.len() + 12 || &raw[..OPENSSH_MAGIC.len()] != OPENSSH_MAGIC {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    }

    let mut offset = OPENSSH_MAGIC.len();
    let Some((cipher_bytes, next)) = read_ssh_string(&raw, offset) else {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    };
    if cipher_bytes.is_empty() || cipher_bytes.len() > 64 {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    }
    let Ok(cipher_name) = std::str::from_utf8(cipher_bytes) else {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    };
    offset = next;

    let Some((kdf_bytes, next)) = read_ssh_string(&raw, offset) else {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    };
    if kdf_bytes.is_empty() || kdf_bytes.len() > 64 {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    }
    let Ok(kdf_name) = std::str::from_utf8(kdf_bytes) else {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    };
    offset = next;

    let mut algorithm = None;
    if let Some((_, kdf_next)) = read_ssh_string(&raw, offset)
        && kdf_next + 4 <= raw.len()
    {
        let num_keys = u32::from_be_bytes([
            raw[kdf_next],
            raw[kdf_next + 1],
            raw[kdf_next + 2],
            raw[kdf_next + 3],
        ]);
        if num_keys >= 1
            && let Some((pub_blob, _)) = read_ssh_string(&raw, kdf_next + 4)
            && let Some((key_type, _)) = read_ssh_string(pub_blob, 0)
            && !key_type.is_empty()
            && key_type.len() <= 64
            && let Ok(parsed_algo) = std::str::from_utf8(key_type)
            && parsed_algo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b'-'))
        {
            algorithm = Some(parsed_algo.to_owned());
        }
    }

    let encrypted = cipher_name != "none" || kdf_name != "none";
    KeyFileInspection {
        status: KeyFileStatus::Valid,
        format: Some("openssh"),
        encrypted,
        algorithm,
    }
}

fn parse_pem_header(kind: &str, body_after_begin: &str) -> KeyFileInspection {
    let end_marker = format!("-----END {kind}-----");
    let mut encrypted = kind == "ENCRYPTED PRIVATE KEY";
    let mut has_body = false;
    let mut in_headers = !matches!(kind, "ENCRYPTED PRIVATE KEY" | "PRIVATE KEY");

    for raw_line in body_after_begin.split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            in_headers = false;
            continue;
        }
        if trimmed == end_marker {
            break;
        }
        if in_headers && let Some((hdr_name, hdr_val)) = trimmed.split_once(':') {
            let valid_hdr_name = !hdr_name.is_empty()
                && hdr_name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-');
            let val_trimmed = hdr_val.trim();
            if valid_hdr_name && !val_trimmed.is_empty() {
                if hdr_name.eq_ignore_ascii_case("Proc-Type") {
                    let compact: String =
                        val_trimmed.chars().filter(|c| !c.is_whitespace()).collect();
                    if compact.eq_ignore_ascii_case("4,ENCRYPTED") {
                        encrypted = true;
                    }
                } else if hdr_name.eq_ignore_ascii_case("DEK-Info") {
                    encrypted = true;
                }
                continue;
            }
        }
        in_headers = false;
        if !is_base64_body_line(trimmed) {
            return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
        }
        has_body = true;
    }

    if !has_body {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    }
    let algorithm = match kind {
        "RSA PRIVATE KEY" => Some("ssh-rsa"),
        "EC PRIVATE KEY" => Some("ecdsa"),
        "DSA PRIVATE KEY" => Some("ssh-dss"),
        // PKCS#8 carries the algorithm inside the encoded key.
        _ => None,
    };
    KeyFileInspection {
        status: KeyFileStatus::Valid,
        format: Some("pem"),
        encrypted,
        algorithm: algorithm.map(str::to_owned),
    }
}

/// Inspects a bounded key-file header buffer without returning any private key content.
pub(crate) fn inspect_ssh_key_header(header_buf: &[u8]) -> KeyFileInspection {
    if header_buf.is_empty() {
        return KeyFileInspection::err(KeyFileStatus::Empty);
    }
    if header_buf.contains(&0) {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedFormat);
    }
    let text_owned = String::from_utf8_lossy(header_buf)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let text = text_owned
        .strip_prefix('\u{feff}')
        .unwrap_or(&text_owned)
        .trim_start();
    if text.is_empty() {
        return KeyFileInspection::err(KeyFileStatus::Empty);
    }

    if is_putty_header(text) {
        return KeyFileInspection::err(KeyFileStatus::UnsupportedPpk);
    }
    if is_public_key_header(text) {
        return KeyFileInspection::err(KeyFileStatus::PublicKey);
    }

    if let Some(body) = text.strip_prefix("-----BEGIN OPENSSH PRIVATE KEY-----\n") {
        return parse_openssh_header(body);
    }
    for kind in [
        "RSA PRIVATE KEY",
        "EC PRIVATE KEY",
        "DSA PRIVATE KEY",
        "ENCRYPTED PRIVATE KEY",
        "PRIVATE KEY",
    ] {
        let prefix = format!("-----BEGIN {kind}-----\n");
        if let Some(body) = text.strip_prefix(&prefix) {
            return parse_pem_header(kind, body);
        }
    }

    KeyFileInspection::err(KeyFileStatus::UnsupportedFormat)
}

fn is_putty_header(text: &str) -> bool {
    let Some(rest) = text.get(..20) else {
        return false;
    };
    if !rest.eq_ignore_ascii_case("PuTTY-User-Key-File-") {
        return false;
    }
    let after = &text[20..];
    let digits_len = after.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits_len > 0 && after.as_bytes().get(digits_len) == Some(&b':')
}

fn is_public_key_header(text: &str) -> bool {
    if text.starts_with("---- BEGIN SSH2 PUBLIC KEY ----")
        || text.starts_with("-----BEGIN PUBLIC KEY-----")
        || text.starts_with("-----BEGIN RSA PUBLIC KEY-----")
        || text.starts_with("-----BEGIN EC PUBLIC KEY-----")
        || text.starts_with("-----BEGIN DSA PUBLIC KEY-----")
        || text.starts_with("-----BEGIN SSH2 PUBLIC KEY-----")
    {
        return true;
    }
    let mut parts = text.split_whitespace();
    let (Some(algo), Some(blob)) = (parts.next(), parts.next()) else {
        return false;
    };
    KNOWN_OPENSSH_PUBKEY_ALGOS.contains(&algo) && blob.len() >= 16 && is_base64_body_line(blob)
}

/// Inspects a local key file strictly as a regular single-link non-symlink file, reading at most
/// 2048 bytes of header metadata.
pub(crate) fn inspect_selected_key_file(
    raw_path: &str,
    home: Option<&Path>,
    windows: bool,
) -> Result<KeyFileInspection, &'static str> {
    let resolved = selected_key_path(raw_path, home, windows)?;
    let path = Path::new(&resolved);
    let lmeta = fs::symlink_metadata(path).map_err(|_| INVALID_REQUEST)?;
    if !is_regular_single_link_file(&lmeta)
        || lmeta.len() == 0
        || lmeta.len() > SSH_KEY_FILE_MAX_BYTES
    {
        return Err(INVALID_REQUEST);
    }
    #[cfg(windows)]
    if super::vault::windows_path_nlink(path) != Some(1) {
        return Err(INVALID_REQUEST);
    }

    let file = open_regular_readonly(path).map_err(|_| INVALID_REQUEST)?;
    let fmeta = file.metadata().map_err(|_| INVALID_REQUEST)?;
    if !is_regular_single_link_file(&fmeta)
        || fmeta.len() == 0
        || fmeta.len() > SSH_KEY_FILE_MAX_BYTES
    {
        return Err(INVALID_REQUEST);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
            return Err(INVALID_REQUEST);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if super::vault::windows_handle_nlink(file.as_raw_handle()) != Some(1) {
            return Err(INVALID_REQUEST);
        }
    }

    let to_read = (fmeta.len() as usize).min(SSH_KEY_HEADER_READ_BYTES);
    let mut buf = vec![0u8; to_read];
    let mut total = 0usize;
    let mut limited = file.take(to_read as u64);
    while total < to_read {
        match limited.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(_) => {
                zero_bytes(&mut buf);
                return Err(INVALID_REQUEST);
            }
        }
    }
    let inspection = inspect_ssh_key_header(&buf[..total]);
    zero_bytes(&mut buf);
    if inspection.status != KeyFileStatus::Valid {
        return Err(INVALID_REQUEST);
    }
    Ok(inspection)
}

/// Imports a local private key file into memory with strict symlink/hardlink/size/identity checks.
pub(crate) fn import_managed_key_file(
    raw_path: &str,
    home: Option<&Path>,
    windows: bool,
) -> Result<String, &'static str> {
    let resolved = selected_key_path(raw_path, home, windows)?;
    let path = Path::new(&resolved);
    let lmeta = fs::symlink_metadata(path).map_err(|_| INVALID_REQUEST)?;
    if !is_regular_single_link_file(&lmeta)
        || lmeta.len() == 0
        || lmeta.len() > SSH_KEY_FILE_MAX_BYTES
    {
        return Err(INVALID_REQUEST);
    }
    #[cfg(windows)]
    if super::vault::windows_path_nlink(path) != Some(1) {
        return Err(INVALID_REQUEST);
    }

    let file = open_regular_readonly(path).map_err(|_| INVALID_REQUEST)?;
    let fmeta = file.metadata().map_err(|_| INVALID_REQUEST)?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() != lmeta.len() {
        return Err(INVALID_REQUEST);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
            return Err(INVALID_REQUEST);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if super::vault::windows_handle_nlink(file.as_raw_handle()) != Some(1) {
            return Err(INVALID_REQUEST);
        }
    }

    let expected_len = lmeta.len() as usize;
    let mut bytes = Vec::with_capacity(expected_len + 1);
    let read_res = file.take((expected_len + 1) as u64).read_to_end(&mut bytes);
    if read_res.is_err() || bytes.len() != expected_len {
        zero_bytes(&mut bytes);
        return Err(INVALID_REQUEST);
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(err) => {
            let mut raw = err.into_bytes();
            zero_bytes(&mut raw);
            Err(INVALID_REQUEST)
        }
    }
}

/// Best-effort extracts the public key algorithm and SHA-256 fingerprint from the unencrypted
/// public-key section of an `openssh-key-v1` file (used for `key_file` metadata display).
pub(crate) fn derive_openssh_key_file_public_info(path: &Path) -> Option<DerivedKeyInfo> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !is_regular_single_link_file(&meta) || meta.len() == 0 || meta.len() > SSH_KEY_FILE_MAX_BYTES
    {
        return None;
    }
    #[cfg(windows)]
    if super::vault::windows_path_nlink(path) != Some(1) {
        return None;
    }
    let file = open_regular_readonly(path).ok()?;
    let fmeta = file.metadata().ok()?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() != meta.len() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fmeta.dev() != meta.dev() || fmeta.ino() != meta.ino() {
            return None;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if super::vault::windows_handle_nlink(file.as_raw_handle()) != Some(1) {
            return None;
        }
    }
    let mut bytes = Vec::new();
    file.take(SSH_KEY_FILE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > SSH_KEY_FILE_MAX_BYTES {
        zero_bytes(&mut bytes);
        return None;
    }
    let res = std::str::from_utf8(&bytes)
        .ok()
        .and_then(extract_openssh_public_key_info);
    zero_bytes(&mut bytes);
    res
}

fn extract_openssh_public_key_info(pem: &str) -> Option<DerivedKeyInfo> {
    let mut raw = decode_openssh_private_key_body(pem)?;
    let result = (|| {
        if raw.len() < OPENSSH_MAGIC.len() + 12 || &raw[..OPENSSH_MAGIC.len()] != OPENSSH_MAGIC {
            return None;
        }
        let mut offset = OPENSSH_MAGIC.len();
        let (_, next) = read_ssh_string(&raw, offset)?;
        offset = next;
        let (_, next) = read_ssh_string(&raw, offset)?;
        offset = next;
        let (_, next) = read_ssh_string(&raw, offset)?;
        offset = next;
        if offset + 4 > raw.len() {
            return None;
        }
        let num_keys = u32::from_be_bytes([
            raw[offset],
            raw[offset + 1],
            raw[offset + 2],
            raw[offset + 3],
        ]);
        if num_keys < 1 {
            return None;
        }
        let (pub_blob, _) = read_ssh_string(&raw, offset + 4)?;
        let (key_type, _) = read_ssh_string(pub_blob, 0)?;
        let algo = std::str::from_utf8(key_type).ok()?;
        if !KNOWN_OPENSSH_PUBKEY_ALGOS.contains(&algo) {
            return None;
        }
        Some(DerivedKeyInfo {
            algorithm: algo.to_owned(),
            fingerprint: format_host_key_fingerprint(pub_blob),
        })
    })();
    zero_bytes(&mut raw);
    result
}

fn decode_openssh_private_key_body(pem: &str) -> Option<Vec<u8>> {
    let normalized = pem.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized
        .strip_prefix('\u{feff}')
        .unwrap_or(&normalized)
        .trim();
    let body = trimmed.strip_prefix("-----BEGIN OPENSSH PRIVATE KEY-----\n")?;
    let mut joined = String::new();
    let mut saw_end = false;
    for line in body.split('\n') {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "-----END OPENSSH PRIVATE KEY-----" {
            saw_end = true;
            break;
        }
        if !is_base64_body_line(line) {
            return None;
        }
        joined.push_str(line);
    }
    if !saw_end || joined.is_empty() {
        return None;
    }
    STANDARD.decode(joined.as_bytes()).ok()
}

pub(crate) enum PrivateKeyValidation {
    Derived(DerivedKeyInfo),
    Invalid,
}

fn decode_with_russh(trimmed: &str, passphrase: Option<&str>) -> PrivateKeyValidation {
    if let Ok(key) = russh::keys::decode_secret_key(trimmed, passphrase)
        && !key.is_encrypted()
    {
        let public = key.public_key();
        return PrivateKeyValidation::Derived(DerivedKeyInfo {
            algorithm: public.algorithm().as_str().to_owned(),
            fingerprint: public.fingerprint(russh::keys::HashAlg::Sha256).to_string(),
        });
    }
    PrivateKeyValidation::Invalid
}

/// Only accept encrypted credentials when decryption and public key derivation succeed.
pub(crate) fn validate_private_key_for_managed_key(
    pem: &str,
    passphrase: Option<&str>,
) -> PrivateKeyValidation {
    let trimmed = pem.trim();
    if trimmed.is_empty() || trimmed.len() as u64 > SSH_KEY_FILE_MAX_BYTES || trimmed.contains('\0')
    {
        return PrivateKeyValidation::Invalid;
    }
    let header_len = trimmed.len().min(SSH_KEY_HEADER_READ_BYTES);
    let header = inspect_ssh_key_header(&trimmed.as_bytes()[..header_len]);
    if header.status != KeyFileStatus::Valid {
        return PrivateKeyValidation::Invalid;
    }
    if header.format != Some("openssh") || header.encrypted {
        return decode_with_russh(trimmed, passphrase);
    }

    let Some(mut raw) = decode_openssh_private_key_body(trimmed) else {
        return PrivateKeyValidation::Invalid;
    };
    let verdict = (|| {
        if raw.len() < OPENSSH_MAGIC.len() + 12 || &raw[..OPENSSH_MAGIC.len()] != OPENSSH_MAGIC {
            return PrivateKeyValidation::Invalid;
        }
        let mut offset = OPENSSH_MAGIC.len();
        let Some((cipher, next)) = read_ssh_string(&raw, offset) else {
            return PrivateKeyValidation::Invalid;
        };
        offset = next;
        let Some((kdf, next)) = read_ssh_string(&raw, offset) else {
            return PrivateKeyValidation::Invalid;
        };
        offset = next;
        let Some((kdf_opts, next)) = read_ssh_string(&raw, offset) else {
            return PrivateKeyValidation::Invalid;
        };
        offset = next;
        if cipher != b"none" || kdf != b"none" || !kdf_opts.is_empty() {
            return decode_with_russh(trimmed, passphrase);
        }
        if offset + 4 > raw.len() {
            return PrivateKeyValidation::Invalid;
        }
        let num_keys = u32::from_be_bytes([
            raw[offset],
            raw[offset + 1],
            raw[offset + 2],
            raw[offset + 3],
        ]);
        offset += 4;
        if num_keys < 1 || num_keys > 16 {
            return PrivateKeyValidation::Invalid;
        }
        let mut pub_entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(num_keys as usize);
        let mut first_info: Option<DerivedKeyInfo> = None;
        for idx in 0..num_keys {
            let Some((pub_blob, next)) = read_ssh_string(&raw, offset) else {
                return PrivateKeyValidation::Invalid;
            };
            offset = next;
            let Some((key_type, _)) = read_ssh_string(pub_blob, 0) else {
                return PrivateKeyValidation::Invalid;
            };
            let Ok(algo) = std::str::from_utf8(key_type) else {
                return PrivateKeyValidation::Invalid;
            };
            if !validate_openssh_public_key_blob(algo, pub_blob) {
                return PrivateKeyValidation::Invalid;
            }
            if idx == 0 {
                first_info = Some(DerivedKeyInfo {
                    algorithm: algo.to_owned(),
                    fingerprint: format_host_key_fingerprint(pub_blob),
                });
            }
            pub_entries.push((algo.to_owned(), pub_blob.to_vec()));
        }
        let Some((priv_block, next)) = read_ssh_string(&raw, offset) else {
            return PrivateKeyValidation::Invalid;
        };
        if next != raw.len() || priv_block.len() < 16 || priv_block.len() % 8 != 0 {
            return PrivateKeyValidation::Invalid;
        }
        let check1 =
            u32::from_be_bytes([priv_block[0], priv_block[1], priv_block[2], priv_block[3]]);
        let check2 =
            u32::from_be_bytes([priv_block[4], priv_block[5], priv_block[6], priv_block[7]]);
        if check1 != check2 {
            return PrivateKeyValidation::Invalid;
        }
        if !validate_unencrypted_openssh_priv_block(priv_block, &pub_entries) {
            return PrivateKeyValidation::Invalid;
        }
        let Some(info) = first_info else {
            return PrivateKeyValidation::Invalid;
        };
        PrivateKeyValidation::Derived(info)
    })();
    zero_bytes(&mut raw);
    verdict
}

fn validate_openssh_public_key_blob(algo: &str, blob: &[u8]) -> bool {
    if !KNOWN_OPENSSH_PUBKEY_ALGOS.contains(&algo) {
        return false;
    }
    let Some((declared_algo, mut offset)) = read_ssh_string(blob, 0) else {
        return false;
    };
    if declared_algo != algo.as_bytes() {
        return false;
    }
    match algo {
        "ssh-ed25519" => {
            let Some((pk, next)) = read_ssh_string(blob, offset) else {
                return false;
            };
            pk.len() == 32 && next == blob.len()
        }
        "ssh-rsa" => {
            let Some((exp, next)) = read_ssh_string(blob, offset) else {
                return false;
            };
            let Some((modulus, next)) = read_ssh_string(blob, next) else {
                return false;
            };
            !exp.is_empty() && modulus.len() >= 64 && next == blob.len()
        }
        "ecdsa-sha2-nistp256" | "ecdsa-sha2-nistp384" | "ecdsa-sha2-nistp521" => {
            let expected_curve = &algo["ecdsa-sha2-".len()..];
            let Some((curve, next)) = read_ssh_string(blob, offset) else {
                return false;
            };
            let Some((point, next)) = read_ssh_string(blob, next) else {
                return false;
            };
            curve == expected_curve.as_bytes() && !point.is_empty() && next == blob.len()
        }
        "ssh-dss" => {
            for _ in 0..4 {
                let Some((part, next)) = read_ssh_string(blob, offset) else {
                    return false;
                };
                if part.is_empty() {
                    return false;
                }
                offset = next;
            }
            offset == blob.len()
        }
        "sk-ssh-ed25519@openssh.com" => {
            let Some((pk, next)) = read_ssh_string(blob, offset) else {
                return false;
            };
            let Some((app, next)) = read_ssh_string(blob, next) else {
                return false;
            };
            pk.len() == 32 && !app.is_empty() && next == blob.len()
        }
        "sk-ecdsa-sha2-nistp256@openssh.com" => {
            let Some((curve, next)) = read_ssh_string(blob, offset) else {
                return false;
            };
            let Some((point, next)) = read_ssh_string(blob, next) else {
                return false;
            };
            let Some((app, next)) = read_ssh_string(blob, next) else {
                return false;
            };
            curve == b"nistp256" && !point.is_empty() && !app.is_empty() && next == blob.len()
        }
        _ => {
            // Certificate public key blobs start with `nonce` string followed by key & signature fields.
            let Some((nonce, next)) = read_ssh_string(blob, offset) else {
                return false;
            };
            !nonce.is_empty() && next < blob.len()
        }
    }
}

fn validate_unencrypted_openssh_priv_block(
    priv_block: &[u8],
    pub_entries: &[(String, Vec<u8>)],
) -> bool {
    let mut offset = 8usize;
    let all_ed25519 = pub_entries.iter().all(|(algo, _)| algo == "ssh-ed25519");
    if !all_ed25519 {
        let Some((priv_key_type, _)) = read_ssh_string(priv_block, offset) else {
            return false;
        };
        return pub_entries
            .first()
            .is_some_and(|(algo, _)| priv_key_type == algo.as_bytes());
    }

    for (algo, pub_blob) in pub_entries {
        let Some((priv_key_type, next)) = read_ssh_string(priv_block, offset) else {
            return false;
        };
        if priv_key_type != algo.as_bytes() {
            return false;
        }
        let Some((pk, next)) = read_ssh_string(priv_block, next) else {
            return false;
        };
        let Some((sk, next)) = read_ssh_string(priv_block, next) else {
            return false;
        };
        let Some((_, next)) = read_ssh_string(priv_block, next) else {
            return false;
        };
        let Some((_, pub_after_algo)) = read_ssh_string(pub_blob, 0) else {
            return false;
        };
        let Some((expected_pk, _)) = read_ssh_string(pub_blob, pub_after_algo) else {
            return false;
        };
        if pk.len() != 32 || sk.len() != 64 || pk != expected_pk || &sk[32..] != pk {
            return false;
        }
        offset = next;
    }

    let padding = &priv_block[offset..];
    if padding.len() >= 8 {
        return false;
    }
    for (idx, &byte) in padding.iter().enumerate() {
        if byte != (idx as u8) + 1 {
            return false;
        }
    }
    true
}

/// Validates an SSH agent public-key filter (`SHA256:...` fingerprint or OpenSSH public key line).
pub(crate) fn parse_ssh_public_key_filter(
    raw: &str,
) -> Result<ParsedPublicKeyFilter, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PUBLIC_KEY_BYTES
        || trimmed.chars().any(char::is_control)
    {
        return Err(INVALID_REQUEST);
    }
    if trimmed.to_ascii_uppercase().contains("PRIVATE KEY") {
        return Err(INVALID_REQUEST);
    }

    if let Some(rest) = trimmed
        .strip_prefix("SHA256:")
        .or_else(|| trimmed.strip_prefix("sha256:"))
    {
        if !is_base64_body_line(rest) {
            return Err(INVALID_REQUEST);
        }
        let unpadded = rest.trim_end_matches('=');
        let pad_count = rest.len() - unpadded.len();
        if pad_count > 2 {
            return Err(INVALID_REQUEST);
        }
        let digest = STANDARD_NO_PAD
            .decode(unpadded.as_bytes())
            .map_err(|_| INVALID_REQUEST)?;
        if digest.len() != 32 {
            return Err(INVALID_REQUEST);
        }
        let canonical = STANDARD_NO_PAD.encode(&digest);
        if canonical != unpadded {
            return Err(INVALID_REQUEST);
        }
        let fingerprint = format!("SHA256:{canonical}");
        return Ok(ParsedPublicKeyFilter {
            normalized: fingerprint.clone(),
            algorithm: None,
            fingerprint,
        });
    }

    // OpenSSH public key line: `<algorithm> <base64-blob>[ <comment>]`
    let mut parts = trimmed.split_whitespace();
    let Some(algo) = parts.next() else {
        return Err(INVALID_REQUEST);
    };
    let Some(blob_b64) = parts.next() else {
        return Err(INVALID_REQUEST);
    };
    if !KNOWN_OPENSSH_PUBKEY_ALGOS.contains(&algo) || !is_base64_body_line(blob_b64) {
        return Err(INVALID_REQUEST);
    }
    let blob = STANDARD
        .decode(blob_b64.as_bytes())
        .map_err(|_| INVALID_REQUEST)?;
    if !validate_openssh_public_key_blob(algo, &blob) {
        return Err(INVALID_REQUEST);
    }
    let fingerprint = format_host_key_fingerprint(&blob);
    Ok(ParsedPublicKeyFilter {
        normalized: trimmed.to_owned(),
        algorithm: Some(algo.to_owned()),
        fingerprint,
    })
}

fn is_key_file_candidate(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !(lower.starts_with('.')
        || lower.ends_with(".pub")
        || lower.starts_with("known_hosts")
        || lower.starts_with("authorized_keys")
        || lower == "config"
        || lower.ends_with(".sock"))
}

/// Lists valid private key files at the top of `<home>/.ssh` (`listKeyFiles`).
pub(crate) fn list_local_ssh_key_files(home: Option<&Path>, windows: bool) -> Vec<Value> {
    let Some(home_dir) = home else {
        return Vec::new();
    };
    let ssh_dir = home_dir.join(".ssh");
    let Ok(read_dir) = fs::read_dir(&ssh_dir) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in read_dir.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !(file_type.is_file() || file_type.is_symlink()) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if is_key_file_candidate(&name) {
            names.push(name);
        }
    }
    names.sort();
    names.truncate(MAX_KEY_CANDIDATES);

    let mut found = Vec::new();
    for name in names {
        if found.len() >= MAX_KEY_FILES {
            break;
        }
        let full = ssh_dir.join(&name);
        let Some(full_str) = full.to_str() else {
            continue;
        };
        let Ok(meta) = fs::metadata(&full) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > SSH_KEY_FILE_MAX_BYTES {
            continue;
        }
        let Ok(file) = fs::File::open(&full) else {
            continue;
        };
        let to_read = (meta.len() as usize).min(SSH_KEY_HEADER_READ_BYTES);
        let mut buf = vec![0u8; to_read];
        let mut total = 0usize;
        let mut limited = file.take(to_read as u64);
        while total < to_read {
            match limited.read(&mut buf[total..]) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(_) => {
                    total = 0;
                    break;
                }
            }
        }
        let inspection = inspect_ssh_key_header(&buf[..total]);
        zero_bytes(&mut buf);
        if inspection.status != KeyFileStatus::Valid {
            continue;
        }
        let wire_path = if windows {
            full_str.replace('/', "\\")
        } else {
            full_str.to_owned()
        };
        let mut row = Map::new();
        row.insert("path".to_owned(), Value::String(wire_path));
        row.insert(
            "displayPath".to_owned(),
            Value::String(format!("~/.ssh/{name}")),
        );
        if let Some(algo) = inspection.algorithm {
            row.insert("algorithm".to_owned(), Value::String(algo));
        }
        row.insert("encrypted".to_owned(), Value::Bool(inspection.encrypted));
        found.push(Value::Object(row));
    }
    found
}

fn validate_secret_password_field(value: Option<&Value>) -> Result<Option<String>, &'static str> {
    let Some(val) = value else {
        return Ok(None);
    };
    let s = val.as_str().ok_or(INVALID_REQUEST)?;
    if s.is_empty() || s.contains(['\0', '\r', '\n']) || s.len() > MAX_PASS_BYTES {
        return Err(INVALID_REQUEST);
    }
    Ok(Some(s.to_owned()))
}

fn check_credential_allowed_keys(
    data: &Map<String, Value>,
    extra: &[&str],
) -> Result<(), &'static str> {
    const BASE: &[&str] = &[
        "action",
        "expectedRevision",
        "confirmed",
        "id",
        "name",
        "authType",
    ];
    for key in data.keys() {
        let k = key.as_str();
        if !BASE.contains(&k) && !extra.contains(&k) {
            return Err(UNEXPECTED_FIELD);
        }
    }
    Ok(())
}

/// Validates an inline login block (`validateInlineLogin` in `live-ssh-credential.ts`).
pub(crate) fn validate_inline_login(
    raw: &Map<String, Value>,
    existing: Option<&Map<String, Value>>,
    saved: Option<&SshCredentialSecret>,
    encrypted: bool,
    home: Option<&Path>,
    windows: bool,
) -> Result<(&'static str, ValidatedCredentialUpsert), &'static str> {
    let mode = match raw.get("mode").and_then(Value::as_str) {
        Some("create") => "create",
        Some("update") => "update",
        _ => return Err(INVALID_REQUEST),
    };
    if mode == "update" {
        let existing_id = existing.and_then(|c| c.get("id")).and_then(Value::as_str);
        if existing_id.is_none() || raw.get("id").and_then(Value::as_str) != existing_id {
            return Err(NOT_FOUND);
        }
    } else if raw.contains_key("id") {
        return Err(INVALID_REQUEST);
    }

    let mut cred_fields = raw.clone();
    cred_fields.remove("mode");
    let input = validate_credential_input(
        &cred_fields,
        if mode == "update" { existing } else { None },
        if mode == "update" { saved } else { None },
        encrypted,
        home,
        windows,
    )?;
    Ok((mode, input))
}

/// Validates a credential upsert request (`credentialInput` in `live-ssh-credential.ts`).
pub(crate) fn validate_credential_input(
    data: &Map<String, Value>,
    existing: Option<&Map<String, Value>>,
    saved: Option<&SshCredentialSecret>,
    encrypted: bool,
    home: Option<&Path>,
    windows: bool,
) -> Result<ValidatedCredentialUpsert, &'static str> {
    let raw_name = data
        .get("name")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !is_safe_string(raw_name, 80)
        || raw_name.trim().is_empty()
        || raw_name.to_ascii_uppercase().contains("PRIVATE KEY")
    {
        return Err(INVALID_REQUEST);
    }
    let name = raw_name.trim().to_owned();
    let existing_id = existing
        .and_then(|e| e.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let existing_auth = existing
        .and_then(|e| e.get("authType"))
        .and_then(Value::as_str);
    let auth_type = data
        .get("authType")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    let same = existing_auth == Some(auth_type);

    match auth_type {
        "managed_password" => {
            check_credential_allowed_keys(data, &["password"])?;
            if !encrypted {
                return Err(OPERATION_RESTRICTED);
            }
            let secret = validate_secret_password_field(data.get("password"))?;
            let saved_pw = saved.and_then(|s| s.password.as_deref());
            if (secret.is_none() && (!same || saved_pw.is_none()))
                || secret.as_deref() == Some(name.as_str())
                || saved_pw == Some(name.as_str())
            {
                return Err(INVALID_REQUEST);
            }
            Ok(ValidatedCredentialUpsert {
                id: existing_id,
                name,
                auth_type: "managed_password".to_owned(),
                private_key: None,
                passphrase: None,
                clear_passphrase: false,
                password: secret,
                key_file_path: None,
                key_algorithm: None,
                key_fingerprint: None,
                agent_provider: None,
                agent_socket_path: None,
                agent_public_key: None,
            })
        }
        "managed_key" => {
            check_credential_allowed_keys(
                data,
                &["privateKey", "keyFilePath", "passphrase", "clearPassphrase"],
            )?;
            if !encrypted {
                return Err(OPERATION_RESTRICTED);
            }
            if data.contains_key("privateKey") && data.contains_key("keyFilePath") {
                return Err(INVALID_REQUEST);
            }
            let clear_passphrase = match data.get("clearPassphrase") {
                None => false,
                Some(Value::Bool(true)) if !data.contains_key("passphrase") => true,
                _ => return Err(INVALID_REQUEST),
            };
            let passphrase = validate_secret_password_field(data.get("passphrase"))?;
            if passphrase.as_deref() == Some(name.as_str())
                || saved.and_then(|s| s.passphrase.as_deref()) == Some(name.as_str())
            {
                return Err(INVALID_REQUEST);
            }

            let imported_key = if let Some(path_val) = data.get("keyFilePath") {
                let raw_path = path_val.as_str().ok_or(INVALID_REQUEST)?;
                Some(import_managed_key_file(raw_path, home, windows)?)
            } else if let Some(key_val) = data.get("privateKey") {
                let s = key_val.as_str().ok_or(INVALID_REQUEST)?;
                Some(s.to_owned())
            } else {
                None
            };

            if imported_key.is_none()
                && same
                && let Some(saved_key) = saved.and_then(|s| s.private_key.as_deref())
            {
                if clear_passphrase {
                    match validate_private_key_for_managed_key(saved_key, None) {
                        PrivateKeyValidation::Derived(info) => {
                            return Ok(ValidatedCredentialUpsert {
                                id: existing_id,
                                name,
                                auth_type: "managed_key".to_owned(),
                                private_key: Some(saved_key.to_owned()),
                                passphrase: None,
                                clear_passphrase: true,
                                password: None,
                                key_file_path: None,
                                key_algorithm: Some(info.algorithm),
                                key_fingerprint: Some(info.fingerprint),
                                agent_provider: None,
                                agent_socket_path: None,
                                agent_public_key: None,
                            });
                        }
                        PrivateKeyValidation::Invalid => return Err(INVALID_REQUEST),
                    }
                }
                if let Some(ref next_pass) = passphrase {
                    match validate_private_key_for_managed_key(saved_key, Some(next_pass)) {
                        PrivateKeyValidation::Derived(info) => {
                            return Ok(ValidatedCredentialUpsert {
                                id: existing_id,
                                name,
                                auth_type: "managed_key".to_owned(),
                                private_key: Some(saved_key.to_owned()),
                                passphrase,
                                clear_passphrase: false,
                                password: None,
                                key_file_path: None,
                                key_algorithm: Some(info.algorithm),
                                key_fingerprint: Some(info.fingerprint),
                                agent_provider: None,
                                agent_socket_path: None,
                                agent_public_key: None,
                            });
                        }
                        PrivateKeyValidation::Invalid => return Err(INVALID_REQUEST),
                    }
                }
                // Rename-only on an existing managed_key: keep existing fingerprint/secret untouched.
                return Ok(ValidatedCredentialUpsert {
                    id: existing_id,
                    name,
                    auth_type: "managed_key".to_owned(),
                    private_key: None,
                    passphrase: None,
                    clear_passphrase: false,
                    password: None,
                    key_file_path: None,
                    key_algorithm: None,
                    key_fingerprint: None,
                    agent_provider: None,
                    agent_socket_path: None,
                    agent_public_key: None,
                });
            }

            let mut raw_key = imported_key.ok_or(INVALID_REQUEST)?;
            if raw_key.len() as u64 > SSH_KEY_FILE_MAX_BYTES || raw_key.contains('\0') {
                zero_string(&mut raw_key);
                return Err(INVALID_REQUEST);
            }
            let private_key = raw_key.trim().to_owned();
            zero_string(&mut raw_key);

            match validate_private_key_for_managed_key(&private_key, passphrase.as_deref()) {
                PrivateKeyValidation::Derived(info) => Ok(ValidatedCredentialUpsert {
                    id: existing_id,
                    name,
                    auth_type: "managed_key".to_owned(),
                    private_key: Some(private_key),
                    passphrase,
                    clear_passphrase: false,
                    password: None,
                    key_file_path: None,
                    key_algorithm: Some(info.algorithm),
                    key_fingerprint: Some(info.fingerprint),
                    agent_provider: None,
                    agent_socket_path: None,
                    agent_public_key: None,
                }),
                PrivateKeyValidation::Invalid => Err(INVALID_REQUEST),
            }
        }
        "key_file" => {
            check_credential_allowed_keys(data, &["keyFilePath", "passphrase", "clearPassphrase"])?;
            let clear_passphrase = match data.get("clearPassphrase") {
                None => false,
                Some(Value::Bool(true)) if !data.contains_key("passphrase") => true,
                _ => return Err(INVALID_REQUEST),
            };
            let keep = same && !data.contains_key("keyFilePath");
            let explicit_pass = validate_secret_password_field(data.get("passphrase"))?;
            let effective_pass = if explicit_pass.is_some() {
                explicit_pass
            } else if keep && !clear_passphrase {
                saved.and_then(|s| s.passphrase.clone())
            } else {
                None
            };
            if effective_pass.is_some() && !encrypted {
                return Err(OPERATION_RESTRICTED);
            }
            if effective_pass.as_deref() == Some(name.as_str()) {
                return Err(INVALID_REQUEST);
            }
            let raw_path = if keep {
                existing
                    .and_then(|e| e.get("keyFilePath"))
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?
            } else {
                data.get("keyFilePath")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?
            };
            let key_file_path = selected_key_path(raw_path, home, windows)?;
            let inspection = inspect_selected_key_file(&key_file_path, home, windows)?;
            let pub_info = derive_openssh_key_file_public_info(Path::new(&key_file_path));
            let (key_algorithm, key_fingerprint) = match pub_info {
                Some(info) => (Some(info.algorithm), Some(info.fingerprint)),
                None => (inspection.algorithm, None),
            };
            Ok(ValidatedCredentialUpsert {
                id: existing_id,
                name,
                auth_type: "key_file".to_owned(),
                private_key: None,
                passphrase: effective_pass,
                clear_passphrase,
                password: None,
                key_file_path: Some(key_file_path),
                key_algorithm,
                key_fingerprint,
                agent_provider: None,
                agent_socket_path: None,
                agent_public_key: None,
            })
        }
        "ssh_agent" => {
            check_credential_allowed_keys(
                data,
                &["agentProvider", "agentSocketPath", "agentPublicKey"],
            )?;
            let agent_provider = match data.get("agentProvider") {
                None => "system",
                Some(Value::String(s))
                    if matches!(s.as_str(), "1password" | "system" | "custom") =>
                {
                    s.as_str()
                }
                _ => return Err(INVALID_REQUEST),
            };
            let raw_socket = match data.get("agentSocketPath") {
                None if same
                    && existing
                        .and_then(|e| e.get("agentProvider"))
                        .and_then(Value::as_str)
                        == Some(agent_provider) =>
                {
                    existing
                        .and_then(|e| e.get("agentSocketPath"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                }
                None => "",
                Some(Value::String(s)) if is_safe_string(s, 4096) => s.as_str(),
                _ => return Err(INVALID_REQUEST),
            };
            let agent_socket = normalize_ssh_agent_socket_path(raw_socket);
            if (agent_provider == "system" && !agent_socket.is_empty())
                || ((agent_provider == "custom" || !agent_socket.is_empty())
                    && !is_ssh_agent_socket_path_for_platform(&agent_socket, windows))
            {
                return Err(INVALID_REQUEST);
            }

            let raw_filter = match data.get("agentPublicKey") {
                None if same => existing
                    .and_then(|e| e.get("agentPublicKey"))
                    .and_then(Value::as_str),
                None => None,
                Some(Value::String(s)) if is_safe_string(s, 16_384) => Some(s.as_str()),
                _ => return Err(INVALID_REQUEST),
            };
            let parsed_filter = match raw_filter {
                Some(f) if !f.trim().is_empty() => Some(parse_ssh_public_key_filter(f)?),
                _ => None,
            };

            let (agent_public_key, key_algorithm, key_fingerprint) = match parsed_filter {
                Some(f) => (Some(f.normalized), f.algorithm, Some(f.fingerprint)),
                None => (None, None, None),
            };
            Ok(ValidatedCredentialUpsert {
                id: existing_id,
                name,
                auth_type: "ssh_agent".to_owned(),
                private_key: None,
                passphrase: None,
                clear_passphrase: false,
                password: None,
                key_file_path: None,
                key_algorithm,
                key_fingerprint,
                agent_provider: Some(agent_provider.to_owned()),
                agent_socket_path: (!agent_socket.is_empty()).then_some(agent_socket),
                agent_public_key,
            })
        }
        _ => Err(INVALID_REQUEST),
    }
}

pub(crate) fn inspection_to_wire(inspection: &KeyFileInspection) -> Value {
    let mut out = Map::new();
    out.insert(
        "format".to_owned(),
        Value::String(inspection.format.unwrap_or("openssh").to_owned()),
    );
    out.insert("encrypted".to_owned(), Value::Bool(inspection.encrypted));
    if let Some(ref algo) = inspection.algorithm {
        out.insert("algorithm".to_owned(), Value::String(algo.clone()));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    fn ssh_str(buf: &mut Vec<u8>, data: &[u8]) {
        buf.extend_from_slice(&(data.len() as u32).to_be_bytes());
        buf.extend_from_slice(data);
    }

    fn make_ed25519_pub_line(seed: u8) -> (String, String) {
        let mut blob = Vec::new();
        ssh_str(&mut blob, b"ssh-ed25519");
        ssh_str(&mut blob, &[seed; 32]);
        let fp = format_host_key_fingerprint(&blob);
        (
            format!("ssh-ed25519 {} test@local", STANDARD.encode(&blob)),
            fp,
        )
    }

    fn make_openssh_ed25519(
        encrypted: bool,
        seed: u8,
        corrupt_padding: bool,
        mismatch_pk: bool,
    ) -> (String, String) {
        let mut pub_blob = Vec::new();
        ssh_str(&mut pub_blob, b"ssh-ed25519");
        ssh_str(&mut pub_blob, &[seed; 32]);
        let fp = format_host_key_fingerprint(&pub_blob);

        let cipher: &[u8] = if encrypted { b"aes256-ctr" } else { b"none" };
        let kdf: &[u8] = if encrypted { b"bcrypt" } else { b"none" };
        let kdf_opts: &[u8] = if encrypted {
            &[0, 0, 0, 4, 1, 2, 3, 4, 0, 0, 0, 16]
        } else {
            &[]
        };

        let mut priv_block = Vec::new();
        priv_block.extend_from_slice(&0x1122_3344u32.to_be_bytes());
        priv_block.extend_from_slice(&0x1122_3344u32.to_be_bytes());
        ssh_str(&mut priv_block, b"ssh-ed25519");
        let priv_pk = if mismatch_pk {
            seed.wrapping_add(1)
        } else {
            seed
        };
        ssh_str(&mut priv_block, &[priv_pk; 32]);
        ssh_str(&mut priv_block, &[priv_pk; 64]);
        ssh_str(&mut priv_block, b"");
        let mut pad = 1u8;
        while priv_block.len() % 8 != 0 {
            priv_block.push(if corrupt_padding { 0xff } else { pad });
            pad += 1;
        }

        let mut body = Vec::new();
        body.extend_from_slice(OPENSSH_MAGIC);
        ssh_str(&mut body, cipher);
        ssh_str(&mut body, kdf);
        ssh_str(&mut body, kdf_opts);
        body.extend_from_slice(&1u32.to_be_bytes());
        ssh_str(&mut body, &pub_blob);
        ssh_str(&mut body, &priv_block);

        let pem = format!(
            "-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----\n",
            STANDARD.encode(&body)
        );
        (pem, fp)
    }

    #[test]
    fn key_header_and_managed_key_validation_decode_encrypted_and_reject_corrupt() {
        let (valid_pem, expected_fp) = make_openssh_ed25519(false, 7, false, false);
        let (enc_pem, _) = make_openssh_ed25519(true, 7, false, false);
        let (bad_pad_pem, _) = make_openssh_ed25519(false, 7, true, false);
        let (bad_pk_pem, _) = make_openssh_ed25519(false, 7, false, true);

        let hdr = inspect_ssh_key_header(valid_pem.as_bytes());
        assert_eq!(hdr.status, KeyFileStatus::Valid);
        assert_eq!(hdr.format, Some("openssh"));
        assert!(!hdr.encrypted);
        assert_eq!(hdr.algorithm.as_deref(), Some("ssh-ed25519"));

        assert_eq!(
            inspect_ssh_key_header(b"PuTTY-User-Key-File-3: ssh-ed25519\n").status,
            KeyFileStatus::UnsupportedPpk
        );
        let (pub_line, _) = make_ed25519_pub_line(3);
        assert_eq!(
            inspect_ssh_key_header(pub_line.as_bytes()).status,
            KeyFileStatus::PublicKey
        );
        assert_eq!(inspect_ssh_key_header(b"").status, KeyFileStatus::Empty);
        assert_eq!(
            inspect_ssh_key_header(b"abc\0def").status,
            KeyFileStatus::UnsupportedFormat
        );

        match validate_private_key_for_managed_key(&valid_pem, None) {
            PrivateKeyValidation::Derived(info) => {
                assert_eq!(info.algorithm, "ssh-ed25519");
                assert_eq!(info.fingerprint, expected_fp);
            }
            _ => panic!("expected Derived for valid unencrypted ed25519 key"),
        }
        assert!(matches!(
            validate_private_key_for_managed_key(&enc_pem, Some("pass")),
            PrivateKeyValidation::Invalid
        ));
        assert!(matches!(
            validate_private_key_for_managed_key(&bad_pad_pem, None),
            PrivateKeyValidation::Invalid
        ));
        assert!(matches!(
            validate_private_key_for_managed_key(&bad_pk_pem, None),
            PrivateKeyValidation::Invalid
        ));

        let legacy_pem = "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,0123\n\nQUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo=\n-----END RSA PRIVATE KEY-----\n";
        let pem_hdr = inspect_ssh_key_header(legacy_pem.as_bytes());
        assert_eq!(pem_hdr.status, KeyFileStatus::Valid);
        assert_eq!(pem_hdr.format, Some("pem"));
        assert!(pem_hdr.encrypted);
        assert!(matches!(
            validate_private_key_for_managed_key(legacy_pem, Some("pass")),
            PrivateKeyValidation::Invalid
        ));

        let real_key = russh::keys::PrivateKey::from(
            russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[17u8; 32]),
        );
        let mut enc_pkcs8 = Vec::new();
        russh::keys::encode_pkcs8_pem_encrypted(&real_key, b"correct-pass", 2048, &mut enc_pkcs8)
            .expect("encode encrypted pkcs8");
        let real_enc_pem = String::from_utf8(enc_pkcs8).expect("utf8 pem");
        assert!(matches!(
            validate_private_key_for_managed_key(&real_enc_pem, None),
            PrivateKeyValidation::Invalid
        ));
        assert!(matches!(
            validate_private_key_for_managed_key(&real_enc_pem, Some("wrong-pass")),
            PrivateKeyValidation::Invalid
        ));
        match validate_private_key_for_managed_key(&real_enc_pem, Some("correct-pass")) {
            PrivateKeyValidation::Derived(info) => {
                assert_eq!(info.algorithm, "ssh-ed25519");
                assert_eq!(
                    info.fingerprint,
                    real_key
                        .public_key()
                        .fingerprint(russh::keys::HashAlg::Sha256)
                        .to_string()
                );
            }
            PrivateKeyValidation::Invalid => panic!("expected Derived for valid encrypted key"),
        }
    }

    #[test]
    fn public_key_filter_and_cross_platform_agent_socket_validation() {
        let (pub_line, fp) = make_ed25519_pub_line(42);
        let parsed = parse_ssh_public_key_filter(&pub_line).unwrap();
        assert_eq!(parsed.algorithm.as_deref(), Some("ssh-ed25519"));
        assert_eq!(parsed.fingerprint, fp);

        // Truncated wire blob (algorithm header only, missing 32-byte key) must be rejected.
        let mut truncated_blob = Vec::new();
        ssh_str(&mut truncated_blob, b"ssh-ed25519");
        assert_eq!(
            parse_ssh_public_key_filter(&format!(
                "ssh-ed25519 {}",
                STANDARD.encode(&truncated_blob)
            )),
            Err(INVALID_REQUEST)
        );
        // Multiline injection and private keys must be rejected.
        assert_eq!(
            parse_ssh_public_key_filter(&format!("{pub_line}\nextra")),
            Err(INVALID_REQUEST)
        );
        assert_eq!(
            parse_ssh_public_key_filter("-----BEGIN OPENSSH PRIVATE KEY-----"),
            Err(INVALID_REQUEST)
        );
        // Canonical SHA256 fingerprint passes, non-canonical fails.
        let canonical_fp = format!("SHA256:{}", STANDARD_NO_PAD.encode([5u8; 32]));
        assert_eq!(
            parse_ssh_public_key_filter(&canonical_fp)
                .unwrap()
                .fingerprint,
            canonical_fp
        );
        assert_eq!(
            parse_ssh_public_key_filter("SHA256:short"),
            Err(INVALID_REQUEST)
        );

        // Cross-platform agent socket validation respects `windows` flag.
        assert!(is_ssh_agent_socket_path_for_platform(
            r"\\.\pipe\openssh-ssh-agent",
            true
        ));
        assert!(is_ssh_agent_socket_path_for_platform(
            "//./pipe/openssh-ssh-agent",
            true
        ));
        assert!(!is_ssh_agent_socket_path_for_platform(
            "/tmp/agent.sock",
            true
        ));
        assert!(is_ssh_agent_socket_path_for_platform(
            "/tmp/agent.sock",
            false
        ));
        assert!(is_ssh_agent_socket_path_for_platform(
            "~/.1password/agent.sock",
            false
        ));
        assert!(!is_ssh_agent_socket_path_for_platform(
            r"\\.\pipe\openssh-ssh-agent",
            false
        ));

        // Credential input enforces platform socket rules and rejects system+socket or custom without socket.
        let linux_agent = json!({
            "name": "Linux Custom Agent",
            "authType": "ssh_agent",
            "agentProvider": "custom",
            "agentSocketPath": "\"/run/user/1000/ssh.sock\"",
            "agentPublicKey": pub_line
        });
        let validated = validate_credential_input(
            linux_agent.as_object().unwrap(),
            None,
            None,
            false,
            None,
            false,
        )
        .unwrap();
        assert_eq!(
            validated.agent_socket_path.as_deref(),
            Some("/run/user/1000/ssh.sock")
        );
        assert_eq!(validated.key_fingerprint.as_deref(), Some(fp.as_str()));

        let win_agent = json!({
            "name": "Win Custom Agent",
            "authType": "ssh_agent",
            "agentProvider": "custom",
            "agentSocketPath": r"\\.\pipe\openssh-ssh-agent"
        });
        assert!(
            validate_credential_input(
                win_agent.as_object().unwrap(),
                None,
                None,
                false,
                None,
                true
            )
            .is_ok()
        );
        assert_eq!(
            validate_credential_input(
                win_agent.as_object().unwrap(),
                None,
                None,
                false,
                None,
                false
            )
            .err(),
            Some(INVALID_REQUEST)
        );

        // Windows UNC and ADS paths rejected by selected_key_path.
        let dir = tempdir().unwrap();
        assert_eq!(
            selected_key_path(r"\\server\share\id_ed25519", Some(dir.path()), true),
            Err(INVALID_REQUEST)
        );
        assert_eq!(
            selected_key_path(r"C:\keys\id_ed25519:stream", Some(dir.path()), true),
            Err(INVALID_REQUEST)
        );
    }
}
