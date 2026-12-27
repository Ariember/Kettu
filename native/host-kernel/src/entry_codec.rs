//! Transparent KTGZ (`KTGZ:` + standard base64 of RFC 1952 gzip) codec for
//! thread database entries.

use crate::js_text::utf16_len;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::Compression;
use flate2::bufread::MultiGzDecoder;
use flate2::write::GzEncoder;
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;
use std::io::{Read, Write};

const ENTRY_GZIP_PREFIX: &str = "KTGZ:";
// Matches COMPRESS_ENTRY_MIN_CHARS in JS (UTF-16 code units, SQLite's 4 KiB page size).
const COMPRESS_ENTRY_MIN_UTF16_UNITS: usize = 4 * 1024;
const COMPRESS_ENTRY_MAX_RATIO: f64 = 0.85;
const COMPRESS_GZIP_LEVEL: u32 = 3;
// V8 limits string length in UTF-16 units. A single unit may need three
// UTF-8 bytes. A byte cap of the same size would reject valid CJK histories.
const MAX_STRING_UNITS: usize = (1 << 29) - 24;
const MAX_DECOMPRESSED_BYTES: usize = MAX_STRING_UNITS * 3;

fn encode_entry_json_inner(json: &str) -> std::io::Result<Option<String>> {
    let original_utf16_len = utf16_len(json);
    if original_utf16_len < COMPRESS_ENTRY_MIN_UTF16_UNITS {
        return Ok(None);
    }

    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(COMPRESS_GZIP_LEVEL));
    encoder.write_all(json.as_bytes())?;
    let compressed = encoder.finish()?;

    let Some(base64_len) = base64::encoded_len(compressed.len(), true) else {
        return Ok(None);
    };
    let Some(encoded_len) = ENTRY_GZIP_PREFIX.len().checked_add(base64_len) else {
        return Ok(None);
    };
    if (encoded_len as f64) >= (original_utf16_len as f64) * COMPRESS_ENTRY_MAX_RATIO {
        return Ok(None);
    }

    let mut encoded = String::with_capacity(encoded_len);
    encoded.push_str(ENTRY_GZIP_PREFIX);
    STANDARD.encode_string(&compressed, &mut encoded);
    debug_assert_eq!(encoded.len(), encoded_len);
    Ok(Some(encoded))
}

fn decode_entry_json_inner(raw: String) -> Option<String> {
    let Some(payload) = raw.strip_prefix(ENTRY_GZIP_PREFIX) else {
        return Some(raw);
    };
    if payload.is_empty() {
        return None;
    }

    let compressed = STANDARD.decode(payload.as_bytes()).ok()?;
    if compressed.is_empty() {
        return None;
    }

    let mut decoder = MultiGzDecoder::new(compressed.as_slice());
    let mut decompressed = Vec::new();
    (&mut decoder)
        .take((MAX_DECOMPRESSED_BYTES as u64) + 1)
        .read_to_end(&mut decompressed)
        .ok()?;
    if decompressed.len() > MAX_DECOMPRESSED_BYTES || !decoder.into_inner().is_empty() {
        return None;
    }

    let json = String::from_utf8(decompressed).ok()?;
    (json.len() <= MAX_STRING_UNITS || utf16_len(&json) <= MAX_STRING_UNITS).then_some(json)
}

/// Compresses a thread entry JSON string into `KTGZ:<base64>` when its UTF-16 length meets the
/// minimum threshold and the ASCII encoded length is strictly below 85% of the original UTF-16
/// length. Returns `None` when the entry should remain stored as plaintext JSON.
#[napi]
pub fn encode_entry_json(json: String) -> Result<Option<String>> {
    compress_entry(&json)
}

pub(crate) fn compress_entry(json: &str) -> Result<Option<String>> {
    encode_entry_json_inner(json).map_err(|_| Error::from_reason("Failed to compress thread entry"))
}

