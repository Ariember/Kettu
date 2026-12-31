//! Streaming line framing, zstd decompression, RFC 3174 SHA-1 cursor tail
//! fingerprinting, cross-platform mtime_ns, ISO-8601/RFC-3339 timestamp parsing,
//! and Claude context-spike detection for local usage log scanning.

use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use memchr::memchr;
use serde::de::DeserializeOwned;
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::super::pricing::canonical_model;

pub(crate) const MAX_SAFE_OFFSET: u64 = 9_007_199_254_740_991;
pub(crate) const TAIL_BYTES: usize = 4096;
pub(crate) const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const DEFAULT_MAX_INFLATED: u64 = 512 * 1024 * 1024;

const READ_BUF_BYTES: usize = 64 * 1024;
const CR: u8 = b'\r';
const NEWLINE: u8 = b'\n';

/// Pure-Rust RFC 3174 SHA-1 state words for cursor tail fingerprints and session digests.
fn sha1_words(slices: &[&[u8]]) -> [u32; 5] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let mut block = [0u8; 64];
    let mut block_len = 0usize;
    let mut total_bytes: u64 = 0;

    let compress = |blk: &[u8; 64],
                    h0: &mut u32,
                    h1: &mut u32,
                    h2: &mut u32,
                    h3: &mut u32,
                    h4: &mut u32| {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([blk[i * 4], blk[i * 4 + 1], blk[i * 4 + 2], blk[i * 4 + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (*h0, *h1, *h2, *h3, *h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6_u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        *h0 = h0.wrapping_add(a);
        *h1 = h1.wrapping_add(b);
        *h2 = h2.wrapping_add(c);
        *h3 = h3.wrapping_add(d);
        *h4 = h4.wrapping_add(e);
    };

    for &slice in slices {
        total_bytes = total_bytes.wrapping_add(slice.len() as u64);
        let mut pos = 0usize;
        while pos < slice.len() {
            let take = (64 - block_len).min(slice.len() - pos);
            block[block_len..block_len + take].copy_from_slice(&slice[pos..pos + take]);
            block_len += take;
            pos += take;
            if block_len == 64 {
                compress(&block, &mut h0, &mut h1, &mut h2, &mut h3, &mut h4);
                block_len = 0;
            }
        }
    }

    block[block_len] = 0x80;
    block_len += 1;
    if block_len > 56 {
        block[block_len..64].fill(0);
        compress(&block, &mut h0, &mut h1, &mut h2, &mut h3, &mut h4);
        block_len = 0;
    }
    block[block_len..56].fill(0);
    let total_bits = total_bytes.wrapping_mul(8);
    block[56..64].copy_from_slice(&total_bits.to_be_bytes());
    compress(&block, &mut h0, &mut h1, &mut h2, &mut h3, &mut h4);
    [h0, h1, h2, h3, h4]
}

/// Pure-Rust RFC 3174 SHA-1 first-32-bits big-endian digest matching
/// `createHash('sha1').update(bytes).digest().readUInt32BE(0)` for 100% cursor
/// tail fingerprint compatibility with `usage.db` cursors written by `kettu-host-kernel`.
pub(crate) fn sha1_u32_be(slices: &[&[u8]]) -> u32 {
    sha1_words(slices)[0]
}

/// Pure-Rust RFC 3174 SHA-1 first-16-lowercase-hex-char prefix matching
/// `createHash('sha1').update(bytes).digest('hex').slice(0, 16)`.
pub(crate) fn sha1_hex_16(slices: &[&[u8]]) -> String {
    let words = sha1_words(slices);
    format!("{:08x}{:08x}", words[0], words[1])
}

/// Matches Node.js `stat(path, { bigint: true }).mtimeNs` across platforms.
pub(crate) fn file_mtime_ns(meta: &Metadata) -> i128 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const WINDOWS_TO_UNIX_100NS: i128 = 116_444_736_000_000_000;
        (i128::from(meta.last_write_time()) - WINDOWS_TO_UNIX_100NS) * 100
    }
    #[cfg(not(any(unix, windows)))]
    {
        match meta.modified() {
            Ok(t) => match t.duration_since(std::time::UNIX_EPOCH) {
                Ok(dur) => {
                    i128::from(dur.as_secs()) * 1_000_000_000 + i128::from(dur.subsec_nanos())
                }
                Err(err) => {
                    let dur = err.duration();
                    -(i128::from(dur.as_secs()) * 1_000_000_000 + i128::from(dur.subsec_nanos()))
                }
            },
            Err(_) => 0,
        }
    }
}

#[allow(dead_code)]
pub(crate) fn file_ino(meta: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

pub(crate) fn parse_rfc3339_ns(raw: &str) -> Option<i128> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    OffsetDateTime::parse(trimmed, &Rfc3339)
        .ok()
        .map(OffsetDateTime::unix_timestamp_nanos)
}

pub(crate) fn parse_iso_ms(raw: &str) -> Option<i64> {
    let ns = parse_rfc3339_ns(raw)?;
    i64::try_from(ns.div_euclid(1_000_000)).ok()
}

pub(crate) fn parse_json_line<T: DeserializeOwned>(line: &[u8]) -> Option<T> {
    if let Ok(parsed) = serde_json::from_slice::<T>(line) {
        return Some(parsed);
    }
    if std::str::from_utf8(line).is_err() {
        let lossy = String::from_utf8_lossy(line);
        return serde_json::from_str::<T>(lossy.as_ref()).ok();
    }
    None
}

pub(crate) fn json_non_neg_safe_int(value: Option<&Value>) -> Option<u64> {
    let Value::Number(num) = value? else {
        return None;
    };
    if let Some(u) = num.as_u64() {
        return (u <= MAX_SAFE_OFFSET).then_some(u);
    }
    if let Some(i) = num.as_i64() {
        return (i >= 0 && (i as u64) <= MAX_SAFE_OFFSET).then_some(i as u64);
    }
    let f = num.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && (0.0..=(MAX_SAFE_OFFSET as f64)).contains(&f) {
        Some(f as u64)
    } else {
        None
    }
}

pub(crate) fn json_pos_safe_int(value: Option<&Value>) -> u64 {
    json_non_neg_safe_int(value).unwrap_or(0)
}

pub(crate) fn json_non_neg_f64(value: Option<&Value>) -> Option<f64> {
    let f = value?.as_f64()?;
    (f.is_finite() && f >= 0.0).then_some(f)
}

pub(crate) fn json_non_empty_str(value: Option<&Value>) -> Option<&str> {
    match value {
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    }
}

pub(crate) fn json_trimmed_non_empty(value: Option<&Value>) -> Option<&str> {
    match value {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        _ => None,
    }
}

#[derive(Clone)]
pub(crate) struct TailRing {
    buf: [u8; TAIL_BYTES],
    len: usize,
    head: usize,
}

impl TailRing {
    pub(crate) fn new() -> Self {
        Self {
            buf: [0u8; TAIL_BYTES],
            len: 0,
            head: 0,
        }
    }

    pub(crate) fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if data.len() >= TAIL_BYTES {
            self.buf.copy_from_slice(&data[data.len() - TAIL_BYTES..]);
            self.len = TAIL_BYTES;
            self.head = 0;
            return;
        }
        if self.len < TAIL_BYTES {
            let space = TAIL_BYTES - self.len;
            if data.len() <= space {
                self.buf[self.len..self.len + data.len()].copy_from_slice(data);
                self.len += data.len();
            } else {
                self.buf[self.len..TAIL_BYTES].copy_from_slice(&data[..space]);
                let rem = data.len() - space;
                self.buf[..rem].copy_from_slice(&data[space..]);
                self.len = TAIL_BYTES;
                self.head = rem;
            }
        } else {
            let first = (TAIL_BYTES - self.head).min(data.len());
            self.buf[self.head..self.head + first].copy_from_slice(&data[..first]);
            let rem = data.len() - first;
            if rem > 0 {
                self.buf[..rem].copy_from_slice(&data[first..]);
            }
            self.head = (self.head + data.len()) % TAIL_BYTES;
        }
    }

    pub(crate) fn as_slices(&self) -> (&[u8], &[u8]) {
        if self.len < TAIL_BYTES {
            (&self.buf[..self.len], &[])
        } else {
            (&self.buf[self.head..TAIL_BYTES], &self.buf[..self.head])
        }
    }

    pub(crate) fn hash_u32(&self) -> Option<u32> {
        if self.len == 0 {
            None
        } else {
            let (a, b) = self.as_slices();
            Some(sha1_u32_be(&[a, b]))
        }
    }
}

