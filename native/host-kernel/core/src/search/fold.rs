//! Unicode folding, UTF-16 offsets and snippets shared by desktop and Node search.

use super::is_fast_foldable;
use unicode_normalization::char::{decompose_canonical, is_combining_mark};

const CONVERSATION_QUERY_MIN: usize = 2;
const SNIPPET_LEAD_UNITS: usize = 24;
const SNIPPET_SPAN_UNITS: usize = 160;
const FINAL_SIGMA: char = '\u{03C2}';
const MEDIAL_SIGMA: char = '\u{03C3}';

#[inline]
pub fn is_js_whitespace(ch: char) -> bool {
    // ECMAScript includes BOM but excludes the Unicode Next Line character.
    ch == '\u{FEFF}' || (ch != '\u{0085}' && ch.is_whitespace())
}

#[inline]
pub fn trim_js(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

#[inline]
pub fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    // Each UTF-8 leading byte contributes one unit, plus one for a surrogate pair.
    text.bytes()
        .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}

/// Returns the longest UTF-8 prefix of `s` whose UTF-16 code-unit length is at most `max_units`,
/// never splitting a surrogate pair.
pub fn slice_utf16(s: &str, max_units: usize) -> &str {
    if max_units == 0 {
        return "";
    }
    if s.len() <= max_units {
        return s;
    }
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        let ch_units = ch.len_utf16();
        if units + ch_units > max_units {
            return &s[..byte_idx];
        }
        units += ch_units;
    }
    s
}

#[inline]
fn is_hangul_syllable(ch: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&ch)
}

/// Composes a Hangul vowel or trailing consonant onto a preceding leading consonant or LV syllable,
/// matching `joinHangul` in `@shared/search-fold`.
#[inline]
fn join_hangul(before: char, ch: char) -> Option<char> {
    let b = before as u32;
    let c = ch as u32;
    if (0x1100..=0x1112).contains(&b) && (0x1161..=0x1175).contains(&c) {
        let s_index = (b - 0x1100) * 588 + (c - 0x1161) * 28;
        return char::from_u32(0xAC00 + s_index);
    }
    if (0xAC00..=0xD7A3).contains(&b)
        && (b - 0xAC00).is_multiple_of(28)
        && (0x11A8..=0x11C2).contains(&c)
    {
        return char::from_u32(b + (c - 0x11A7));
    }
    None
}

#[inline]
fn fold_char_into(ch: char, ascii_simple_lower: bool, out: &mut String) {
    if is_hangul_syllable(ch) {
        out.push(ch);
        return;
    }
    if ch.is_ascii() && (ascii_simple_lower || ch != 'I') {
        out.push(ch.to_ascii_lowercase());
        return;
    }
    decompose_canonical(ch, |base| {
        if !is_combining_mark(base) {
            if !ascii_simple_lower && base == 'I' {
                out.push('\u{0131}');
            } else {
                for lc in base.to_lowercase() {
                    out.push(if lc == FINAL_SIGMA { MEDIAL_SIGMA } else { lc });
                }
            }
        }
    });
}

