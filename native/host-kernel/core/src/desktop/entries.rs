//! Bounded decoding shared by transcript replay and indexed search.
use std::io::Read;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::bufread::MultiGzDecoder;
use rusqlite::types::ValueRef;

const FAILED: &str = "request_failed";
const MAX_BYTES: usize = 16 * 1024 * 1024;
pub(super) const ENTRY_GZIP_PREFIX: &str = "KTGZ:";

fn read_text(input: impl Read) -> Result<String, &'static str> {
    let mut out = Vec::new();
    input
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| FAILED)?;
    if out.is_empty() || out.len() > MAX_BYTES {
        return Err(FAILED);
    }
    String::from_utf8(out).map_err(|_| FAILED)
}

// A non-null compressed column is authoritative, including when it is
// corrupt. Never substitute the empty placeholder in the legacy column.
pub(super) fn decode_entry_row(
    raw: &str,
    compressed: Option<&[u8]>,
) -> Result<String, &'static str> {
    if let Some(bytes) = compressed {
        if bytes.is_empty() || bytes.len() > MAX_BYTES {
            return Err(FAILED);
        }
        let mut decoder = zstd::stream::read::Decoder::with_buffer(bytes).map_err(|_| FAILED)?;
        decoder.window_log_max(24).map_err(|_| FAILED)?;
        return read_text(decoder);
    }
    let Some(payload) = raw.strip_prefix(ENTRY_GZIP_PREFIX) else {
        return Ok(raw.to_owned());
    };
    if payload.is_empty() || payload.len() > MAX_BYTES.div_ceil(3) * 4 {
        return Err(FAILED);
    }
    let compressed = STANDARD.decode(payload.as_bytes()).map_err(|_| FAILED)?;
    let mut decoder = MultiGzDecoder::new(compressed.as_slice());
    let text = read_text(&mut decoder)?;
    if !decoder.into_inner().is_empty() {
        return Err(FAILED);
    }
    Ok(text)
}

pub(super) fn read_column(
    row: &rusqlite::Row<'_>,
    column: usize,
    has_zstd: bool,
) -> Result<String, &'static str> {
    let bytes = if has_zstd {
        match row.get_ref(column + 1).map_err(|_| FAILED)? {
            ValueRef::Blob(bytes) => Some(bytes),
            ValueRef::Null => None,
            _ => return Err(FAILED),
        }
    } else {
        None
    };
    let raw = if bytes.is_some() {
        ""
    } else {
        row.get_ref(column)
            .map_err(|_| FAILED)?
            .as_str()
            .map_err(|_| FAILED)?
    };
    decode_entry_row(raw, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zstd_never_substitutes_legacy_text_for_a_bad_compressed_row() {
        let encoded = zstd::stream::encode_all("\u{4f1a}\u{8a71}".as_bytes(), 1).unwrap();
        assert_eq!(
            decode_entry_row("stale", Some(&encoded)).unwrap(),
            "\u{4f1a}\u{8a71}"
        );
        assert_eq!(
            decode_entry_row("stale", Some(&encoded[..encoded.len() - 1])),
            Err(FAILED)
        );
        let invalid = zstd::stream::encode_all(&[255u8][..], 1).unwrap();
        assert_eq!(decode_entry_row("placeholder", Some(&invalid)), Err(FAILED));
        let oversized =
            zstd::stream::encode_all(std::io::repeat(65).take(MAX_BYTES as u64 + 1), 1).unwrap();
        assert_eq!(decode_entry_row("", Some(&oversized)), Err(FAILED));
        assert_eq!(decode_entry_row("KTGZ:!!!bad!!!", None), Err(FAILED));
    }
}
