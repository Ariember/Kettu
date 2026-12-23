//! Stateful streaming line scanner for usage logs.
//! Assembles newline-delimited chunks, applies optional UTF-8 substring filtering,
//! decodes matching lines lossily with trailing CR stripping, and tracks exact byte offsets.

use memchr::{memchr, memmem::Finder};
use napi::Status;
use napi::bindgen_prelude::{Either, Error, Result, Uint8Array};
use napi_derive::napi;

const NEWLINE: u8 = b'\n';
const CR: u8 = b'\r';

/// JavaScript Number.MAX_SAFE_INTEGER (2^53 - 1).
pub(crate) const MAX_SAFE_OFFSET: u64 = 9_007_199_254_740_991;

/// Bytes before a cursor's offset hashed to detect file truncation or rewrite.
pub(crate) const TAIL_BYTES: usize = 4096;
/// Maximum bytes buffered for a single JSONL line before skipping it as malformed/oversized.
pub(crate) const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

/// Bound per-call JS allocations when a single chunk contains many short lines.
const MAX_BATCH_LINES: usize = 1024;
/// Soft decoded-byte cap per batch; a single super-long line is always emitted whole.
const MAX_BATCH_BYTES: usize = 4 * 1024 * 1024;

const QUEUED_COMPACT_THRESHOLD: usize = 8 * 1024;
const SHRINK_CAPACITY_THRESHOLD: usize = 128 * 1024;
const SHRINK_TARGET_CAPACITY: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScannerError {
    InvalidStartOffset,
    OffsetOverflow,
}

pub(crate) fn to_napi_error(error: ScannerError) -> Error {
    match error {
        ScannerError::InvalidStartOffset => {
            Error::new(Status::InvalidArg, "Invalid line scanner start offset")
        }
        ScannerError::OffsetOverflow => {
            Error::from_reason("Line scanner offset exceeds JavaScript safe integer range")
        }
    }
}

pub(crate) fn parse_start_offset(start: f64) -> std::result::Result<u64, ScannerError> {
    if !start.is_finite()
        || start.fract() != 0.0
        || !(0.0..=(MAX_SAFE_OFFSET as f64)).contains(&start)
    {
        return Err(ScannerError::InvalidStartOffset);
    }
    Ok(start as u64)
}

pub(crate) fn advance_offset(
    offset: u64,
    line_bytes: usize,
) -> std::result::Result<u64, ScannerError> {
    let len = u64::try_from(line_bytes).map_err(|_| ScannerError::OffsetOverflow)?;
    advance_offset_u64(offset, len)
}

fn advance_offset_u64(offset: u64, line_bytes: u64) -> std::result::Result<u64, ScannerError> {
    let next = offset
        .checked_add(line_bytes)
        .and_then(|value| value.checked_add(1))
        .ok_or(ScannerError::OffsetOverflow)?;
    if next > MAX_SAFE_OFFSET {
        return Err(ScannerError::OffsetOverflow);
    }
    Ok(next)
}

pub(crate) fn strip_trailing_cr(bytes: &[u8]) -> &[u8] {
    bytes.strip_suffix(&[CR]).unwrap_or(bytes)
}

fn decode_line_slice(bytes: &[u8]) -> String {
    String::from_utf8_lossy(strip_trailing_cr(bytes)).into_owned()
}

/// Fixed-size rolling ring buffer holding the last `TAIL_BYTES` bytes committed
/// up to the latest complete line boundary (excluding any incomplete trailing line).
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
}

/// Zero-copy streaming line framer shared by native usage log readers.
/// Tracks exact byte offsets and maintains a rolling `TAIL_BYTES` window over
/// completed lines so cursor tail hashes need no second pass. Lines exceeding
/// `max_line_bytes` are discarded in O(1) memory while keeping offsets and tail
/// hashes exact.
pub(crate) struct ByteLineFramer {
    offset: u64,
    carry: Vec<u8>,
    tail: TailRing,
    max_line_bytes: usize,
    discarding: bool,
    discard_len: u64,
    discard_tail: TailRing,
}

