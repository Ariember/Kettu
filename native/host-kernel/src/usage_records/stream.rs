//! Bounded streaming reader for plain `.jsonl` and zstd-compressed `.jsonl.zst` logs.
//! Performs single-pass cursor tail validation + line framing on Tokio's blocking pool,
//! and exposes `NativeZstdStream` for streaming `.zst` sources in `lines.ts`.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::sync::Mutex as AsyncMutex;
use zstd::stream::read::Decoder as ZstdDecoder;

use crate::host_paths::open_nonblocking_readonly;
use crate::usage_lines::{
    ByteLineFramer, MAX_SAFE_OFFSET, TAIL_BYTES, TailRing, parse_start_offset,
};
use crate::usage_records::common::{UsageError, file_mtime_ns, sha1_u32_be};

/// Default decompression cap (1 GiB), matching `MAX_INFLATED` in `lines.ts`.
pub(crate) const DEFAULT_MAX_INFLATED: u64 = 1u64 << 30;
/// Cap zstd decompression window at 128 MiB (2^27, libzstd's default limit) to prevent OOM
/// from crafted frame headers declaring huge window sizes.
const MAX_ZSTD_WINDOW_LOG: u32 = 27;
const READ_CHUNK_BYTES: usize = 256 * 1024;
const DEFAULT_ZSTD_CHUNK_BYTES: usize = 256 * 1024;
const MAX_ZSTD_CHUNK_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub(crate) struct OpenedFileMeta {
    pub(crate) size: u64,
    pub(crate) mtime_ns: i128,
    pub(crate) fallback_at_ms: i64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct StreamScanSummary {
    pub(crate) meta: OpenedFileMeta,
    pub(crate) resumed: bool,
    pub(crate) offset: u64,
    pub(crate) tail: Option<u32>,
    pub(crate) cut: bool,
}

pub(crate) fn parse_max_inflated(raw: Option<f64>) -> std::result::Result<u64, UsageError> {
    let Some(val) = raw else {
        return Ok(DEFAULT_MAX_INFLATED);
    };
    if !val.is_finite() || val < 0.0 || val.fract() != 0.0 || val > MAX_SAFE_OFFSET as f64 {
        return Err(UsageError::InvalidArg(
            "Invalid maximum inflated byte limit".to_string(),
        ));
    }
    Ok(val as u64)
}

pub(crate) fn parse_optional_cursor(
    offset: Option<f64>,
    tail: Option<u32>,
) -> std::result::Result<Option<(u64, u32)>, UsageError> {
    match (offset, tail) {
        (Some(off), Some(hash)) => {
            let parsed = parse_start_offset(off)?;
            if parsed == 0 {
                Ok(None)
            } else {
                Ok(Some((parsed, hash)))
            }
        }
        (Some(off), None) => {
            let _ = parse_start_offset(off)?;
            Ok(None)
        }
        (None, _) => Ok(None),
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> std::result::Result<(), UsageError> {
    if cancelled.load(Ordering::Acquire) {
        Err(UsageError::Cancelled)
    } else {
        Ok(())
    }
}

fn open_regular_file(path: &str) -> std::result::Result<(File, OpenedFileMeta), UsageError> {
    let file =
        open_nonblocking_readonly(Path::new(path)).map_err(|err| UsageError::from_io(&err))?;
    let meta = file.metadata().map_err(|err| UsageError::from_io(&err))?;
    if meta.is_dir() {
        return Err(UsageError::Io {
            code: "EISDIR",
            message: "illegal operation on a directory".to_string(),
        });
    }
    if !meta.is_file() {
        return Err(UsageError::Io {
            code: "EINVAL",
            message: "not a regular file".to_string(),
        });
    }
    let size = meta.len();
    if size > MAX_SAFE_OFFSET {
        return Err(UsageError::OffsetOverflow);
    }
    let mtime_ns = file_mtime_ns(&meta);
    let fallback_at_ms = (mtime_ns / 1_000_000) as i64;
    Ok((
        file,
        OpenedFileMeta {
            size,
            mtime_ns,
            fallback_at_ms,
        },
    ))
}

fn verify_plain_resume(
    file: &mut File,
    file_size: u64,
    cursor: Option<(u64, u32)>,
) -> std::result::Result<(bool, ByteLineFramer), UsageError> {
    if let Some((cursor_offset, expected_tail)) = cursor
        && cursor_offset > 0
        && cursor_offset <= file_size
    {
        let tail_start = cursor_offset.saturating_sub(TAIL_BYTES as u64);
        let tail_len = (cursor_offset - tail_start) as usize;
        file.seek(SeekFrom::Start(tail_start))
            .map_err(|err| UsageError::from_io(&err))?;
        let mut tail_buf = vec![0u8; tail_len];
        match file.read_exact(&mut tail_buf) {
            Ok(()) => {
                if sha1_u32_be(&[&tail_buf]) == expected_tail {
                    let mut ring = TailRing::new();
                    ring.push(&tail_buf);
                    return Ok((true, ByteLineFramer::with_tail(cursor_offset, ring)));
                }
            }
            // File was truncated between fstat and read: reset cleanly to offset 0.
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {}
            Err(err) => return Err(UsageError::from_io(&err)),
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|err| UsageError::from_io(&err))?;
    }
    Ok((false, ByteLineFramer::new(0)))
}

fn new_bounded_zstd_decoder(
    file: File,
) -> std::result::Result<ZstdDecoder<'static, BufReader<File>>, UsageError> {
    let buffered = BufReader::with_capacity(64 * 1024, file);
    let mut decoder = ZstdDecoder::with_buffer(buffered)
        .map_err(|_| UsageError::Processing("Could not initialize zstd decoder"))?;
    decoder
        .window_log_max(MAX_ZSTD_WINDOW_LOG)
        .map_err(|_| UsageError::Processing("Could not configure zstd window limit"))?;
    Ok(decoder)
}

fn read_zstd_chunk(
    decoder: &mut ZstdDecoder<'static, BufReader<File>>,
    buf: &mut [u8],
    inflated: &mut u64,
    max_inflated: u64,
    cut_at_limit: bool,
) -> std::result::Result<usize, UsageError> {
    if *inflated > max_inflated {
        return Ok(0);
    }
    // Bound each read so we inflate at most 1 byte beyond `max_inflated` to detect overflow.
    let remaining_plus_one = (max_inflated - *inflated).saturating_add(1);
    let cap = remaining_plus_one.min(buf.len() as u64) as usize;
    let n = decoder.read(&mut buf[..cap]).map_err(|err| {
        if err.raw_os_error().is_some() {
            UsageError::from_io(&err)
        } else {
            UsageError::Processing("Could not decompress zstd usage log")
        }
    })?;
    if n == 0 {
        return Ok(0);
    }
    let next = inflated
        .checked_add(n as u64)
        .ok_or(UsageError::InflateLimit(max_inflated))?;
    if next > max_inflated {
        if cut_at_limit {
            // Keep the overflow byte out of the line framer and end on the next read.
            *inflated = next;
            return Ok(n - 1);
        }
        return Err(UsageError::InflateLimit(max_inflated));
    }
    *inflated = next;
    Ok(n)
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum StreamEvent<'a> {
    Start { meta: OpenedFileMeta, resumed: bool },
    Line { bytes: &'a [u8], end: u64 },
    IncompleteTail(&'a [u8]),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogEnd {
    CompleteLines,
    IncludeTail,
    // Stop at the inflation cap and count complete lines up to that point.
    CutAtLimit,
}

/// Streams complete lines from a plain or `.zst` log file in a single pass when the
/// cursor tail matches, falling back to offset 0 when the file was truncated or rewritten.
///
/// Delivers `StreamEvent::Start` once the resume mode is known, followed by `StreamEvent::Line`
/// for each complete non-empty line (without `\n` or trailing `\r`), and optionally
/// `StreamEvent::IncompleteTail` when `LogEnd::IncludeTail` is requested and non-empty trailing
/// bytes exist at EOF.
pub(crate) fn stream_log_lines<F>(
    path: &str,
    cursor: Option<(u64, u32)>,
    max_inflated: u64,
    end: LogEnd,
    cancelled: &AtomicBool,
    mut on_event: F,
) -> std::result::Result<StreamScanSummary, UsageError>
where
    F: FnMut(StreamEvent<'_>) -> std::result::Result<(), UsageError>,
{
    let include_incomplete_tail = end == LogEnd::IncludeTail;
    let cut_at_limit = end == LogEnd::CutAtLimit;
    check_cancelled(cancelled)?;
    let (mut file, mut meta) = open_regular_file(path)?;

    if !path.ends_with(".zst") {
        let (resumed, mut framer) = verify_plain_resume(&mut file, meta.size, cursor)?;
        on_event(StreamEvent::Start { meta, resumed })?;

        let mut remaining = meta.size.saturating_sub(framer.offset());
        let mut buf = vec![0u8; READ_CHUNK_BYTES];
        while remaining > 0 {
            check_cancelled(cancelled)?;
            let to_read = (remaining as usize).min(buf.len());
            let n = file
                .read(&mut buf[..to_read])
                .map_err(|err| UsageError::from_io(&err))?;
            if n == 0 {
                break;
            }
            remaining -= n as u64;
            framer.push_chunk(&buf[..n], |bytes, end| {
                check_cancelled(cancelled)?;
                on_event(StreamEvent::Line { bytes, end })
            })?;
        }
        check_cancelled(cancelled)?;
        if include_incomplete_tail
            && let Some(tail) = framer.take_incomplete_tail()
            && !tail.is_empty()
        {
            on_event(StreamEvent::IncompleteTail(&tail))?;
        }
        let offset = framer.offset();
        let tail = if offset > 0 {
            let (a, b) = framer.tail_ring().as_slices();
            Some(sha1_u32_be(&[a, b]))
        } else {
            None
        };
        return Ok(StreamScanSummary {
            meta,
            resumed,
            offset,
            tail,
            cut: false,
        });
    }

    // Zstd streaming path (`.zst`).
    let mut decoder = new_bounded_zstd_decoder(file)?;
    let mut buf = vec![0u8; READ_CHUNK_BYTES];
    let mut inflated: u64 = 0;

    if let Some((cursor_offset, expected_tail)) = cursor
        && cursor_offset > 0
    {
        let mut skip_ring = TailRing::new();
        let mut pos: u64 = 0;
        let mut matched = false;
        let mut leftover: Option<(usize, usize)> = None;

        loop {
            check_cancelled(cancelled)?;
            let n = read_zstd_chunk(
                &mut decoder,
                &mut buf,
                &mut inflated,
                max_inflated,
                cut_at_limit,
            )?;
            if n == 0 {
                if pos == cursor_offset {
                    let (a, b) = skip_ring.as_slices();
                    matched = sha1_u32_be(&[a, b]) == expected_tail;
                }
                break;
            }
            let next_pos = pos.saturating_add(n as u64);
            if next_pos < cursor_offset {
                skip_ring.push(&buf[..n]);
                pos = next_pos;
                continue;
            }
            let split = (cursor_offset - pos) as usize;
            skip_ring.push(&buf[..split]);
            let (a, b) = skip_ring.as_slices();
            if sha1_u32_be(&[a, b]) == expected_tail {
                matched = true;
                if split < n {
                    leftover = Some((split, n));
                }
            }
            break;
        }

        if matched {
            let mut framer = ByteLineFramer::with_tail(cursor_offset, skip_ring);
            on_event(StreamEvent::Start {
                meta,
                resumed: true,
            })?;
            if let Some((from, to)) = leftover {
                framer.push_chunk(&buf[from..to], |bytes, end| {
                    check_cancelled(cancelled)?;
                    on_event(StreamEvent::Line { bytes, end })
                })?;
            }
            loop {
                check_cancelled(cancelled)?;
                let n = read_zstd_chunk(
                    &mut decoder,
                    &mut buf,
                    &mut inflated,
                    max_inflated,
                    cut_at_limit,
                )?;
                if n == 0 {
                    break;
                }
                framer.push_chunk(&buf[..n], |bytes, end| {
                    check_cancelled(cancelled)?;
                    on_event(StreamEvent::Line { bytes, end })
                })?;
            }
            check_cancelled(cancelled)?;
            if include_incomplete_tail
                && let Some(tail) = framer.take_incomplete_tail()
                && !tail.is_empty()
            {
                on_event(StreamEvent::IncompleteTail(&tail))?;
            }
            let offset = framer.offset();
            let tail = if offset > 0 {
                let (a, b) = framer.tail_ring().as_slices();
                Some(sha1_u32_be(&[a, b]))
            } else {
                None
            };
            return Ok(StreamScanSummary {
                meta,
                resumed: true,
                offset,
                tail,
                cut: inflated > max_inflated,
            });
        }

        // Tail mismatch or truncated compressed stream: reopen and refresh file metadata.
        drop(decoder);
        let (reopened, reopened_meta) = open_regular_file(path)?;
        meta = reopened_meta;
        decoder = new_bounded_zstd_decoder(reopened)?;
        inflated = 0;
    }

    let mut framer = ByteLineFramer::new(0);
    on_event(StreamEvent::Start {
        meta,
        resumed: false,
    })?;
    loop {
        check_cancelled(cancelled)?;
        let n = read_zstd_chunk(
            &mut decoder,
            &mut buf,
            &mut inflated,
            max_inflated,
            cut_at_limit,
        )?;
        if n == 0 {
            break;
        }
        framer.push_chunk(&buf[..n], |bytes, end| {
            check_cancelled(cancelled)?;
            on_event(StreamEvent::Line { bytes, end })
        })?;
    }
    check_cancelled(cancelled)?;
    if include_incomplete_tail
        && let Some(tail) = framer.take_incomplete_tail()
        && !tail.is_empty()
    {
        on_event(StreamEvent::IncompleteTail(&tail))?;
    }
    let offset = framer.offset();
    let tail = if offset > 0 {
        let (a, b) = framer.tail_ring().as_slices();
        Some(sha1_u32_be(&[a, b]))
    } else {
        None
    };
    Ok(StreamScanSummary {
        meta,
        resumed: false,
        offset,
        tail,
        cut: inflated > max_inflated,
    })
}

// ---------------------------------------------------------------------------
// Native streaming zstd reader for `lines.ts::zstdSource`
// ---------------------------------------------------------------------------

struct ZstdStreamState {
    decoder: ZstdDecoder<'static, BufReader<File>>,
    inflated: u64,
    max_inflated: u64,
    eof: bool,
}

impl ZstdStreamState {
    fn open(path: &str, max_inflated: u64) -> std::result::Result<Self, UsageError> {
        let (file, _) = open_regular_file(path)?;
        let decoder = new_bounded_zstd_decoder(file)?;
        Ok(Self {
            decoder,
            inflated: 0,
            max_inflated,
            eof: false,
        })
    }

    fn read_chunk(
        &mut self,
        max_bytes: usize,
        cancelled: &AtomicBool,
    ) -> std::result::Result<Option<Vec<u8>>, UsageError> {
        check_cancelled(cancelled)?;
        if self.eof {
            return Ok(None);
        }
        let mut buf = vec![0u8; max_bytes];
        let mut filled = 0;
        while filled < buf.len() {
            check_cancelled(cancelled)?;
            let n = read_zstd_chunk(
                &mut self.decoder,
                &mut buf[filled..],
                &mut self.inflated,
                self.max_inflated,
                false,
            )?;
            if n == 0 {
                self.eof = true;
                break;
            }
            filled += n;
            // Return promptly once a meaningful chunk is ready so JS consumers yield cleanly.
            if filled >= 64 * 1024 {
                break;
            }
        }
        if filled == 0 {
            Ok(None)
        } else {
            buf.truncate(filled);
            Ok(Some(buf))
        }
    }
}

struct ZstdStreamShared {
    state: AsyncMutex<Option<ZstdStreamState>>,
    cancelled: Arc<AtomicBool>,
}

impl ZstdStreamShared {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    async fn read_chunk(&self, max_bytes: Option<u32>) -> Result<Option<Buffer>> {
        let limit = match max_bytes {
            Some(0) => {
                return Err(
                    UsageError::InvalidArg("Invalid zstd chunk size".to_string()).into_napi(),
                );
            }
            Some(n) => (n as usize).min(MAX_ZSTD_CHUNK_BYTES),
            None => DEFAULT_ZSTD_CHUNK_BYTES,
        };
        if self.cancelled.load(Ordering::Acquire) {
            return Err(UsageError::Cancelled.into_napi());
        }
        let mut guard = self.state.lock().await;
        let Some(mut state) = guard.take() else {
            return Ok(None);
        };
        let cancel_clone = Arc::clone(&self.cancelled);
        let outcome = tokio::task::spawn_blocking(move || {
            let res = state.read_chunk(limit, &cancel_clone);
            (state, res)
        })
        .await;
        match outcome {
            Ok((state, Ok(Some(chunk)))) => {
                if !state.eof {
                    *guard = Some(state);
                }
                Ok(Some(Buffer::from(chunk)))
            }
            Ok((_, Ok(None))) => Ok(None),
            Ok((_, Err(err))) => {
                self.cancel();
                Err(err.into_napi())
            }
            Err(_) => {
                self.cancel();
                Err(Error::from_reason("USAGE_ERR:EIO:Zstd read task failed"))
            }
        }
    }

    async fn close(&self) -> Result<()> {
        self.cancel();
        let mut guard = self.state.lock().await;
        if let Some(state) = guard.take() {
            tokio::task::spawn_blocking(move || drop(state))
                .await
                .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Zstd close task failed"))?;
        }
        Ok(())
    }
}

#[napi]
pub struct NativeZstdStream {
    inner: Arc<ZstdStreamShared>,
}

impl Drop for NativeZstdStream {
    fn drop(&mut self) {
        self.inner.cancel();
    }
}

#[napi]
impl NativeZstdStream {
    #[napi]
    pub fn read_chunk<'env>(
        &self,
        env: &'env Env,
        max_bytes: Option<u32>,
    ) -> Result<PromiseRaw<'env, Option<Buffer>>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.read_chunk(max_bytes).await })
    }

    #[napi]
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    #[napi]
    pub fn close<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.close().await })
    }
}

