//! Raw RFC 1951 DEFLATE compression and bounded decompression for Kettu's remote
//! channels and streamed responses.
//!
//! All operations run asynchronously on N-API's libuv worker pool via `AsyncTask`
//! so large payloads never block the Node.js event loop. Decompression enforces a
//! strict caller-provided output byte bound to stop zip bombs without unbounded
//! allocation.

use std::io::Write;

use flate2::write::DeflateEncoder;
use flate2::{Compression, Decompress, FlushDecompress, Status};
use napi::Status as NapiStatus;
use napi::bindgen_prelude::{AsyncTask, Env, Error, Result, Task, Uint8Array};
use napi_derive::napi;

const MAX_CODEC_BYTES: usize = 64 * 1024 * 1024;
const INFLATE_CHUNK_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodecError {
    InputTooLarge,
    OutputLimitInvalid,
    DeflateFailed,
    Corrupt,
}

fn to_napi_error(error: CodecError) -> Error {
    // Prefix payload/codec failures so TS bridges can distinguish them from
    // missing or broken native bindings without leaking payload bytes.
    match error {
        CodecError::InputTooLarge => Error::new(
            NapiStatus::InvalidArg,
            "CODEC: Raw deflate input exceeds limit",
        ),
        CodecError::OutputLimitInvalid => Error::new(
            NapiStatus::InvalidArg,
            "CODEC: Invalid inflate output limit",
        ),
        CodecError::DeflateFailed => Error::from_reason("CODEC: Raw deflate compression failed"),
        CodecError::Corrupt => Error::from_reason("CODEC: Invalid raw deflate payload"),
    }
}

fn deflate_raw_bytes(input: &[u8]) -> std::result::Result<Vec<u8>, CodecError> {
    if input.len() > MAX_CODEC_BYTES {
        return Err(CodecError::InputTooLarge);
    }
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(input)
        .map_err(|_| CodecError::DeflateFailed)?;
    encoder.finish().map_err(|_| CodecError::DeflateFailed)
}

fn inflate_raw_bytes(
    input: &[u8],
    limit: usize,
) -> std::result::Result<Option<Vec<u8>>, CodecError> {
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

pub struct DeflateRawTask {
    input: Uint8Array,
}

impl Task for DeflateRawTask {
    type Output = Vec<u8>;
    type JsValue = Uint8Array;

    fn compute(&mut self) -> Result<Self::Output> {
        deflate_raw_bytes(&self.input).map_err(to_napi_error)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(Uint8Array::new(output))
    }
}

pub struct InflateRawTask {
    input: Uint8Array,
    max_output_bytes: usize,
}

impl Task for InflateRawTask {
    type Output = Option<Vec<u8>>;
    type JsValue = Option<Uint8Array>;

    fn compute(&mut self) -> Result<Self::Output> {
        inflate_raw_bytes(&self.input, self.max_output_bytes).map_err(to_napi_error)
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.map(Uint8Array::new))
    }
}

#[napi]
pub fn deflate_raw(input: Uint8Array) -> AsyncTask<DeflateRawTask> {
    AsyncTask::new(DeflateRawTask { input })
}

#[napi]
pub fn inflate_raw(input: Uint8Array, max_output_bytes: u32) -> AsyncTask<InflateRawTask> {
    AsyncTask::new(InflateRawTask {
        input,
        max_output_bytes: max_output_bytes as usize,
    })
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

        // 1 MiB of zeros compresses well below 2 KiB and must fail closed as None.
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

        let payload = "hello kettu remote channel ".repeat(100);
        let compressed = deflate_raw_bytes(payload.as_bytes()).unwrap();
        assert!(compressed.len() > 4);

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

    #[test]
    fn validates_configured_bounds_and_tasks_are_send() {
        assert_eq!(
            inflate_raw_bytes(&[0x03, 0x00], MAX_CODEC_BYTES + 1),
            Err(CodecError::OutputLimitInvalid)
        );

        fn assert_send<T: Send>() {}
        assert_send::<DeflateRawTask>();
        assert_send::<InflateRawTask>();
    }
}