impl ByteLineFramer {
    pub(crate) fn new(start: u64) -> Self {
        Self::with_limits(start, TailRing::new(), MAX_LINE_BYTES)
    }

    pub(crate) fn with_tail(start: u64, tail: TailRing) -> Self {
        Self::with_limits(start, tail, MAX_LINE_BYTES)
    }

    fn with_limits(start: u64, tail: TailRing, max_line_bytes: usize) -> Self {
        Self {
            offset: start,
            carry: Vec::new(),
            tail,
            max_line_bytes: max_line_bytes.max(1),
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

    fn clear_carry(&mut self) {
        self.carry.clear();
        if self.carry.capacity() > SHRINK_CAPACITY_THRESHOLD {
            self.carry.shrink_to(SHRINK_TARGET_CAPACITY);
        }
    }

    pub(crate) fn push_chunk<E, F>(
        &mut self,
        bytes: &[u8],
        mut on_line: F,
    ) -> std::result::Result<(), E>
    where
        F: FnMut(&[u8], u64) -> std::result::Result<(), E>,
        E: From<ScannerError>,
    {
        let mut from: usize = 0;
        while from < bytes.len() {
            let rest = &bytes[from..];
            let Some(rel_nl) = memchr(NEWLINE, rest) else {
                if self.discarding {
                    let add =
                        u64::try_from(rest.len()).map_err(|_| ScannerError::OffsetOverflow)?;
                    self.discard_len = self
                        .discard_len
                        .checked_add(add)
                        .ok_or(ScannerError::OffsetOverflow)?;
                    self.discard_tail.push(rest);
                } else if self.carry.len().saturating_add(rest.len()) > self.max_line_bytes {
                    let carry_len = u64::try_from(self.carry.len())
                        .map_err(|_| ScannerError::OffsetOverflow)?;
                    let rest_len =
                        u64::try_from(rest.len()).map_err(|_| ScannerError::OffsetOverflow)?;
                    self.discarding = true;
                    self.discard_len = carry_len
                        .checked_add(rest_len)
                        .ok_or(ScannerError::OffsetOverflow)?;
                    self.discard_tail = self.tail.clone();
                    self.discard_tail.push(&self.carry);
                    self.discard_tail.push(rest);
                    self.clear_carry();
                } else {
                    self.carry.extend_from_slice(rest);
                }
                break;
            };

            let piece = &rest[..rel_nl];
            if self.discarding {
                let piece_len =
                    u64::try_from(piece.len()).map_err(|_| ScannerError::OffsetOverflow)?;
                let total = self
                    .discard_len
                    .checked_add(piece_len)
                    .ok_or(ScannerError::OffsetOverflow)?;
                let end = advance_offset_u64(self.offset, total)?;
                self.discard_tail.push(piece);
                self.discard_tail.push(&[NEWLINE]);
                self.tail = self.discard_tail.clone();
                self.offset = end;
                self.discarding = false;
                self.discard_len = 0;
            } else if !self.carry.is_empty() {
                let total_len = self
                    .carry
                    .len()
                    .checked_add(piece.len())
                    .ok_or(ScannerError::OffsetOverflow)?;
                let end = advance_offset(self.offset, total_len)?;
                if total_len > self.max_line_bytes {
                    self.tail.push(&self.carry);
                    self.tail.push(piece);
                    self.tail.push(&[NEWLINE]);
                    self.offset = end;
                    self.clear_carry();
                } else {
                    self.carry.extend_from_slice(piece);
                    self.tail.push(&self.carry);
                    self.tail.push(&[NEWLINE]);
                    self.offset = end;
                    let res = on_line(strip_trailing_cr(&self.carry), end);
                    self.clear_carry();
                    res?;
                }
            } else {
                let end = advance_offset(self.offset, piece.len())?;
                self.tail.push(piece);
                self.tail.push(&[NEWLINE]);
                self.offset = end;
                if !piece.is_empty() && piece.len() <= self.max_line_bytes {
                    on_line(strip_trailing_cr(piece), end)?;
                }
            }

            from += rel_nl + 1;
        }
        Ok(())
    }

    /// Consumes any non-empty incomplete trailing bytes left without a final newline.
    pub(crate) fn take_incomplete_tail(&mut self) -> Option<Vec<u8>> {
        if self.discarding || self.carry.is_empty() {
            return None;
        }
        let mut tail = std::mem::take(&mut self.carry);
        if tail.last() == Some(&CR) {
            tail.pop();
        }
        Some(tail)
    }
}

fn decode_line_owned(mut bytes: Vec<u8>) -> String {
    if bytes.last() == Some(&CR) {
        bytes.pop();
    }
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    }
}

type ScanResult = std::result::Result<(Vec<String>, Vec<f64>, usize), (usize, ScannerError)>;

struct LineState {
    offset: u64,
    matchers: Vec<Finder<'static>>,
    carry: Vec<u8>,
    max_batch_lines: usize,
    max_batch_bytes: usize,
}

impl LineState {
    fn new(
        start: u64,
        contains: Vec<String>,
        max_batch_lines: usize,
        max_batch_bytes: usize,
    ) -> Self {
        let matchers = contains
            .into_iter()
            .filter(|value| !value.is_empty())
            .map(|value| Finder::new(value.as_bytes()).into_owned())
            .collect();
        Self {
            offset: start,
            matchers,
            carry: Vec::new(),
            max_batch_lines: max_batch_lines.max(1),
            max_batch_bytes: max_batch_bytes.max(1),
        }
    }

