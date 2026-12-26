//! Bounded scans for the PDF preview's page hints and content streams.

use std::borrow::Cow;

use super::{skip_space, space};
use flate2::{Decompress, FlushDecompress, Status};
use memchr::{memchr_iter, memmem};

pub(super) const MAX_STREAM_BYTES: usize = 2 * 1024 * 1024;
const MAX_PAGE_COUNT: u32 = 100_000;
const COUNT_LOOKAHEAD: usize = 400;
const MAX_DICT_BODY: usize = 1200;

pub(super) struct Header {
    pub(super) version: String,
    pub(super) encrypted: bool,
    pub(super) page_count: u32,
}

fn word(bytes: &[u8], name: &[u8]) -> bool {
    bytes.strip_prefix(name).is_some_and(|rest| {
        rest.first()
            .is_none_or(|&b| !b.is_ascii_alphanumeric() && b != b'_')
    })
}

fn version(bytes: &[u8]) -> Option<String> {
    let head = bytes[..bytes.len().min(32)].strip_prefix(b"%PDF-")?;
    let major = head.iter().take_while(|b| b.is_ascii_digit()).count();
    let after_dot = head[major..].strip_prefix(b".")?;
    let minor = after_dot.iter().take_while(|b| b.is_ascii_digit()).count();
    if major == 0 || minor == 0 {
        return None;
    }
    Some(
        std::str::from_utf8(&head[..major + 1 + minor])
            .ok()?
            .to_owned(),
    )
}

fn count_value(after_count: &[u8]) -> Option<u32> {
    let digits = skip_space(after_count);
    if digits.len() == after_count.len() || !digits.first()?.is_ascii_digit() {
        return None;
    }
    let mut value = 0;
    for &byte in digits.iter().take_while(|b| b.is_ascii_digit()) {
        value = value * 10 + u32::from(byte - b'0');
        if value > MAX_PAGE_COUNT {
            break;
        }
    }
    Some(value)
}

pub(super) fn header(bytes: &[u8]) -> Option<Header> {
    let version = version(bytes)?;
    let mut encrypted = false;
    let mut page_count = 0;
    let mut pages = 0u32;
    let mut count_until = None;
    for i in memchr_iter(b'/', bytes) {
        let name = &bytes[i + 1..];
        if let Some(rest) = name.strip_prefix(b"Type") {
            let kind = skip_space(rest);
            if word(kind, b"/Pages") {
                // The next numeric /Count consumes all pending /Pages candidates.
                count_until = Some(bytes.len() - kind.len() + b"/Pages".len() + COUNT_LOOKAHEAD);
            } else if word(kind, b"/Page") {
                pages = pages.saturating_add(1);
            }
        } else if word(name, b"Encrypt") {
            encrypted = true;
        } else if count_until.is_some_and(|until| i <= until)
            && let Some(rest) = name.strip_prefix(b"Count")
            && let Some(n) = count_value(rest)
        {
            count_until = None;
            if n <= MAX_PAGE_COUNT {
                page_count = page_count.max(n);
            }
        }
    }
    Some(Header {
        version,
        encrypted,
        page_count: if page_count == 0 { pages } else { page_count },
    })
}

pub(super) struct Stream<'a> {
    dict: &'a [u8],
    raw: &'a [u8],
}

pub(super) fn streams(mut bytes: &[u8]) -> impl Iterator<Item = Stream<'_>> {
    let start = memmem::Finder::new(b"stream");
    let end = memmem::Finder::new(b"endstream");
    std::iter::from_fn(move || {
        let mut lower = 0;
        for at in start.find_iter(bytes) {
            let tail = &bytes[at + b"stream".len()..];
            let Some(body) = tail
                .strip_prefix(b"\n")
                .or_else(|| tail.strip_prefix(b"\r\n"))
            else {
                continue;
            };
            let prefix = &bytes[lower..at];
            let padding = prefix.iter().rev().take_while(|&&b| space(b)).count();
            let Some(before_close) = prefix[..prefix.len() - padding].strip_suffix(b">>") else {
                continue;
            };
            let window = &before_close[before_close.len().saturating_sub(MAX_DICT_BODY + 2)..];
            let Some(open) = memmem::find(window, b"<<") else {
                // Never search this failed dictionary window again.
                lower = at;
                continue;
            };
            let stop = end.find(body)?;
            let raw = &body[..stop];
            let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
            let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
            bytes = &body[stop + b"endstream".len()..];
            return Some(Stream {
                dict: &window[open + 2..],
                raw,
            });
        }
        None
    })
    .fuse()
}

impl<'a> Stream<'a> {
    /// Failed inflates still consume the caller's decompression budget.
    pub(super) fn decode(&self) -> Result<Option<Cow<'a, [u8]>>, ()> {
        if self.raw.is_empty() || self.raw.len() > MAX_STREAM_BYTES {
            return Ok(None);
        }
        let mut filtered = false;
        let mut flate = false;
        for i in memchr_iter(b'/', self.dict) {
            let name = &self.dict[i + 1..];
            if let Some(rest) = name.strip_prefix(b"Subtype") {
                let kind = skip_space(rest);
                if word(kind, b"/Image") || word(kind, b"/Type1C") {
                    return Ok(None);
                }
            } else if word(name, b"Filter") {
                filtered = true;
                let value = skip_space(&name[b"Filter".len()..]);
                let first = value.strip_prefix(b"[").map_or(value, skip_space);
                flate |= word(first, b"/FlateDecode");
            }
        }
        if flate {
            let output = inflate(self.raw)?;
            Ok((!output.is_empty()).then_some(Cow::Owned(output)))
        } else if filtered {
            Ok(None)
        } else {
            Ok(Some(Cow::Borrowed(self.raw)))
        }
    }
}

fn inflate(raw: &[u8]) -> Result<Vec<u8>, ()> {
    let mut decoder = Decompress::new(true);
    let mut out = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let offset = decoder.total_in() as usize;
        let step = (MAX_STREAM_BYTES + 1 - out.len()).min(chunk.len());
        let status = decoder
            .decompress(&raw[offset..], &mut chunk[..step], FlushDecompress::None)
            .map_err(|_| ())?;
        let written = decoder.total_out() as usize - out.len();
        if out.len() + written > MAX_STREAM_BYTES {
            return Err(());
        }
        out.extend_from_slice(&chunk[..written]);
        // Only StreamEnd confirms the zlib checksum, even after all input was read.
        if status == Status::StreamEnd {
            return Ok(out);
        }
        if written == 0 && offset == decoder.total_in() as usize {
            return Err(());
        }
    }
}

#[cfg(test)]
mod tests;
