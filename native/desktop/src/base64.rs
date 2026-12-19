//! Canonical base64 for bounded local IPC payloads.

pub(crate) fn encode_base64(raw: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(raw.len().div_ceil(3) * 4);
    for chunk in raw.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        let digit = |n: u8| TABLE[usize::from(n & 63)] as char;
        encoded.push(digit(a >> 2));
        encoded.push(digit((a << 4) | (b >> 4)));
        encoded.push(if chunk.len() >= 2 {
            digit((b << 2) | (c >> 6))
        } else {
            '='
        });
        encoded.push(if chunk.len() == 3 { digit(c) } else { '=' });
    }
    encoded
}

pub(crate) fn decode_base64(input: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let raw = input.as_bytes();
    let (chunks, remainder) = raw.as_chunks::<4>();
    if chunks.is_empty() || !remainder.is_empty() {
        return None;
    }
    let max_encoded = max_bytes.div_ceil(3) * 4;
    if raw.len() > max_encoded {
        return None;
    }
    let mut out = Vec::with_capacity(chunks.len() * 3);
    let total_chunks = chunks.len();
    for (idx, chunk) in chunks.iter().enumerate() {
        let last = idx + 1 == total_chunks;
        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        match (chunk[2], chunk[3]) {
            (b'=', b'=') => {
                if !last || (b & 0x0F) != 0 {
                    return None;
                }
                out.push((a << 2) | (b >> 4));
            }
            (c_byte, b'=') => {
                let c = b64_val(c_byte)?;
                if !last || (c & 0x03) != 0 {
                    return None;
                }
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (c >> 2));
            }
            (b'=', _) => return None,
            (c_byte, d_byte) => {
                let c = b64_val(c_byte)?;
                let d = b64_val(d_byte)?;
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (c >> 2));
                out.push((c << 6) | d);
            }
        }
        if out.len() > max_bytes {
            return None;
        }
    }
    Some(out)
}

fn b64_val(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}