    fn matches(&self, line: &[u8]) -> bool {
        self.matchers.is_empty()
            || self
                .matchers
                .iter()
                .any(|finder| finder.find(line).is_some())
    }

    fn clear_carry(&mut self) {
        self.carry.clear();
        if self.carry.capacity() > SHRINK_CAPACITY_THRESHOLD {
            self.carry.shrink_to(SHRINK_TARGET_CAPACITY);
        }
    }

    fn scan_slice(&mut self, bytes: &[u8]) -> ScanResult {
        let mut texts = Vec::new();
        let mut ends = Vec::new();
        let mut batch_bytes: usize = 0;
        let mut from: usize = 0;

        while from < bytes.len() {
            if !texts.is_empty()
                && (texts.len() >= self.max_batch_lines || batch_bytes >= self.max_batch_bytes)
            {
                break;
            }

            let rest = &bytes[from..];
            let Some(rel_nl) = memchr(NEWLINE, rest) else {
                self.carry.extend_from_slice(rest);
                from = bytes.len();
                break;
            };

            let piece = &rest[..rel_nl];
            if !self.carry.is_empty() {
                let total_len = self
                    .carry
                    .len()
                    .checked_add(piece.len())
                    .ok_or((from, ScannerError::OffsetOverflow))?;
                let end = advance_offset(self.offset, total_len).map_err(|err| (from, err))?;

                self.carry.extend_from_slice(piece);
                if self.matches(&self.carry) {
                    let text = decode_line_owned(std::mem::take(&mut self.carry));
                    batch_bytes = batch_bytes.saturating_add(text.len());
                    texts.push(text);
                    ends.push(end as f64);
                }
                self.clear_carry();
                self.offset = end;
            } else {
                let end = advance_offset(self.offset, piece.len()).map_err(|err| (from, err))?;
                if !piece.is_empty() && self.matches(piece) {
                    let text = decode_line_slice(piece);
                    batch_bytes = batch_bytes.saturating_add(text.len());
                    texts.push(text);
                    ends.push(end as f64);
                }
                self.offset = end;
            }

            from += rel_nl + 1;
        }

        Ok((texts, ends, from))
    }
}

struct LineBatch {
    texts: Vec<String>,
    ends: Vec<f64>,
    offset: u64,
    has_more: bool,
}

impl LineBatch {
    fn empty(offset: u64) -> Self {
        Self {
            texts: Vec::new(),
            ends: Vec::new(),
            offset,
            has_more: false,
        }
    }

