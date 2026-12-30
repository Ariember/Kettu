//! Streaming framing decoders for Kettu agent transports (JSONL, ACP, SSE).

use std::fmt;

const LF: u8 = b'\n';
const CR: u8 = b'\r';
const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
// Release buffers above 64 KiB after a record completes so peak spikes are not retained.
const RETAIN_CAPACITY: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Jsonl,
    Acp,
    Sse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SseLineState {
    // Prefix bytes matched against `b"data"` on the current line (0..=4).
    Header(u8),
    // Saw `data:`; strip at most one leading ASCII space before value bytes.
    DataAfterColon,
    // Appending bytes of a `data` field value into `buf`.
    DataValue,
    // Skipping a comment, non-`data` field, or oversized line until CR/LF.
    IgnoreLine,
}

/// Reusable streaming frame decoder for `"jsonl"`, `"acp"`, and `"sse"` transports.
pub struct AgentDecoder {
    mode: Mode,
    max_bytes: usize,
    buf: Vec<u8>,
    // 0..=2 while matching an optional leading UTF-8 BOM; 3 once BOM handling is done.
    bom_pos: u8,
    skipping: bool,
    trailing_cr: bool,
    has_data: bool,
    line_state: SseLineState,
}

impl fmt::Debug for AgentDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentDecoder")
            .field("mode", &self.mode)
            .field("max_bytes", &self.max_bytes)
            .field("buffered_bytes", &self.buf.len())
            .field("skipping", &self.skipping)
            .finish()
    }
}

