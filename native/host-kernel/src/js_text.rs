//! String semantics at the JavaScript boundary, independent of the host locale.

use std::cmp::Ordering;

/// Compares two strings in JavaScript UTF-16 code-unit order (`a < b ? -1 : a > b ? 1 : 0`).
/// UTF-8 order diverges from UTF-16 order between U+E000..=U+FFFF and astral code points
/// (U+10000..=U+10FFFF), so non-ASCII differences fall back to UTF-16 iteration from the shared
/// character boundary.
pub fn cmp_utf16(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let min_len = ab.len().min(bb.len());
    let mut i = 0usize;
    while i < min_len && ab[i] == bb[i] {
        i += 1;
    }
    if i == min_len {
        return ab.len().cmp(&bb.len());
    }
    if ab[i] < 0x80 && bb[i] < 0x80 {
        return ab[i].cmp(&bb[i]);
    }
    while i > 0 && (ab[i] & 0xC0) == 0x80 {
        i -= 1;
    }
    a[i..].encode_utf16().cmp(b[i..].encode_utf16())
}

pub fn is_js_whitespace(ch: char) -> bool {
    // ECMAScript includes BOM but excludes the Unicode Next Line character.
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
}

pub fn trim_js(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

pub fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    // Each UTF-8 leading byte contributes one UTF-16 unit. Four-byte
    // sequences contribute one more for the second half of the pair.
    text.bytes()
        .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}