    fn into_napi(self) -> NativeLineBatch {
        NativeLineBatch {
            texts: self.texts,
            ends: self.ends,
            offset: self.offset as f64,
            has_more: self.has_more,
        }
    }
}

struct LineScanner {
    state: LineState,
    queued: Vec<u8>,
    queued_head: usize,
}

impl LineScanner {
    #[cfg(test)]
    fn new(start: u64, contains: Option<String>) -> Self {
        Self::with_limits(start, contains, MAX_BATCH_LINES, MAX_BATCH_BYTES)
    }

    fn new_multi(start: u64, contains: Vec<String>) -> Self {
        Self {
            state: LineState::new(start, contains, MAX_BATCH_LINES, MAX_BATCH_BYTES),
            queued: Vec::new(),
            queued_head: 0,
        }
    }

    #[cfg(test)]
    fn with_limits(
        start: u64,
        contains: Option<String>,
        max_batch_lines: usize,
        max_batch_bytes: usize,
    ) -> Self {
        Self {
            state: LineState::new(
                start,
                contains.into_iter().collect(),
                max_batch_lines,
                max_batch_bytes,
            ),
            queued: Vec::new(),
            queued_head: 0,
        }
    }

    fn offset(&self) -> u64 {
        self.state.offset
    }

    fn queued_len(&self) -> usize {
        self.queued.len() - self.queued_head
    }

    fn buffered_bytes(&self) -> usize {
        self.state.carry.len().saturating_add(self.queued_len())
    }

    fn clear_queued(&mut self) {
        self.queued.clear();
        self.queued_head = 0;
        if self.queued.capacity() > SHRINK_CAPACITY_THRESHOLD {
            self.queued.shrink_to(SHRINK_TARGET_CAPACITY);
        }
    }

    fn compact_queued(&mut self) {
        if self.queued_head == 0 {
            return;
        }
        let remaining = self.queued_len();
        if remaining == 0 {
            self.clear_queued();
            return;
        }
        self.queued.copy_within(self.queued_head.., 0);
        self.queued.truncate(remaining);
        self.queued_head = 0;
    }

    fn enqueue(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.queued_head >= QUEUED_COMPACT_THRESHOLD && self.queued_head >= self.queued_len() {
            self.compact_queued();
        }
        self.queued.extend_from_slice(bytes);
    }

    fn drain(&mut self) -> std::result::Result<LineBatch, ScannerError> {
        let slice = &self.queued[self.queued_head..];
        if slice.is_empty() {
            return Ok(LineBatch::empty(self.state.offset));
        }
        match self.state.scan_slice(slice) {
            Ok((texts, ends, consumed)) => {
                self.queued_head += consumed;
                let has_more = self.queued_head < self.queued.len();
                if !has_more {
                    self.clear_queued();
                }
                Ok(LineBatch {
                    texts,
                    ends,
                    offset: self.state.offset,
                    has_more,
                })
            }
            Err((consumed, err)) => {
                self.queued_head += consumed;
                if self.queued_head >= self.queued.len() {
                    self.clear_queued();
                }
                Err(err)
            }
        }
    }

    fn push(&mut self, chunk: &[u8]) -> std::result::Result<LineBatch, ScannerError> {
        if self.queued_len() > 0 {
            self.enqueue(chunk);
            return self.drain();
        }
        if chunk.is_empty() {
            return Ok(LineBatch::empty(self.state.offset));
        }
        let (texts, ends, consumed) = self.state.scan_slice(chunk).map_err(|(_, err)| err)?;
        let has_more = consumed < chunk.len();
        if has_more {
            self.enqueue(&chunk[consumed..]);
        }
        Ok(LineBatch {
            texts,
            ends,
            offset: self.state.offset,
            has_more,
        })
    }

