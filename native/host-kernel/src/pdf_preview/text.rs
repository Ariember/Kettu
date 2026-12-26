//! Parse the text operators supported by the desktop preview directly from Latin-1 bytes.
use super::{skip_space, space};
use memchr::{memchr, memchr_iter, memmem};

const MAX_INFO_BYTES: usize = 64 * 1024;

fn word(byte: &u8) -> bool {
    byte.is_ascii_alphanumeric() || *byte == b'_'
}

fn token(bytes: &[u8], marker: &[u8; 2]) -> Option<usize> {
    memchr_iter(marker[0], bytes).find(|&i| {
        bytes.get(i + 1) == Some(&marker[1])
            && (i == 0 || !word(&bytes[i - 1]))
            && !bytes.get(i + 2).is_some_and(word)
    })
}

// The info dictionary pattern accepts flat literals only. Text streams also
// support nested parentheses and escaped line breaks.
fn literal_end(bytes: &[u8], metadata: bool) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 1;
                if metadata && matches!(bytes.get(i), Some(b'\r' | b'\n')) {
                    return None;
                }
            }
            b'(' if metadata => return None,
            b'(' => depth += 1,
            b')' if depth == 0 => return Some(i),
            b')' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

fn literal(raw: &[u8], out: &mut String) {
    let mut bytes = raw.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(char::from(byte));
            continue;
        }
        let Some(escape) = bytes.next() else { break };
        match escape {
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'b' => out.push('\x08'),
            b'f' => out.push('\x0c'),
            b'\r' => {
                bytes.next_if_eq(&b'\n');
            }
            b'\n' => {}
            b'0'..=b'7' => {
                let mut value = escape - b'0';
                for _ in 0..2 {
                    let Some(digit) = bytes.next_if(|d| (b'0'..=b'7').contains(d)) else {
                        break;
                    };
                    value = (value << 3) | (digit - b'0');
                }
                out.push(char::from(value));
            }
            _ => out.push(char::from(escape)),
        }
    }
}

fn hex(raw: &[u8], out: &mut String) {
    let mut digits = raw.iter().copied().filter(|&b| !space(b));
    // As with Buffer.from(..., "hex"), an invalid pair ends the input. Only
    // a trailing unmatched digit at the actual end gets a zero nibble.
    let mut bytes = std::iter::from_fn(|| {
        let high = char::from(digits.next()?).to_digit(16)?;
        let low = char::from(digits.next().unwrap_or(b'0')).to_digit(16)?;
        Some(((high << 4) | low) as u8)
    })
    .fuse();
    let prefix = [bytes.next(), bytes.next()];
    if prefix == [Some(0xfe), Some(0xff)] {
        let units = std::iter::from_fn(|| Some(u16::from_be_bytes([bytes.next()?, bytes.next()?])));
        out.extend(char::decode_utf16(units).map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER)));
    } else {
        out.extend(prefix.into_iter().flatten().chain(bytes).map(char::from));
    }
}

pub(super) fn info(bytes: &[u8], key: &[u8]) -> Vec<String> {
    let needle = [b"/".as_slice(), key].concat();
    let mut text = None;
    let mut encoded = None;
    for offset in memmem::find_iter(bytes, &needle) {
        let field = skip_space(&bytes[offset + needle.len()..]);
        let Some((&opening, raw)) = field.split_first() else {
            break;
        };
        let raw = &raw[..raw.len().min(MAX_INFO_BYTES + 1)];
        match opening {
            b'(' if text.is_none() => {
                if let Some(end) = literal_end(raw, true) {
                    literal(&raw[..end], text.insert(String::new()));
                }
            }
            b'<' if encoded.is_none() => {
                if let Some(end) = raw
                    .iter()
                    .position(|&b| !b.is_ascii_hexdigit() && !space(b))
                    && end > 0
                    && raw[end] == b'>'
                {
                    hex(&raw[..end], encoded.insert(String::new()));
                }
            }
            _ => {}
        }
        if text.is_some() && encoded.is_some() {
            break;
        }
    }
    text.into_iter().chain(encoded).collect()
}

fn kerning_gap(after_minus: &[u8]) -> bool {
    // The original number window is 16 bytes including '-'. Fractions cannot
    // change which side of the -180 threshold the integer part falls on.
    let mut magnitude = 0u16;
    for &b in after_minus.iter().take(15) {
        if !b.is_ascii_digit() {
            break;
        }
        magnitude = magnitude * 10 + u16::from(b - b'0');
        if magnitude >= 180 {
            return true;
        }
    }
    false
}

fn line(mut block: &[u8]) -> String {
    let mut out = String::new();
    let mut array = String::new();
    let mut array_start = None;
    let mut has_parts = false;
    let mut hex_possible = true;
    while let Some((&ch, rest)) = block.split_first() {
        block = rest;
        match ch {
            b'[' if array_start.is_none() => {
                array_start = Some(out.len());
                array.clear();
                has_parts = false;
            }
            b']' => {
                let Some(start) = array_start.take() else {
                    continue;
                };
                out.truncate(start);
                let tail = skip_space(&rest[..rest.len().min(15)]);
                if has_parts && tail.starts_with(b"TJ") && !tail.get(2).is_some_and(word) {
                    out.push_str(&array);
                    out.push(' ');
                }
            }
            b'-' if array_start.is_some() && has_parts && kerning_gap(rest) => array.push(' '),
            b'<' if rest.first() == Some(&b'<') => {}
            b'(' | b'<' => {
                let (end, lookahead) = if ch == b'(' {
                    let Some(end) = literal_end(rest, false) else {
                        break;
                    };
                    (end, 16)
                } else {
                    let Some(end) = hex_possible.then(|| memchr(b'>', rest)).flatten() else {
                        // No later hex opener can close either.
                        hex_possible = false;
                        array_start = None;
                        continue;
                    };
                    (end, 15)
                };
                block = &rest[end + 1..];
                let tail = skip_space(&block[..block.len().min(lookahead)]);
                let show = tail.starts_with(b"Tj") || matches!(tail.first(), Some(b'\'' | b'"'));
                let decode = |out: &mut String| {
                    if ch == b'(' {
                        literal(&rest[..end], out);
                    } else {
                        hex(&rest[..end], out);
                    }
                };
                if array_start.is_some() {
                    let start = array.len();
                    decode(&mut array);
                    has_parts = true;
                    // Retain ordinary text operators in case the array never
                    // closes. A matching ']' discards them without rescanning.
                    if show {
                        out.push_str(&array[start..]);
                        out.push(' ');
                    }
                } else if show {
                    decode(&mut out);
                    out.push(' ');
                }
            }
            _ => {}
        }
    }
    out.pop();
    out
}

pub(super) fn visit_lines(content: &[u8], mut visit: impl FnMut(String) -> bool) -> bool {
    let mut rest = content;
    while let Some(start) = token(rest, b"BT") {
        let block = &rest[start + 2..];
        let Some(end) = token(block, b"ET") else {
            break;
        };
        let text = line(&block[..end]);
        if !text.is_empty() && !visit(text) {
            return false;
        }
        rest = &block[end + 2..];
    }
    true
}

#[cfg(test)]
mod tests;
