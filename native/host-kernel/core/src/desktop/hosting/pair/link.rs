//! Direct-only v1 pairing link encoding/decoding, browser pairing links, and
//! deterministic 6-digit out-of-band verification codes matching
//! `src/shared/remote/pairing.ts` and `src/shared/remote/pair-links.ts`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

use crate::desktop::account::vault::{zero_bytes, zero_string};
use crate::transport::channel::{HANDSHAKE_HASH_LEN, KEY_LEN, PSK_LEN};

use super::super::parse::{DirectAddress, address_text, sanitize_str};

pub(super) const DIRECT_PAIRING_VERSION: u8 = 1;
pub(super) const PAIRING_URL: &str = "https://kettu.sh/pair";
pub(super) const BROWSER_PAIRING_PATH: &str = "/pair";
pub(super) const MAX_PAIRING_ADDRESSES: usize = 16;

const HEADER_BYTES: usize = 1 + KEY_LEN + PSK_LEN;
const MAX_HOST_BYTES: usize = 253;
const PAIRING_CODE_CONTEXT: &[u8] = b"kettu-link-pair-code/1";

#[derive(Clone, PartialEq, Eq)]
pub(super) struct DirectBrowserLink {
    pub(super) kind: &'static str,
    pub(super) label: String,
    pub(super) origin: String,
    pub(super) link: String,
}

impl Drop for DirectBrowserLink {
    fn drop(&mut self) {
        zero_string(&mut self.link);
    }
}

impl std::fmt::Debug for DirectBrowserLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectBrowserLink")
            .field("kind", &self.kind)
            .field("label", &self.label)
            .field("origin", &self.origin)
            .field("link", &"<redacted>")
            .finish()
    }
}

fn is_pairing_host_chars(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= MAX_HOST_BYTES
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'_' | b'-'))
}

/// Encodes a direct-only v1 pairing payload into base64url (without padding), matching
/// `encodePairing` in `src/shared/remote/pairing.ts`.
pub(super) fn encode_direct_pairing(
    host_key: &[u8; KEY_LEN],
    secret: &[u8; PSK_LEN],
    addresses: &[DirectAddress],
) -> Result<String, &'static str> {
    let mut bytes =
        Vec::with_capacity(HEADER_BYTES + addresses.len().min(MAX_PAIRING_ADDRESSES) * 20);
    bytes.push(DIRECT_PAIRING_VERSION);
    bytes.extend_from_slice(host_key);
    bytes.extend_from_slice(secret);

    for addr in addresses.iter().take(MAX_PAIRING_ADDRESSES) {
        if !is_pairing_host_chars(&addr.host) || addr.port == 0 {
            zero_bytes(&mut bytes);
            return Err("invalid_request");
        }
        let host_bytes = addr.host.as_bytes();
        bytes.push(host_bytes.len() as u8);
        bytes.extend_from_slice(host_bytes);
        bytes.extend_from_slice(&addr.port.to_be_bytes());
    }

    let encoded = URL_SAFE_NO_PAD.encode(&bytes);
    zero_bytes(&mut bytes);
    Ok(encoded)
}

/// Builds the direct-only v1 pairing link (`https://kettu.sh/pair#<base64url>`).
pub(super) fn direct_pairing_link(
    host_key: &[u8; KEY_LEN],
    secret: &[u8; PSK_LEN],
    addresses: &[DirectAddress],
) -> Result<String, &'static str> {
    let mut encoded = encode_direct_pairing(host_key, secret, addresses)?;
    let link = format!("{PAIRING_URL}#{encoded}");
    zero_string(&mut encoded);
    Ok(link)
}

/// Validates that `link` is a well-formed direct-only v1 `https://kettu.sh/pair#...` link.
pub(super) fn validate_direct_pairing_link(link: &str) -> bool {
    let Some((prefix, fragment)) = link.split_once('#') else {
        return false;
    };
    if prefix != PAIRING_URL || fragment.is_empty() || fragment.len() % 4 == 1 {
        return false;
    }
    if !fragment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return false;
    }
    let Ok(mut bytes) = URL_SAFE_NO_PAD.decode(fragment.as_bytes()) else {
        return false;
    };
    let valid = (|| {
        if bytes.len() < HEADER_BYTES || bytes[0] != DIRECT_PAIRING_VERSION {
            return false;
        }
        let mut offset = HEADER_BYTES;
        let mut count = 0usize;
        while offset < bytes.len() {
            let len = bytes[offset] as usize;
            if len == 0 || offset + 1 + len + 2 > bytes.len() {
                return false;
            }
            let Ok(host) = std::str::from_utf8(&bytes[offset + 1..offset + 1 + len]) else {
                return false;
            };
            offset += 1 + len;
            let port = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]);
            offset += 2;
            if !is_pairing_host_chars(host) || port == 0 || count >= MAX_PAIRING_ADDRESSES {
                return false;
            }
            count += 1;
        }
        true
    })();
    zero_bytes(&mut bytes);
    valid
}

/// Builds direct HTTP browser pairing links when direct web client serving is enabled.
/// Matches `browserPairingLink` / `browserLinks` for direct-only hosts.
pub(super) fn direct_browser_links(
    host_key: &[u8; KEY_LEN],
    secret: &[u8; PSK_LEN],
    addresses: &[DirectAddress],
    direct_web: bool,
) -> Vec<DirectBrowserLink> {
    if !direct_web {
        return Vec::new();
    }
    let Ok(mut encoded) = encode_direct_pairing(host_key, secret, addresses) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for addr in addresses.iter().take(MAX_PAIRING_ADDRESSES) {
        if addr.host.contains('%') || !is_pairing_host_chars(&addr.host) || addr.port == 0 {
            continue;
        }
        let host_url = if addr.host.contains(':') {
            format!("[{}]", addr.host)
        } else {
            addr.host.clone()
        };
        let origin = if addr.port == 80 {
            format!("http://{host_url}")
        } else {
            format!("http://{host_url}:{}", addr.port)
        };
        let link = format!(
            "http://{host_url}:{}{BROWSER_PAIRING_PATH}#{encoded}",
            addr.port
        );
        let label = sanitize_str(&address_text(addr), 180).unwrap_or_else(|| host_url.clone());
        out.push(DirectBrowserLink {
            kind: "direct",
            label,
            origin,
            link,
        });
    }
    zero_string(&mut encoded);
    out
}

/// Derives the deterministic 6-digit out-of-band verification code from a completed
/// Noise `IKpsk1` handshake hash, matching `pairingCode` in `src/shared/remote/pairing.ts`:
///   digest = SHA-256("kettu-link-pair-code/1" || handshake_hash)
///   code   = format!("{:06}", u32::from_be_bytes(digest[0..4]) % 1_000_000)
pub(super) fn pairing_verification_code(handshake_hash: &[u8; HANDSHAKE_HASH_LEN]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(PAIRING_CODE_CONTEXT);
    hasher.update(handshake_hash);
    let digest = hasher.finalize();
    let number = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    format!("{:06}", number % 1_000_000)
}