    /// Releases unfinished-line and queued buffers immediately while preserving completed offset.
    fn reset(&mut self) {
        self.state.carry.clear();
        self.state.carry.shrink_to_fit();

        self.queued.clear();
        self.queued.shrink_to_fit();
        self.queued_head = 0;
    }
}

#[napi(object, object_from_js = false)]
pub struct NativeLineBatch {
    pub texts: Vec<String>,
    pub ends: Vec<f64>,
    pub offset: f64,
    pub has_more: bool,
}

#[napi]
pub struct NativeLineScanner {
    scanner: LineScanner,
}

#[napi]
impl NativeLineScanner {
    #[napi(constructor)]
    pub fn new(start: f64, contains: Option<Either<String, Vec<String>>>) -> Result<Self> {
        let initial = parse_start_offset(start).map_err(to_napi_error)?;
        let needles = match contains {
            None => Vec::new(),
            Some(Either::A(single)) => vec![single],
            Some(Either::B(list)) => list,
        };
        Ok(Self {
            scanner: LineScanner::new_multi(initial, needles),
        })
    }

    #[napi(getter)]
    pub fn offset(&self) -> f64 {
        self.scanner.offset() as f64
    }

    #[napi(getter)]
    pub fn buffered_bytes(&self) -> f64 {
        self.scanner.buffered_bytes() as f64
    }

    #[napi]
    pub fn push(&mut self, chunk: Uint8Array) -> Result<NativeLineBatch> {
        let batch = self.scanner.push(chunk.as_ref()).map_err(to_napi_error)?;
        Ok(batch.into_napi())
    }

    #[napi]
    pub fn drain(&mut self) -> Result<NativeLineBatch> {
        let batch = self.scanner.drain().map_err(to_napi_error)?;
        Ok(batch.into_napi())
    }