impl AgentDecoder {
    /// Creates a decoder for `"jsonl"` (Pi, Codex, DSH), `"acp"`, or `"sse"` (OpenCode).
    pub fn new(protocol: &str, max_bytes: usize) -> Result<Self, &'static str> {
        if max_bytes == 0 {
            return Err("max_bytes must be greater than zero");
        }
        let mode = match protocol {
            "jsonl" => Mode::Jsonl,
            "acp" => Mode::Acp,
            "sse" => Mode::Sse,
            _ => return Err("unsupported protocol"),
        };
        Ok(Self {
            mode,
            max_bytes,
            buf: Vec::new(),
            bom_pos: if mode == Mode::Jsonl { 3 } else { 0 },
            skipping: false,
            trailing_cr: false,
            has_data: false,
            line_state: SseLineState::Header(0),
        })
    }

    /// Feeds raw bytes and returns completed records in stream order (`None` once per oversize).
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Option<String>> {
        let mut out = Vec::new();
        if bytes.is_empty() {
            return out;
        }
        let mut prefix = [0u8; 2];
        let (rest, prefix_len) = self.consume_bom(bytes, &mut prefix);
        if prefix_len > 0 {
            self.feed_bytes(&prefix[..prefix_len], &mut out);
        }
        if !rest.is_empty() {
            self.feed_bytes(rest, &mut out);
        }
        out
    }

    /// Flushes any trailing buffered record at EOF and resets stream state.
    pub fn finish(&mut self) -> Vec<Option<String>> {
        let mut out = Vec::new();
        let pending = if self.bom_pos < 3 {
            &UTF8_BOM[..self.bom_pos as usize]
        } else {
            &[]
        };
        self.bom_pos = if self.mode == Mode::Jsonl { 3 } else { 0 };
        if !pending.is_empty() {
            self.feed_bytes(pending, &mut out);
        }
        match self.mode {
            Mode::Jsonl | Mode::Acp => self.finish_lines(&mut out),
            Mode::Sse => self.finish_sse(&mut out),
        }
        out
    }

    fn consume_bom<'a>(&mut self, bytes: &'a [u8], prefix: &mut [u8; 2]) -> (&'a [u8], usize) {
        let mut matched = self.bom_pos as usize;
        if matched >= 3 {
            return (bytes, 0);
        }
        let mut i = 0;
        while matched < 3 && i < bytes.len() {
            if bytes[i] == UTF8_BOM[matched] {
                matched += 1;
                i += 1;
            } else {
                let prev = self.bom_pos as usize;
                prefix[..prev].copy_from_slice(&UTF8_BOM[..prev]);
                self.bom_pos = 3;
                return (bytes, prev);
            }
        }
        self.bom_pos = matched as u8;
        (&bytes[i..], 0)
    }

    fn feed_bytes(&mut self, bytes: &[u8], out: &mut Vec<Option<String>>) {
        match self.mode {
            Mode::Jsonl | Mode::Acp => self.push_lines(bytes, out),
            Mode::Sse => self.push_sse(bytes, out),
        }
    }

    fn push_lines(&mut self, bytes: &[u8], out: &mut Vec<Option<String>>) {
        let mut start = 0;
        while let Some(rel) = memchr::memchr(LF, &bytes[start..]) {
            let piece = &bytes[start..start + rel];
            start += rel + 1;
            if self.skipping {
                self.skipping = false;
                continue;
            }
            self.emit_line_parts(piece, out);
        }
        if start >= bytes.len() || self.skipping {
            return;
        }
        let rest = &bytes[start..];
        let total = self.buf.len().saturating_add(rest.len());
        // Permit one trailing CR at `max_bytes + 1` in case LF or EOF immediately follows.
        let trailing_cr = rest[rest.len() - 1] == CR;
        if total - usize::from(trailing_cr) > self.max_bytes {
            release_buffer(&mut self.buf);
            self.skipping = true;
            out.push(None);
            return;
        }
        self.buf.extend_from_slice(rest);
    }

    fn emit_line_parts(&mut self, piece: &[u8], out: &mut Vec<Option<String>>) {
        if self.buf.is_empty() {
            let line = piece.strip_suffix(&[CR]).unwrap_or(piece);
            if line.len() > self.max_bytes {
                out.push(None);
            } else {
                self.push_line_bytes(line, out);
            }
            return;
        }
        // Strip at most one final CR across the `(self.buf, piece)` boundary.
        let piece = if let Some(stripped) = piece.strip_suffix(&[CR]) {
            stripped
        } else {
            if piece.is_empty() && self.buf.last() == Some(&CR) {
                self.buf.pop();
            }
            piece
        };
        let total = self.buf.len().saturating_add(piece.len());
        if total > self.max_bytes {
            release_buffer(&mut self.buf);
            out.push(None);
            return;
        }
        if total == 0 {
            release_buffer(&mut self.buf);
            return;
        }
        self.buf.extend_from_slice(piece);
        self.push_buffered_line(out);
    }

    fn finish_lines(&mut self, out: &mut Vec<Option<String>>) {
        if self.skipping {
            self.skipping = false;
            self.buf = Vec::new();
            return;
        }
        if self.buf.last() == Some(&CR) {
            self.buf.pop();
        }
        if !self.buf.is_empty() {
            debug_assert!(self.buf.len() <= self.max_bytes);
            self.push_buffered_line(out);
        }
        self.buf = Vec::new();
    }

    fn push_line_bytes(&self, line: &[u8], out: &mut Vec<Option<String>>) {
        if line.is_empty() || (self.mode == Mode::Acp && line.iter().all(u8::is_ascii_whitespace)) {
            return;
        }
        let text = String::from_utf8_lossy(line).into_owned();
        if self.mode != Mode::Acp || !is_acp_blank(&text) {
            out.push(Some(text));
        }
    }

    fn push_buffered_line(&mut self, out: &mut Vec<Option<String>>) {
        if self.buf.is_empty()
            || (self.mode == Mode::Acp && self.buf.iter().all(u8::is_ascii_whitespace))
        {
            release_buffer(&mut self.buf);
            return;
        }
        let text = take_or_decode(&mut self.buf);
        if self.mode != Mode::Acp || !is_acp_blank(&text) {
            out.push(Some(text));
        }
    }

    fn push_sse(&mut self, mut bytes: &[u8], out: &mut Vec<Option<String>>) {
        if bytes.is_empty() {
            return;
        }
        if self.trailing_cr {
            self.trailing_cr = false;
            if bytes[0] == LF {
                bytes = &bytes[1..];
            }
        }
        let mut i = 0;
        while i < bytes.len() {
            match self.line_state {
                SseLineState::IgnoreLine => match memchr::memchr2(LF, CR, &bytes[i..]) {
                    Some(rel) => i = self.consume_sse_eol(bytes, i + rel),
                    None => return,
                },
                SseLineState::DataValue => match memchr::memchr2(LF, CR, &bytes[i..]) {
                    Some(rel) => {
                        self.append_sse_data(&bytes[i..i + rel], out);
                        i = self.consume_sse_eol(bytes, i + rel);
                    }
                    None => {
                        self.append_sse_data(&bytes[i..], out);
                        return;
                    }
                },
                SseLineState::DataAfterColon => {
                    let b = bytes[i];
                    if b == CR || b == LF {
                        i = self.consume_sse_eol(bytes, i);
                    } else {
                        self.line_state = SseLineState::DataValue;
                        if b == b' ' {
                            i += 1;
                        }
                    }
                }
                SseLineState::Header(matched) => {
                    let b = bytes[i];
                    if b == CR || b == LF {
                        if matched == 0 {
                            self.finish_sse_event(out);
                        } else if matched == 4 {
                            self.start_sse_data_line(out);
                        }
                        i = self.consume_sse_eol(bytes, i);
                    } else if self.skipping {
                        self.line_state = SseLineState::IgnoreLine;
                        i += 1;
                    } else if (matched as usize) < 4 && b == b"data"[matched as usize] {
                        self.line_state = SseLineState::Header(matched + 1);
                        i += 1;
                    } else if matched == 4 && b == b':' {
                        self.start_sse_data_line(out);
                        if !self.skipping {
                            self.line_state = SseLineState::DataAfterColon;
                        }
                        i += 1;
                    } else {
                        self.line_state = SseLineState::IgnoreLine;
                        i += 1;
                    }
                }
            }
        }
    }

    fn consume_sse_eol(&mut self, bytes: &[u8], i: usize) -> usize {
        self.line_state = SseLineState::Header(0);
        if bytes[i] == CR {
            if i + 1 < bytes.len() {
                if bytes[i + 1] == LF {
                    return i + 2;
                }
            } else {
                self.trailing_cr = true;
            }
        }
        i + 1
    }

    fn start_sse_data_line(&mut self, out: &mut Vec<Option<String>>) {
        if self.skipping {
            return;
        }
        if self.has_data {
            if self.buf.len() >= self.max_bytes {
                self.mark_sse_oversized(out);
                return;
            }
            self.buf.push(LF);
        } else {
            self.has_data = true;
        }
    }

    fn append_sse_data(&mut self, chunk: &[u8], out: &mut Vec<Option<String>>) {
        if chunk.is_empty() || self.skipping {
            return;
        }
        if self.buf.len().saturating_add(chunk.len()) > self.max_bytes {
            self.mark_sse_oversized(out);
            return;
        }
        self.buf.extend_from_slice(chunk);
    }

    fn mark_sse_oversized(&mut self, out: &mut Vec<Option<String>>) {
        release_buffer(&mut self.buf);
        self.has_data = false;
        self.skipping = true;
        self.line_state = SseLineState::IgnoreLine;
        out.push(None);
    }

    fn finish_sse_event(&mut self, out: &mut Vec<Option<String>>) {
        if self.skipping {
            self.skipping = false;
            self.has_data = false;
            release_buffer(&mut self.buf);
            return;
        }
        if self.has_data {
            self.has_data = false;
            out.push(Some(take_or_decode(&mut self.buf)));
        }
    }

    fn finish_sse(&mut self, out: &mut Vec<Option<String>>) {
        if matches!(self.line_state, SseLineState::Header(4)) && !self.skipping {
            self.start_sse_data_line(out);
        }
        self.finish_sse_event(out);
        self.line_state = SseLineState::Header(0);
        self.trailing_cr = false;
        self.has_data = false;
        self.skipping = false;
        self.buf = Vec::new();
    }
}

