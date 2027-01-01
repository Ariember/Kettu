//! String semantics at the JavaScript boundary, independent of the host locale.

use std::cmp::Ordering;

pub use kettu_host_core::search::fold::{is_js_whitespace, trim_js, utf16_len};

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