/// Folds `text` by removing case and combining marks while keeping Hangul syllables composed,
/// matching `@shared/search-fold` `foldBulk`.
pub fn fold_bulk(text: &str, ascii_simple_lower: bool) -> String {
    if text.is_empty() {
        return String::new();
    }
    if ascii_simple_lower && text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(text.len());
    if is_fast_foldable(text) {
        for ch in text.chars() {
            if !ascii_simple_lower && ch == 'I' {
                out.push('\u{0131}');
            } else if ch.is_ascii() {
                out.push(ch.to_ascii_lowercase());
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    for ch in text.chars() {
        if ('\u{1161}'..='\u{11C2}').contains(&ch)
            && let Some(prev) = out.chars().next_back()
            && let Some(joined) = join_hangul(prev, ch)
        {
            out.pop();
            out.push(joined);
            continue;
        }
        fold_char_into(ch, ascii_simple_lower, &mut out);
    }
    out
}

/// Folds `text` and builds the exact UTF-16 index mapping `from`, where `from[i]` is the UTF-16
/// code-unit offset in `text` that produced folded UTF-16 unit `i`, plus a trailing sentinel
/// `utf16_len(text)`.
pub fn fold_with_map(text: &str, ascii_simple_lower: bool) -> (String, Vec<usize>) {
    if text.is_empty() {
        return (String::new(), vec![0]);
    }
    let mut out = String::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len() + 1);
    let mut orig_u16 = 0usize;
    for ch in text.chars() {
        if ('\u{1161}'..='\u{11C2}').contains(&ch)
            && let Some(prev) = out.chars().next_back()
            && let Some(joined) = join_hangul(prev, ch)
        {
            out.pop();
            out.push(joined);
            orig_u16 += ch.len_utf16();
            continue;
        }
        let before_bytes = out.len();
        fold_char_into(ch, ascii_simple_lower, &mut out);
        let added_u16 = utf16_len(&out[before_bytes..]);
        for _ in 0..added_u16 {
            from.push(orig_u16);
        }
        orig_u16 += ch.len_utf16();
    }
    from.push(orig_u16);
    (out, from)
}

/// Splits a query into folded whitespace-separated words, matching `@shared/search-fold` `queryWords`.
pub fn query_words(query: &str) -> Vec<String> {
    fold_bulk(query, true)
        .split(is_js_whitespace)
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Returns whether the folded words have at least 2 Unicode scalar values in total,
/// matching `@shared/search-fold` `longEnough`.
pub fn long_enough(words: &[String]) -> bool {
    let mut total = 0usize;
    for w in words {
        total += w.chars().count();
        if total >= CONVERSATION_QUERY_MIN {
            return true;
        }
    }
    false
}

/// Builds a one-line snippet around the first occurrence of `word` in `folded`, mapping back to
/// exact UTF-16 offsets in `text` without splitting surrogate pairs.
pub fn build_snippet(text: &str, folded: &str, word: &str, ascii_simple_lower: bool) -> String {
    let text_u16_len = utf16_len(text);

    let at_u16 = if is_fast_foldable(text) {
        match folded.find(word) {
            Some(byte_idx) => utf16_len(&folded[..byte_idx]),
            None => 0,
        }
    } else {
        let (exact_folded, from) = fold_with_map(text, ascii_simple_lower);
        match exact_folded.find(word) {
            Some(byte_idx) => {
                let found_u16 = utf16_len(&exact_folded[..byte_idx]);
                from.get(found_u16).copied().unwrap_or(0)
            }
            None => 0,
        }
    };

    let mut start_u16 = at_u16.saturating_sub(SNIPPET_LEAD_UNITS);
    let mut end_u16 = at_u16.saturating_add(SNIPPET_SPAN_UNITS).min(text_u16_len);

    let mut start_byte = if start_u16 == 0 { 0 } else { text.len() };
    let mut end_byte = if end_u16 == 0 { 0 } else { text.len() };
    let mut found_start = start_u16 == 0;
    let mut found_end = end_u16 == 0 || end_u16 >= text_u16_len;

    if !found_start || !found_end {
        let mut u16_pos = 0usize;
        for (byte_idx, ch) in text.char_indices() {
            let w = ch.len_utf16();
            if !found_start {
                if start_u16 == u16_pos {
                    start_byte = byte_idx;
                    found_start = true;
                } else if w == 2 && start_u16 == u16_pos + 1 {
                    start_u16 += 1;
                    start_byte = byte_idx + ch.len_utf8();
                    found_start = true;
                }
            }
            if !found_end {
                if end_u16 == u16_pos {
                    end_byte = byte_idx;
                    found_end = true;
                } else if w == 2 && end_u16 == u16_pos + 1 {
                    end_u16 -= 1;
                    end_byte = byte_idx;
                    found_end = true;
                }
            }
            if found_start && found_end {
                break;
            }
            u16_pos += w;
        }
    }

    let slice = if start_byte < end_byte {
        &text[start_byte..end_byte]
    } else {
        ""
    };
    let mut out = String::with_capacity(slice.len().min(256) + 6);
    if start_u16 > 0 {
        out.push('\u{2026}');
    }
    let mut in_space = false;
    let mut wrote_any = false;
    for ch in slice.chars() {
        if is_js_whitespace(ch) {
            if wrote_any {
                in_space = true;
            }
        } else {
            if in_space {
                out.push(' ');
                in_space = false;
            }
            out.push(ch);
            wrote_any = true;
        }
    }
    if end_u16 < text_u16_len {
        out.push('\u{2026}');
    }
    out
}