fn is_acp_blank(text: &str) -> bool {
    text.chars()
        .all(|ch| ch.is_whitespace() || ch == '\u{FEFF}')
}

fn release_buffer(buf: &mut Vec<u8>) {
    if buf.capacity() > RETAIN_CAPACITY {
        *buf = Vec::new();
    } else {
        buf.clear();
    }
}

fn take_or_decode(buf: &mut Vec<u8>) -> String {
    if buf.capacity() > RETAIN_CAPACITY {
        let owned = std::mem::take(buf);
        match String::from_utf8(owned) {
            Ok(s) => s,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        }
    } else {
        let s = String::from_utf8_lossy(buf).into_owned();
        buf.clear();
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(protocol: &str, max_bytes: usize, chunks: &[&[u8]]) -> Vec<Option<String>> {
        let mut dec = AgentDecoder::new(protocol, max_bytes).unwrap();
        let mut out = Vec::new();
        for chunk in chunks {
            out.extend(dec.push(chunk));
        }
        out.extend(dec.finish());
        out
    }

    fn some(values: &[&str]) -> Vec<Option<String>> {
        values.iter().map(|s| Some((*s).to_owned())).collect()
    }

    #[test]
    fn validates_new_args() {
        assert!(AgentDecoder::new("other", 16).is_err());
        assert!(AgentDecoder::new("jsonl", 0).is_err());
        assert!(AgentDecoder::new("acp", 0).is_err());
        assert!(AgentDecoder::new("sse", 0).is_err());
    }

    #[test]
    fn jsonl_framing_unicode_and_limits() {
        let input = concat!(
            "{\"a\":1}\r\n\n\r\n",
            "   \n",
            "{\"u\":\"\u{72D0}\u{72F8}a\u{2028}b\u{2029}c\"}\n",
            "{\"tail\":true}\r"
        )
        .as_bytes();
        let expected = some(&[
            "{\"a\":1}",
            "   ",
            "{\"u\":\"\u{72D0}\u{72F8}a\u{2028}b\u{2029}c\"}",
            "{\"tail\":true}",
        ]);
        assert_eq!(decode("jsonl", 128, &[input]), expected);
        let one_byte: Vec<&[u8]> = input.chunks(1).collect();
        assert_eq!(decode("jsonl", 128, &one_byte), expected);
        // Lossy UTF-8, exact max_bytes with split CRLF, double CR overlimit, single/multi oversize.
        assert_eq!(
            decode("jsonl", 16, &[b"a\xFFb\n", b"\xE2\x82"]),
            some(&["a\u{FFFD}b", "\u{FFFD}"])
        );
        assert_eq!(
            decode("jsonl", 3, &[b"abc\r", b"\n", b"def\r"]),
            some(&["abc", "def"])
        );
        assert_eq!(
            decode("jsonl", 3, &[b"abc\r", b"\r\n", b"    \n", b" x \n"]),
            vec![None, None, Some(" x ".to_owned())]
        );
        assert_eq!(
            decode(
                "jsonl",
                4,
                &[b"ok1\ntoo_long\nok2\n123", b"456", b"789\nok3\n99999"]
            ),
            vec![
                Some("ok1".to_owned()),
                None,
                Some("ok2".to_owned()),
                None,
                Some("ok3".to_owned()),
                None
            ]
        );
    }

    #[test]
    fn acp_bom_blank_lines_and_overlimit_recovery() {
        let chunks: &[&[u8]] = &[
            b"\xEF",
            b"\xBB",
            b"\xBF   \t \r\n",
            b"\xE2\x80\xA8\n",
            b"{\"id\":1}\r\n",
            b"oversized_line\n",
            b"{\"id\":2}",
        ];
        assert_eq!(
            decode("acp", 10, chunks),
            vec![
                Some("{\"id\":1}".to_owned()),
                None,
                Some("{\"id\":2}".to_owned())
            ]
        );
        assert_eq!(decode("acp", 8, &[b"\xEF\xBB"]), some(&["\u{FFFD}"]));
    }

    #[test]
    fn sse_bom_multiline_crlf_comments_and_limits() {
        let stream = concat!(
            "\u{FEFF}: heartbeat\r\n\r\n",
            "event: delta\r\n",
            "data: {\"a\":1,\r\n",
            ": mid comment\r\n",
            "data: \"b\":\"\u{4F60}\u{597D}\"}\r\n\r\n",
            "data:no-space\rdata:  two\rdata:\ttab\rdata:\rdata\r\r",
            "data: tail-1\ndata: tail-2"
        )
        .as_bytes();
        let expected = some(&[
            "{\"a\":1,\n\"b\":\"\u{4F60}\u{597D}\"}",
            "no-space\n two\n\ttab\n\n",
            "tail-1\ntail-2",
        ]);
        assert_eq!(decode("sse", 128, &[stream]), expected);
        let one_byte: Vec<&[u8]> = stream.chunks(1).collect();
        assert_eq!(decode("sse", 128, &one_byte), expected);
        assert_eq!(
            decode("sse", 64, &[b"data: a\r", b"", b"\ndata: b\r\n\r", b"\n"]),
            some(&["a\nb"])
        );
        // Ignored comments/fields do not count toward limit; oversized events emit None once.
        let huge_comment = format!(": {}\n", "c".repeat(256));
        assert_eq!(
            decode(
                "sse",
                5,
                &[
                    b"data: ab\n",
                    huge_comment.as_bytes(),
                    b"event: very_long_event_name\n",
                    b"data: cd\n\n",
                    b"data: 123\n",
                    b"data: 456\n",
                    b"data: 789\n\n",
                    b"data: ok\n\n",
                    b"data: 12345\n",
                    b"data",
                ]
            ),
            vec![Some("ab\ncd".to_owned()), None, Some("ok".to_owned()), None]
        );
        assert_eq!(decode("sse", 3, &[b"data: abc\ndata"]), vec![None]);
    }

    #[test]
    fn releases_peak_capacity_after_large_record() {
        let mut dec = AgentDecoder::new("jsonl", 256 * 1024).unwrap();
        assert!(dec.push(&vec![b'x'; 100 * 1024]).is_empty());
        assert!(dec.buf.capacity() >= 100 * 1024);
        assert_eq!(dec.push(b"\n").len(), 1);
        assert!(dec.buf.capacity() <= RETAIN_CAPACITY);
    }
}