    #[napi]
    pub fn reset(&mut self) {
        self.scanner.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_all(
        scanner: &mut LineScanner,
        chunks: &[&[u8]],
    ) -> std::result::Result<Vec<(String, u64)>, ScannerError> {
        let mut out = Vec::new();
        for chunk in chunks {
            let mut batch = scanner.push(chunk)?;
            loop {
                for (text, end) in batch.texts.into_iter().zip(batch.ends) {
                    out.push((text, end as u64));
                }
                if !batch.has_more {
                    break;
                }
                batch = scanner.drain()?;
            }
        }
        Ok(out)
    }

    #[test]
    fn parses_lf_crlf_empty_lines_and_incomplete_tail() {
        let mut scanner = LineScanner::new(10, None);
        let lines = collect_all(
            &mut scanner,
            &[b"alpha\n\nbeta\r", b"\ngamma\r\r\n\r\ntail_without_nl"],
        )
        .unwrap();

        assert_eq!(
            lines,
            [
                ("alpha".to_string(), 16),
                ("beta".to_string(), 23),
                ("gamma\r".to_string(), 31),
                // Matches existing JS semantics where raw "\r" has length 1 before CR strip.
                (String::new(), 33),
            ]
        );
        assert_eq!(scanner.offset(), 33);
        assert_eq!(scanner.buffered_bytes(), "tail_without_nl".len());
    }

    #[test]
    fn decodes_split_utf8_and_replaces_invalid_bytes() {
        let mut scanner = LineScanner::new(0, None);
        // "🦊" is F0 9F A6 8A; "中" is E4 B8 AD.
        let lines = collect_all(
            &mut scanner,
            &[
                &[b'h', b'i', b' ', 0xF0, 0x9F],
                &[0xA6, 0x8A, b'-', 0xE4],
                &[0xB8, 0xAD, b'\r', b'\n', 0xFF, b'x', 0xC3, b'\n'],
            ],
        )
        .unwrap();

        let expected = [
            ("hi 🦊-中".to_string(), 13),
            ("\u{FFFD}x\u{FFFD}".to_string(), 17),
        ];
        assert_eq!(lines, expected);
        assert_eq!(scanner.offset(), 17);
        assert_eq!(scanner.buffered_bytes(), 0);
    }

    #[test]
    fn matches_needles_spanning_multiple_chunks_with_backtracking() {
        let mut scanner = LineScanner::new(0, Some("ababc".to_string()));
        let lines = collect_all(
            &mut scanner,
            &[b"xxab", b"ab", b"ab", b"c1\nno-match\n", b"a", b"babc2\n"],
        )
        .unwrap();

        assert_eq!(
            lines,
            [("xxabababc1".to_string(), 11), ("ababc2".to_string(), 27)]
        );
        assert_eq!(scanner.offset(), 27);

        // Empty contains behaves as unfiltered.
        let mut unfiltered = LineScanner::new(0, Some(String::new()));
        let all = collect_all(&mut unfiltered, &[b"one\ntwo\n"]).unwrap();
        assert_eq!(all, [("one".to_string(), 4), ("two".to_string(), 8)]);
    }

    #[test]
    fn handles_super_long_matched_and_unmatched_lines_and_shrinks_carry() {
        let chunk = vec![b'a'; 64 * 1024];
        let mut scanner = LineScanner::new(0, Some("\"usage\"".to_string()));
        for _ in 0..8 {
            let batch = scanner.push(&chunk).unwrap();
            assert!(batch.texts.is_empty());
            assert!(!batch.has_more);
        }
        let end_batch = scanner.push(b"\n").unwrap();
        assert!(end_batch.texts.is_empty());
        assert_eq!(end_batch.offset, 8 * 64 * 1024 + 1);
        assert!(scanner.state.carry.capacity() <= SHRINK_CAPACITY_THRESHOLD);

        // Super-long matched line larger than the byte batch cap still emits whole.
        let mut capped = LineScanner::with_limits(0, Some("needle".to_string()), 4, 16);
        let long_a = vec![b'x'; 200];
        let long_b = b"needle\nafter-needle\n";
        let first = capped.push(&long_a).unwrap();
        assert!(first.texts.is_empty());
        assert!(!first.has_more);

        let second = capped.push(long_b).unwrap();
        assert_eq!(second.texts.len(), 1);
        assert_eq!(second.texts[0].len(), 206);
        assert!(second.has_more);

        let third = capped.drain().unwrap();
        assert_eq!(third.texts, ["after-needle"]);
        assert!(!third.has_more);
        assert_eq!(capped.offset(), (long_a.len() + long_b.len()) as u64);
    }

    #[test]
    fn batches_dense_chunks_and_drains_in_order() {
        let mut scanner = LineScanner::with_limits(0, None, 3, MAX_BATCH_BYTES);
        let payload = b"l1\nl2\nl3\nl4\nl5\nl6\nl7\ntail";

        let b1 = scanner.push(payload).unwrap();
        assert_eq!(b1.texts, ["l1", "l2", "l3"]);
        assert_eq!(b1.ends, [3.0, 6.0, 9.0]);
        assert!(b1.has_more);

        let b2 = scanner.drain().unwrap();
        assert_eq!(b2.texts, ["l4", "l5", "l6"]);
        assert_eq!(b2.ends, [12.0, 15.0, 18.0]);
        assert!(b2.has_more);

        let b3 = scanner.drain().unwrap();
        assert_eq!(b3.texts, ["l7"]);
        assert_eq!(b3.ends, [21.0]);
        assert!(!b3.has_more);
        assert_eq!(scanner.offset(), 21);
        assert_eq!(scanner.buffered_bytes(), 4);

        let b4 = scanner.push(b"\n").unwrap();
        assert_eq!(b4.texts, ["tail"]);
        assert_eq!(b4.ends, [26.0]);
        assert!(!b4.has_more);
        assert_eq!(scanner.buffered_bytes(), 0);
    }

    #[test]
    fn enforces_safe_integer_start_and_offset_bounds() {
        assert_eq!(
            parse_start_offset(-1.0),
            Err(ScannerError::InvalidStartOffset)
        );
        assert_eq!(
            parse_start_offset(1.5),
            Err(ScannerError::InvalidStartOffset)
        );
        assert_eq!(
            parse_start_offset(f64::NAN),
            Err(ScannerError::InvalidStartOffset)
        );
        assert_eq!(
            parse_start_offset(f64::INFINITY),
            Err(ScannerError::InvalidStartOffset)
        );
        assert_eq!(
            parse_start_offset((MAX_SAFE_OFFSET + 1) as f64),
            Err(ScannerError::InvalidStartOffset)
        );
        assert_eq!(parse_start_offset(-0.0), Ok(0));
        assert_eq!(
            parse_start_offset(MAX_SAFE_OFFSET as f64),
            Ok(MAX_SAFE_OFFSET)
        );

        let mut scanner = LineScanner::new(MAX_SAFE_OFFSET - 4, None);
        let ok = scanner.push(b"abc\ntail").unwrap();
        assert_eq!(ok.texts, ["abc"]);
        assert_eq!(ok.ends, [MAX_SAFE_OFFSET as f64]);
        assert_eq!(scanner.offset(), MAX_SAFE_OFFSET);
        // Incomplete tail past MAX_SAFE_OFFSET only fails once a newline advances offset.
        assert_eq!(scanner.buffered_bytes(), 4);
        assert!(matches!(
            scanner.push(b"\n"),
            Err(ScannerError::OffsetOverflow)
        ));
    }

    #[test]
    fn reset_releases_buffered_bytes_and_preserves_offset() {
        let mut scanner = LineScanner::with_limits(5, None, 1, MAX_BATCH_BYTES);
        let batch = scanner.push(b"one\ntwo\npartial").unwrap();
        assert_eq!(batch.texts, ["one"]);
        assert!(batch.has_more);
        assert!(scanner.buffered_bytes() > 0);

        scanner.reset();
        assert_eq!(scanner.buffered_bytes(), 0);
        assert_eq!(scanner.state.carry.capacity(), 0);
        assert_eq!(scanner.queued.capacity(), 0);
        assert_eq!(scanner.offset(), 9);
    }

    #[test]
    fn byte_line_framer_tracks_offsets_crlf_incomplete_tail_and_rolling_tail_ring() {
        let mut framer = ByteLineFramer::new(0);
        let mut seen = Vec::new();
        framer
            .push_chunk::<ScannerError, _>(b"one\r", |line, end| {
                seen.push((line.to_vec(), end));
                Ok(())
            })
            .unwrap();
        framer
            .push_chunk::<ScannerError, _>(b"\n\ntwo\npartial", |line, end| {
                seen.push((line.to_vec(), end));
                Ok(())
            })
            .unwrap();

        assert_eq!(seen, vec![(b"one".to_vec(), 5), (b"two".to_vec(), 10)]);
        assert_eq!(framer.offset(), 10);
        // Rolling tail excludes incomplete "partial" bytes.
        let (a, b) = framer.tail_ring().as_slices();
        assert_eq!([a, b].concat(), b"one\r\n\ntwo\n");
        assert_eq!(framer.take_incomplete_tail(), Some(b"partial".to_vec()));

        // Wrap-around past TAIL_BYTES preserves exact trailing 4096 bytes.
        let mut ring = TailRing::new();
        let mut expected = Vec::new();
        for chunk in [vec![b'a'; 3000], vec![b'b'; 2000], vec![b'c'; 1000]] {
            ring.push(&chunk);
            expected.extend_from_slice(&chunk);
        }
        let (s1, s2) = ring.as_slices();
        assert_eq!([s1, s2].concat(), expected[expected.len() - TAIL_BYTES..]);

        // Oversized line is discarded in O(1) memory while preserving exact offset and tail ring.
        let mut bounded = ByteLineFramer::with_limits(0, TailRing::new(), 16);
        let mut kept = Vec::new();
        bounded
            .push_chunk::<ScannerError, _>(b"ok1\n0123456789", |l, e| {
                kept.push((l.to_vec(), e));
                Ok(())
            })
            .unwrap();
        bounded
            .push_chunk::<ScannerError, _>(b"0123456789extra\nok2\n01234567890123456789", |l, e| {
                kept.push((l.to_vec(), e));
                Ok(())
            })
            .unwrap();
        assert_eq!(kept, vec![(b"ok1".to_vec(), 4), (b"ok2".to_vec(), 34)]);
        assert_eq!(bounded.offset(), 34);
        let (t1, t2) = bounded.tail_ring().as_slices();
        assert_eq!([t1, t2].concat(), b"ok1\n01234567890123456789extra\nok2\n");
        assert_eq!(bounded.take_incomplete_tail(), None);
    }
}