#[napi]
pub fn open_zstd_stream<'env>(
    env: &'env Env,
    path: String,
    max_inflated: Option<f64>,
) -> Result<PromiseRaw<'env, NativeZstdStream>> {
    let limit = parse_max_inflated(max_inflated).map_err(UsageError::into_napi)?;
    env.spawn_future(async move {
        let state = tokio::task::spawn_blocking(move || ZstdStreamState::open(&path, limit))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Zstd open task failed"))?
            .map_err(UsageError::into_napi)?;
        Ok(NativeZstdStream {
            inner: Arc::new(ZstdStreamShared {
                state: AsyncMutex::new(Some(state)),
                cancelled: Arc::new(AtomicBool::new(false)),
            }),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_path(name: &str) -> std::path::PathBuf {
        let mut dir = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        dir.push(format!("kettu-usage-stream-{pid}-{nanos}-{name}"));
        dir
    }

    #[test]
    fn single_pass_resume_works_for_plain_and_zstd_and_detects_rewrites() {
        let p1 = temp_path("sample.jsonl");
        let p2 = temp_path("sample.jsonl.zst");

        let part1 = b"{\"a\":1}\n{\"b\":2}\r\n";
        let part2 = b"{\"c\":3}\npartial";
        let full: Vec<u8> = [part1.as_slice(), part2.as_slice()].concat();

        std::fs::write(&p1, part1).unwrap();
        let compressed1 = zstd::stream::encode_all(&part1[..], 0).unwrap();
        std::fs::write(&p2, &compressed1).unwrap();

        let cancelled = AtomicBool::new(false);
        let mut lines_plain = Vec::new();
        let s1 = stream_log_lines(
            p1.to_str().unwrap(),
            None,
            DEFAULT_MAX_INFLATED,
            LogEnd::CompleteLines,
            &cancelled,
            |event| {
                if let StreamEvent::Line { bytes, end } = event {
                    lines_plain.push((String::from_utf8_lossy(bytes).into_owned(), end));
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(s1.offset, part1.len() as u64);
        assert!(s1.tail.is_some());

        // Append part2 to both files and resume from s1 cursor.
        std::fs::write(&p1, &full).unwrap();
        let compressed_full = zstd::stream::encode_all(&full[..], 0).unwrap();
        std::fs::write(&p2, &compressed_full).unwrap();

        let mut resumed_plain = Vec::new();
        let s2 = stream_log_lines(
            p1.to_str().unwrap(),
            Some((s1.offset, s1.tail.unwrap())),
            DEFAULT_MAX_INFLATED,
            LogEnd::CompleteLines,
            &cancelled,
            |event| {
                if let StreamEvent::Line { bytes, end } = event {
                    resumed_plain.push((String::from_utf8_lossy(bytes).into_owned(), end));
                }
                Ok(())
            },
        )
        .unwrap();
        assert!(s2.resumed);
        assert_eq!(
            resumed_plain,
            vec![("{\"c\":3}".to_string(), (part1.len() + 8) as u64)]
        );

        let mut resumed_zst = Vec::new();
        let s2z = stream_log_lines(
            p2.to_str().unwrap(),
            Some((s1.offset, s1.tail.unwrap())),
            DEFAULT_MAX_INFLATED,
            LogEnd::CompleteLines,
            &cancelled,
            |event| {
                if let StreamEvent::Line { bytes, end } = event {
                    resumed_zst.push((String::from_utf8_lossy(bytes).into_owned(), end));
                }
                Ok(())
            },
        )
        .unwrap();
        assert!(s2z.resumed);
        assert_eq!(resumed_zst, resumed_plain);
        assert_eq!(s2z.offset, s2.offset);
        assert_eq!(s2z.tail, s2.tail);

        // Enforce decompression cap on zstd stream.
        let mut big = Vec::new();
        for _ in 0..200 {
            let _ = writeln!(&mut big, "{{\"x\":\"{}\"}}", "a".repeat(100));
        }
        let big_zst = zstd::stream::encode_all(&big[..], 0).unwrap();
        std::fs::write(&p2, &big_zst).unwrap();
        let err = stream_log_lines(
            p2.to_str().unwrap(),
            None,
            1024,
            LogEnd::CompleteLines,
            &cancelled,
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(matches!(err, UsageError::InflateLimit(1024)));

        // A limit at a newline includes it. A partial next record must not advance the cursor.
        let first_end = big.iter().position(|&byte| byte == b'\n').unwrap() as u64 + 1;
        let prefix = |limit, cursor| {
            stream_log_lines(
                p2.to_str().unwrap(),
                cursor,
                limit,
                LogEnd::CutAtLimit,
                &cancelled,
                |_| Ok(()),
            )
            .unwrap()
        };
        let start = prefix(first_end, None);
        assert!(start.cut);
        assert_eq!(start.offset, first_end);
        let resumed = prefix(first_end * 2 + 3, Some((start.offset, start.tail.unwrap())));
        assert!(resumed.resumed && resumed.cut);
        assert_eq!(resumed.offset, first_end * 2);
        let full = prefix(
            big.len() as u64,
            Some((resumed.offset, resumed.tail.unwrap())),
        );
        assert!(full.resumed && !full.cut);
        assert_eq!(full.offset, big.len() as u64);

        let _ = std::fs::remove_file(&p1);
        let _ = std::fs::remove_file(&p2);
    }
}
