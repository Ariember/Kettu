//! Raw RFC 1951 DEFLATE compression and bounded decompression for Kettu's remote
//! channels and streamed responses.
//!
//! Decompression enforces a strict caller-provided output byte bound to stop zip
//! bombs without unbounded allocation.

use std::io::Write;

use flate2::write::DeflateEncoder;
use flate2::{Compression, Decompress, FlushDecompress, Status};

pub const MAX_CODEC_BYTES: usize = 64 * 1024 * 1024;
const INFLATE_CHUNK_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecError {
    InputTooLarge,
    OutputLimitInvalid,
    DeflateFailed,
    Corrupt,
}

impl CodecError {
    /// Returns the prefixed diagnostic message surfaced to host bridges without
    /// leaking payload bytes.
    pub const fn message(self) -> &'static str {
        match self {
            Self::InputTooLarge => "CODEC: Raw deflate input exceeds limit",
            Self::OutputLimitInvalid => "CODEC: Invalid inflate output limit",
            Self::DeflateFailed => "CODEC: Raw deflate compression failed",
            Self::Corrupt => "CODEC: Invalid raw deflate payload",
        }
    }

    pub const fn is_invalid_arg(self) -> bool {
        matches!(self, Self::InputTooLarge | Self::OutputLimitInvalid)
    }
}

/// Compresses `input` with raw RFC 1951 DEFLATE (bounded to [`MAX_CODEC_BYTES`]).
pub fn deflate_raw_bytes(input: &[u8]) -> Result<Vec<u8>, CodecError> {
    if input.len() > MAX_CODEC_BYTES {
        return Err(CodecError::InputTooLarge);
    }
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(input)
        .map_err(|_| CodecError::DeflateFailed)?;
    encoder.finish().map_err(|_| CodecError::DeflateFailed)
}

/// Decompresses raw RFC 1951 DEFLATE bytes with an exact output byte limit.
///
/// Returns `Ok(None)` when the inflated output would exceed `limit` (stopping zip
/// bombs without unbounded allocation) and `Err(CodecError::Corrupt)` on malformed,
/// truncated, or trailing-garbage streams.
pub fn inflate_raw_bytes(input: &[u8], limit: usize) -> Result<Option<Vec<u8>>, CodecError> {
    if limit > MAX_CODEC_BYTES {
        return Err(CodecError::OutputLimitInvalid);
    }
    if input.len() > MAX_CODEC_BYTES {
        return Err(CodecError::InputTooLarge);
    }
    if input.is_empty() {
        return Err(CodecError::Corrupt);
    }

    let mut decompressor = Decompress::new(false);
    let mut out = Vec::new();
    let mut in_pos = 0usize;
    let mut scratch = [0u8; INFLATE_CHUNK_BYTES];

    loop {
        let before_in = decompressor.total_in();
        let before_out = decompressor.total_out();
        // Probe at most one byte past `limit` so overflow is detected immediately
        // without allocating past `limit` in `out`.
        let max_step = (limit - out.len()).saturating_add(1).min(scratch.len());
        let status = decompressor
            .decompress(
                &input[in_pos..],
                &mut scratch[..max_step],
                FlushDecompress::None,
            )
            .map_err(|_| CodecError::Corrupt)?;
        let consumed = usize::try_from(decompressor.total_in().saturating_sub(before_in))
            .map_err(|_| CodecError::Corrupt)?;
        let produced = usize::try_from(decompressor.total_out().saturating_sub(before_out))
            .map_err(|_| CodecError::Corrupt)?;
        in_pos = in_pos.saturating_add(consumed);

        if out.len().saturating_add(produced) > limit {
            return Ok(None);
        }
        if produced > 0 {
            out.extend_from_slice(&scratch[..produced]);
        }

        match status {
            Status::StreamEnd => {
                if in_pos != input.len() {
                    return Err(CodecError::Corrupt);
                }
                return Ok(Some(out));
            }
            Status::Ok | Status::BufError => {
                if consumed == 0 && produced == 0 {
                    return Err(CodecError::Corrupt);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern_bytes(len: usize) -> Vec<u8> {
        (0..len).map(|i| ((i * 37 + 13) & 0xff) as u8).collect()
    }

    #[test]
    fn round_trips_empty_json_and_large_binary_payloads() {
        let payloads = [
            Vec::new(),
            format!(
                "{{\"type\":\"session.patches\",\"body\":\"{}\"}}",
                "alpha-beta-gamma-0123456789\n".repeat(4_000)
            )
            .into_bytes(),
            pattern_bytes(96 * 1024),
        ];

        for payload in payloads {
            let deflated = deflate_raw_bytes(&payload).unwrap();
            let inflated = inflate_raw_bytes(&deflated, payload.len())
                .unwrap()
                .expect("payload within exact limit should inflate");
            assert_eq!(inflated, payload);
        }
    }

    #[test]
    fn enforces_exact_limits_and_stops_zip_bombs() {
        let empty_compressed = deflate_raw_bytes(&[]).unwrap();
        assert_eq!(
            inflate_raw_bytes(&empty_compressed, 0).unwrap(),
            Some(Vec::new())
        );

        let exact = vec![b'a'; 256];
        let compressed = deflate_raw_bytes(&exact).unwrap();
        assert_eq!(inflate_raw_bytes(&compressed, 256).unwrap(), Some(exact));
        assert_eq!(inflate_raw_bytes(&compressed, 255).unwrap(), None);
        assert_eq!(inflate_raw_bytes(&compressed, 0).unwrap(), None);

        let bomb = deflate_raw_bytes(&vec![0u8; 1024 * 1024]).unwrap();
        assert!(bomb.len() < 2048);
        assert_eq!(inflate_raw_bytes(&bomb, 4096).unwrap(), None);
    }

    #[test]
    fn rejects_empty_corrupt_truncated_and_trailing_garbage_inputs() {
        assert_eq!(inflate_raw_bytes(&[], 1024), Err(CodecError::Corrupt));
        assert_eq!(
            inflate_raw_bytes(&[0xff, 0xff, 0xff, 0xff], 1024),
            Err(CodecError::Corrupt)
        );
        assert_eq!(
            inflate_raw_bytes(&[0x03, 0x00], MAX_CODEC_BYTES + 1),
            Err(CodecError::OutputLimitInvalid)
        );

        let payload = "hello kettu remote channel ".repeat(100);
        let compressed = deflate_raw_bytes(payload.as_bytes()).unwrap();
        for cut in [1, compressed.len() / 2, compressed.len() - 1] {
            assert_eq!(
                inflate_raw_bytes(&compressed[..cut], 16 * 1024),
                Err(CodecError::Corrupt)
            );
        }

        let mut trailing = compressed;
        trailing.extend_from_slice(&[0xde, 0xad]);
        assert_eq!(
            inflate_raw_bytes(&trailing, 16 * 1024),
            Err(CodecError::Corrupt)
        );
    }
}