/// Decodes a `KTGZ:<base64>` thread entry back to UTF-8 JSON, passing non-KTGZ plaintext rows
/// through unchanged and returning `None` on malformed, truncated, or non-UTF-8 payloads without
/// exposing entry content.
#[napi]
pub fn decode_entry_json(raw: String) -> Option<String> {
    decode_entry_json_inner(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::GzBuilder;

    fn gzip_bytes(data: &[u8], level: u32) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::new(level));
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    fn ktgz_from_bytes(compressed: &[u8]) -> String {
        format!("{ENTRY_GZIP_PREFIX}{}", STANDARD.encode(compressed))
    }

    #[test]
    fn round_trips_large_ascii_and_unicode_entries() {
        let ascii = format!(
            "{{\"kind\":\"tool\",\"text\":\"{}\"}}",
            "BUILD_LOG_LINE_0123456789\n".repeat(300)
        );
        let encoded = encode_entry_json_inner(&ascii)
            .unwrap()
            .expect("compressible ASCII entry should encode");
        assert!(encoded.starts_with(ENTRY_GZIP_PREFIX));
        assert!((encoded.len() as f64) < (utf16_len(&ascii) as f64) * COMPRESS_ENTRY_MAX_RATIO);
        assert_eq!(decode_entry_json_inner(encoded), Some(ascii));

        let unicode = format!(
            "{{\"kind\":\"agent\",\"markdown\":\"{}\"}}",
            "Chinese CJK and emoji payload \u{4E2D}\u{6587}\u{1F600}\n".repeat(300)
        );
        let encoded_unicode = encode_entry_json_inner(&unicode)
            .unwrap()
            .expect("compressible Unicode entry should encode");
        assert!(encoded_unicode.starts_with(ENTRY_GZIP_PREFIX));
        assert_eq!(decode_entry_json_inner(encoded_unicode), Some(unicode));
    }

    #[test]
    fn enforces_utf16_minimum_length_threshold() {
        assert_eq!(encode_entry_json_inner("").unwrap(), None);
        assert_eq!(
            encode_entry_json_inner(&"a".repeat(COMPRESS_ENTRY_MIN_UTF16_UNITS - 1)).unwrap(),
            None
        );

        let exact_ascii = "a".repeat(COMPRESS_ENTRY_MIN_UTF16_UNITS);
        let encoded_ascii = encode_entry_json_inner(&exact_ascii)
            .unwrap()
            .expect("4096 ASCII UTF-16 units should compress");
        assert_eq!(decode_entry_json_inner(encoded_ascii), Some(exact_ascii));

        // 3000 CJK chars take 9000 UTF-8 bytes but only 3000 UTF-16 code units (< 4096).
        let cjk_under_limit = "\u{4E2D}".repeat(3000);
        assert!(cjk_under_limit.len() > COMPRESS_ENTRY_MIN_UTF16_UNITS);
        assert_eq!(utf16_len(&cjk_under_limit), 3000);
        assert_eq!(encode_entry_json_inner(&cjk_under_limit).unwrap(), None);

        // Supplementary-plane chars count as 2 UTF-16 code units each.
        let emoji_under = "\u{1F600}".repeat(2047);
        assert_eq!(utf16_len(&emoji_under), 4094);
        assert_eq!(encode_entry_json_inner(&emoji_under).unwrap(), None);

        let emoji_exact = "\u{1F600}".repeat(2048);
        assert_eq!(utf16_len(&emoji_exact), COMPRESS_ENTRY_MIN_UTF16_UNITS);
        let encoded_emoji = encode_entry_json_inner(&emoji_exact)
            .unwrap()
            .expect("2048 surrogate pairs equal 4096 UTF-16 units and should compress");
        assert_eq!(decode_entry_json_inner(encoded_emoji), Some(emoji_exact));
    }

    #[test]
    fn enforces_utf16_savings_ratio_guard() {
        let mut seed = 0x1234_5678_u32;
        let mut raw = vec![0_u8; 4_500];
        for byte in &mut raw {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (seed >> 24) as u8;
        }
        let incompressible_ascii = STANDARD.encode(&raw);
        assert!(utf16_len(&incompressible_ascii) >= COMPRESS_ENTRY_MIN_UTF16_UNITS);
        assert_eq!(
            encode_entry_json_inner(&incompressible_ascii).unwrap(),
            None
        );

        // Pseudo-random CJK string whose base64(gzip(utf8)) length is < 85% of UTF-8 byte length
        // yet >= 85% of UTF-16 code unit length; must stay uncompressed.
        let mut cjk_seed = 0x9E37_79B9_u32;
        let mut cjk = String::with_capacity(4_200 * 3);
        for _ in 0..4_200 {
            cjk_seed = cjk_seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let ch = char::from_u32(0x4E00 + ((cjk_seed >> 22) & 0x3FF)).unwrap();
            cjk.push(ch);
        }
        let compressed = gzip_bytes(cjk.as_bytes(), COMPRESS_GZIP_LEVEL);
        let encoded_len = ENTRY_GZIP_PREFIX.len() + STANDARD.encode(&compressed).len();
        assert!((encoded_len as f64) < (cjk.len() as f64) * COMPRESS_ENTRY_MAX_RATIO);
        assert!((encoded_len as f64) >= (utf16_len(&cjk) as f64) * COMPRESS_ENTRY_MAX_RATIO);
        assert_eq!(encode_entry_json_inner(&cjk).unwrap(), None);
    }

    #[test]
    fn decodes_plaintext_legacy_gzip_headers_and_multi_member_streams() {
        let plaintext = r#"{"kind":"user","id":"u-1","content":[]}"#.to_string();
        assert_eq!(decode_entry_json_inner(plaintext.clone()), Some(plaintext));

        // Explicit RFC 1952 header with filename/mtime and different compression level.
        let payload = r#"{"kind":"agent","markdown":"legacy gzip payload"}"#;
        let mut builder = GzBuilder::new()
            .filename("legacy.json")
            .mtime(1_700_000_000)
            .write(Vec::new(), Compression::best());
        builder.write_all(payload.as_bytes()).unwrap();
        let legacy_gz = builder.finish().unwrap();
        assert_eq!(
            decode_entry_json_inner(ktgz_from_bytes(&legacy_gz)),
            Some(payload.to_string())
        );

        // Concatenated RFC 1952 multi-member gzip stream (matches node:zlib gunzipSync).
        let mut multi = gzip_bytes(br#"{"part":"#, 3);
        multi.extend_from_slice(&gzip_bytes(br#""two"}"#, 6));
        assert_eq!(
            decode_entry_json_inner(ktgz_from_bytes(&multi)),
            Some(r#"{"part":"two"}"#.to_string())
        );

        // Valid gzip stream of an empty payload.
        let empty_gz = gzip_bytes(b"", 3);
        assert_eq!(
            decode_entry_json_inner(ktgz_from_bytes(&empty_gz)),
            Some(String::new())
        );
    }

    #[test]
    fn rejects_corrupted_truncated_trailing_garbage_and_non_utf8_payloads() {
        assert_eq!(decode_entry_json_inner(ENTRY_GZIP_PREFIX.to_string()), None);
        assert_eq!(
            decode_entry_json_inner(format!("{ENTRY_GZIP_PREFIX}!!!not-base64!!!")),
            None
        );
        assert_eq!(
            decode_entry_json_inner(format!("{ENTRY_GZIP_PREFIX}H4sI")),
            None
        );

        let sample = format!("{{\"text\":\"{}\"}}", "sample-line\n".repeat(500));
        let valid_encoded = encode_entry_json_inner(&sample).unwrap().unwrap();
        let valid_gz = STANDARD
            .decode(&valid_encoded[ENTRY_GZIP_PREFIX.len()..])
            .unwrap();

        // Truncation of base64 text and of gzip bytes at header, body, and CRC/ISIZE trailer.
        assert_eq!(
            decode_entry_json_inner(valid_encoded[..valid_encoded.len() - 1].to_string()),
            None
        );
        assert_eq!(
            decode_entry_json_inner(valid_encoded[..ENTRY_GZIP_PREFIX.len() + 12].to_string()),
            None
        );
        for cut in [
            1,
            5,
            10,
            valid_gz.len() / 2,
            valid_gz.len() - 4,
            valid_gz.len() - 1,
        ] {
            assert_eq!(
                decode_entry_json_inner(ktgz_from_bytes(&valid_gz[..cut])),
                None
            );
        }

        // Bit flip in compressed deflate body.
        let mut flipped_body = valid_gz.clone();
        let mid = flipped_body.len() / 2;
        flipped_body[mid] ^= 0xFF;
        assert_eq!(
            decode_entry_json_inner(ktgz_from_bytes(&flipped_body)),
            None
        );

        // Bit flip in trailing CRC32 / ISIZE.
        let mut flipped_trailer = valid_gz.clone();
        let last = flipped_trailer.len() - 1;
        flipped_trailer[last] ^= 0x01;
        assert_eq!(
            decode_entry_json_inner(ktgz_from_bytes(&flipped_trailer)),
            None
        );

        // Trailing non-gzip garbage after a valid member.
        let mut with_trailing = valid_gz;
        with_trailing.extend_from_slice(b"trailing-garbage");
        assert_eq!(
            decode_entry_json_inner(ktgz_from_bytes(&with_trailing)),
            None
        );

        // Valid gzip containing invalid UTF-8 bytes.
        let non_utf8_gz = gzip_bytes(&[0xFF, 0xFE, 0x80, 0x81], 3);
        assert_eq!(decode_entry_json_inner(ktgz_from_bytes(&non_utf8_gz)), None);
    }
}