pub(crate) struct ByteLineFramer {
    offset: u64,
    carry: Vec<u8>,
    tail: TailRing,
    discarding: bool,
    discard_len: u64,
    discard_tail: TailRing,
}

impl ByteLineFramer {
    pub(crate) fn with_tail(start: u64, tail: TailRing) -> Self {
        Self {
            offset: start,
            carry: Vec::new(),
            tail,
            discarding: false,
            discard_len: 0,
            discard_tail: TailRing::new(),
        }
    }

    pub(crate) fn offset(&self) -> u64 {
        self.offset
    }

    pub(crate) fn tail_ring(&self) -> &TailRing {
        &self.tail
    }

    pub(crate) fn push_chunk<F>(&mut self, bytes: &[u8], mut on_line: F) -> io::Result<()>
    where
        F: FnMut(&[u8], u64),
    {
        let mut pos = 0usize;
        while pos < bytes.len() {
            let rest = &bytes[pos..];
            match memchr(NEWLINE, rest) {
                Some(nl) => {
                    let segment = &rest[..nl];
                    if self.discarding {
                        self.discard_tail.push(segment);
                        self.discard_tail.push(&[NEWLINE]);
                        let total = self
                            .discard_len
                            .checked_add(segment.len() as u64)
                            .and_then(|v| v.checked_add(1))
                            .ok_or_else(|| io::Error::other("offset overflow"))?;
                        self.offset = self
                            .offset
                            .checked_add(total)
                            .ok_or_else(|| io::Error::other("offset overflow"))?;
                        let (a, b) = self.discard_tail.as_slices();
                        self.tail.push(a);
                        self.tail.push(b);
                        self.discarding = false;
                        self.discard_len = 0;
                        self.discard_tail = TailRing::new();
                    } else if self.carry.is_empty() {
                        self.offset = self
                            .offset
                            .checked_add(segment.len() as u64 + 1)
                            .ok_or_else(|| io::Error::other("offset overflow"))?;
                        self.tail.push(segment);
                        self.tail.push(&[NEWLINE]);
                        let clean = segment.strip_suffix(&[CR]).unwrap_or(segment);
                        on_line(clean, self.offset);
                    } else if self.carry.len() + segment.len() > MAX_LINE_BYTES {
                        self.tail.push(&self.carry);
                        self.tail.push(segment);
                        self.tail.push(&[NEWLINE]);
                        self.offset = self
                            .offset
                            .checked_add((self.carry.len() + segment.len()) as u64 + 1)
                            .ok_or_else(|| io::Error::other("offset overflow"))?;
                        self.carry.clear();
                    } else {
                        self.carry.extend_from_slice(segment);
                        self.offset = self
                            .offset
                            .checked_add(self.carry.len() as u64 + 1)
                            .ok_or_else(|| io::Error::other("offset overflow"))?;
                        self.tail.push(&self.carry);
                        self.tail.push(&[NEWLINE]);
                        let clean = self.carry.strip_suffix(&[CR]).unwrap_or(&self.carry);
                        on_line(clean, self.offset);
                        self.carry.clear();
                    }
                    pos += nl + 1;
                }
                None => {
                    if self.discarding {
                        self.discard_len = self.discard_len.saturating_add(rest.len() as u64);
                        self.discard_tail.push(rest);
                    } else if self.carry.len() + rest.len() > MAX_LINE_BYTES {
                        self.discarding = true;
                        self.discard_len = (self.carry.len() + rest.len()) as u64;
                        self.discard_tail = TailRing::new();
                        self.discard_tail.push(&self.carry);
                        self.discard_tail.push(rest);
                        self.carry.clear();
                    } else {
                        self.carry.extend_from_slice(rest);
                    }
                    break;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn finish_incomplete<F>(&mut self, mut on_tail: F)
    where
        F: FnMut(&[u8]),
    {
        if !self.discarding && !self.carry.is_empty() {
            let clean = self.carry.strip_suffix(&[CR]).unwrap_or(&self.carry);
            on_tail(clean);
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CursorCheck {
    pub(crate) offset: u64,
    pub(crate) tail: u32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct StreamMeta {
    pub(crate) size: u64,
    pub(crate) mtime_ns: i128,
    pub(crate) fallback_at_ms: i64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct StreamSummary {
    pub(crate) meta: StreamMeta,
    pub(crate) offset: u64,
    pub(crate) tail: Option<u32>,
    pub(crate) resumed: bool,
    pub(crate) hit_inflate_limit: bool,
}

pub(crate) enum StreamEvent<'a> {
    Start { meta: StreamMeta, resumed: bool },
    Line { bytes: &'a [u8], end: u64 },
    IncompleteTail(&'a [u8]),
}

/// Streams a plain or `.zst` log file, verifying the optional cursor tail fingerprint
/// and resuming from `cursor.offset` when unchanged, or restarting from offset 0.
pub(crate) fn stream_log_lines<F>(
    path: &Path,
    cursor: Option<CursorCheck>,
    max_inflated: u64,
    mut on_event: F,
) -> io::Result<StreamSummary>
where
    F: FnMut(StreamEvent<'_>),
{
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
    }
    let size = meta.len();
    let mtime_ns = file_mtime_ns(&meta);
    let fallback_at_ms = (mtime_ns / 1_000_000) as i64;
    let stream_meta = StreamMeta {
        size,
        mtime_ns,
        fallback_at_ms,
    };

    let compressed = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".zst"));

    if !compressed {
        let mut file = File::open(path)?;
        let (start, tail_ring, resumed) = match cursor {
            Some(c) if c.offset > 0 && c.offset <= size => {
                let tail_start = c.offset.saturating_sub(TAIL_BYTES as u64);
                let tail_len = (c.offset - tail_start) as usize;
                let mut tail_buf = vec![0u8; tail_len];
                file.seek(SeekFrom::Start(tail_start))?;
                file.read_exact(&mut tail_buf)?;
                if sha1_u32_be(&[&tail_buf]) == c.tail {
                    let mut ring = TailRing::new();
                    ring.push(&tail_buf);
                    (c.offset, ring, true)
                } else {
                    file.seek(SeekFrom::Start(0))?;
                    (0, TailRing::new(), false)
                }
            }
            _ => (0, TailRing::new(), false),
        };
        on_event(StreamEvent::Start {
            meta: stream_meta,
            resumed,
        });
        let mut framer = ByteLineFramer::with_tail(start, tail_ring);
        let mut buf = [0u8; READ_BUF_BYTES];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            framer.push_chunk(&buf[..n], |line, end| {
                on_event(StreamEvent::Line { bytes: line, end });
            })?;
        }
        framer.finish_incomplete(|tail| on_event(StreamEvent::IncompleteTail(tail)));
        return Ok(StreamSummary {
            meta: stream_meta,
            offset: framer.offset(),
            tail: framer.tail_ring().hash_u32(),
            resumed,
            hit_inflate_limit: false,
        });
    }

    // Compressed `.zst` stream: decompress incrementally with `max_inflated` cap.
    let file = File::open(path)?;
    let mut decoder = zstd::stream::read::Decoder::new(file)?;
    let mut buf = [0u8; READ_BUF_BYTES];

    let (start, tail_ring, resumed) = if let Some(c) = cursor
        && c.offset > 0
        && c.offset <= max_inflated
    {
        let mut skipped: u64 = 0;
        let mut ring = TailRing::new();
        let mut eof = false;
        while skipped < c.offset {
            let want = ((c.offset - skipped) as usize).min(buf.len());
            let n = decoder.read(&mut buf[..want])?;
            if n == 0 {
                eof = true;
                break;
            }
            ring.push(&buf[..n]);
            skipped += n as u64;
        }
        if !eof && ring.hash_u32() == Some(c.tail) {
            (c.offset, ring, true)
        } else {
            // Rewind by reopening decoder from offset 0.
            decoder = zstd::stream::read::Decoder::new(File::open(path)?)?;
            (0, TailRing::new(), false)
        }
    } else {
        (0, TailRing::new(), false)
    };

    on_event(StreamEvent::Start {
        meta: stream_meta,
        resumed,
    });
    let mut framer = ByteLineFramer::with_tail(start, tail_ring);
    let mut total_read = start;
    let mut hit_inflate_limit = false;
    loop {
        if total_read >= max_inflated {
            hit_inflate_limit = true;
            break;
        }
        let max_step = ((max_inflated - total_read) as usize).min(buf.len());
        let n = decoder.read(&mut buf[..max_step])?;
        if n == 0 {
            break;
        }
        total_read += n as u64;
        framer.push_chunk(&buf[..n], |line, end| {
            on_event(StreamEvent::Line { bytes: line, end });
        })?;
    }
    if !hit_inflate_limit {
        framer.finish_incomplete(|tail| on_event(StreamEvent::IncompleteTail(tail)));
    }
    Ok(StreamSummary {
        meta: stream_meta,
        offset: framer.offset(),
        tail: framer.tail_ring().hash_u32(),
        resumed,
        hit_inflate_limit,
    })
}

/// Session-level context-spike detector matching `native/host-kernel/src/usage_records/unknown.rs`.
pub(crate) mod unknown {
    use super::*;

    pub(crate) const SPIKE_MIN: i64 = 20_000;
    const MIN_CACHE: i64 = 10_000;
    const TRAILING_MIN: i64 = 50_000;

    #[derive(Clone, Copy)]
    pub(crate) struct Observation<'a> {
        pub(crate) model: &'a str,
        pub(crate) at: i64,
        pub(crate) input: i64,
        pub(crate) cache_read: i64,
        pub(crate) cache_write: i64,
        pub(crate) unknown: bool,
    }

    impl Observation<'_> {
        fn context(self) -> f64 {
            self.input as f64 + self.cache_read as f64 + self.cache_write as f64
        }
    }

    pub(crate) fn detect<'a, T: 'a>(
        messages: &'a [T],
        project: impl Fn(&'a T) -> Observation<'a>,
    ) -> Vec<bool> {
        let mut by_model: HashMap<String, Vec<usize>> = HashMap::new();
        let mut flags = Vec::with_capacity(messages.len());
        for (index, message) in messages.iter().enumerate() {
            let row = project(message);
            by_model
                .entry(canonical_model(row.model))
                .or_default()
                .push(index);
            flags.push(row.unknown);
        }
        for mut indices in by_model.into_values() {
            indices.sort_by_key(|&i| project(&messages[i]).at);
            let mut previous = Vec::with_capacity(indices.len());
            let mut last_cache = 0;
            for &i in &indices {
                previous.push(last_cache);
                if !flags[i] {
                    last_cache = project(&messages[i]).cache_read;
                }
            }
            let mut next: Option<Observation<'_>> = None;
            for (&i, prior_cache) in indices.iter().zip(previous).rev() {
                if flags[i] {
                    continue;
                }
                let row = project(&messages[i]);
                if let Some(later) = next {
                    let preserved = |cache: i64| {
                        cache >= MIN_CACHE && later.cache_read as f64 >= cache as f64 * 0.8
                    };
                    if (preserved(row.cache_read) || preserved(prior_cache))
                        && row.input >= SPIKE_MIN
                        && row.input as f64 > later.context() * 1.5
                        && row.input as f64 > later.input as f64 * 4.0
                    {
                        flags[i] = true;
                        continue;
                    }
                }
                next = Some(row);
            }

            let mut last: Option<Observation<'_>> = None;
            let mut after_unknown = false;
            for i in indices {
                if flags[i] {
                    after_unknown = true;
                    continue;
                }
                let row = project(&messages[i]);
                if let Some(prior) = last
                    && after_unknown
                    && row.input >= TRAILING_MIN
                    && row.input as f64 > prior.context() * 2.0
                    && row.cache_read >= MIN_CACHE
                    && row.cache_read as f64 >= prior.cache_read as f64 * 0.8
                    && row.cache_read as f64 <= prior.context().max(1.0) * 1.25
                {
                    flags[i] = true;
                    continue;
                }
                last = Some(row);
                after_unknown = false;
            }
        }
        flags
    }
}
