//! Unicode search folding, UTF-16 highlight span matching, and snippet extraction
//! matching `@shared/search-fold` and `src/agent-host/search/snippet.ts`.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use napi_derive::napi;

use crate::js_text::{is_js_whitespace, utf16_len};

const SNIPPET_LEAD_UNITS: usize = 24;
const SNIPPET_SPAN_UNITS: usize = 160;

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchTextSpan {
    pub start: u32,
    pub end: u32,
}

#[inline]
pub(crate) fn is_fast_foldable(text: &str) -> bool {
    if text.is_ascii() {
        return true;
    }
    text.chars()
        .all(|ch| ch.is_ascii() || ('\u{4E00}'..='\u{9FFF}').contains(&ch))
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
    use unicode_normalization::char::{decompose_canonical, is_combining_mark};

    if is_hangul_syllable(ch) {
        out.push(ch);
        return;
    }
    if ch.is_ascii() && (ascii_simple_lower || ch != 'I') {
        out.push(ch.to_ascii_lowercase());
        return;
    }
    // Removing all marks makes their canonical ordering immaterial. Decompose
    // one scalar at a time so every output unit still maps to the source.
    decompose_canonical(ch, |base| {
        if !is_combining_mark(base) {
            if !ascii_simple_lower && base == 'I' {
                out.push('\u{0131}');
            } else {
                out.extend(base.to_lowercase());
            }
        }
    });
}

/// Folds `text` by removing case and combining marks while keeping Hangul syllables composed,
/// matching `@shared/search-fold` `foldBulk`.
pub(crate) fn fold_bulk(text: &str, ascii_simple_lower: bool) -> String {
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
pub(crate) fn fold_with_map(text: &str, ascii_simple_lower: bool) -> (String, Vec<usize>) {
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

/// Builds a one-line snippet around the first occurrence of `word` in `folded`, mapping back to
/// exact UTF-16 offsets in `text` even when folding changed UTF-16 length (decomposed accents,
/// Hangul NFD, combining marks, or case expansions), without splitting surrogate pairs.
pub(crate) fn build_snippet(
    text: &str,
    folded: &str,
    word: &str,
    ascii_simple_lower: bool,
) -> String {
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

    // Map UTF-16 cut offsets to UTF-8 byte indices, matching JS surrogate-pair adjustments:
    // `if (start > 0 && isLowSurrogate(text.charCodeAt(start))) start++`
    // `if (end < text.length && isLowSurrogate(text.charCodeAt(end))) end--`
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

/// Finds all non-overlapping merged highlight spans in `folded` as JS UTF-16 `[start, end)`
/// code-unit indices, matching `@shared/search-fold` `matchSpans`.
pub(crate) fn match_spans_utf16(
    folded: &str,
    words: &[String],
    limit: usize,
) -> Vec<SearchTextSpan> {
    if limit == 0 || words.is_empty() || folded.is_empty() {
        return Vec::new();
    }
    let mut unique: Vec<&str> = Vec::with_capacity(words.len());
    for word in words {
        if !word.is_empty() && !unique.contains(&word.as_str()) {
            unique.push(word.as_str());
        }
    }
    if unique.is_empty() {
        return Vec::new();
    }

    let mut byte_spans: Vec<(usize, usize)> = Vec::new();
    if let [word] = unique.as_slice() {
        for (pos, matched) in folded.match_indices(word).take(limit) {
            byte_spans.push((pos, pos + matched.len()));
        }
    } else {
        let mut streams: Vec<_> = unique
            .iter()
            .map(|word| folded.match_indices(word))
            .collect();
        let mut heap = BinaryHeap::new();
        for (idx, stream) in streams.iter_mut().enumerate() {
            if let Some((pos, _)) = stream.next() {
                heap.push(Reverse((pos, idx)));
            }
        }
        while let Some(Reverse((pos, idx))) = heap.pop() {
            let end = pos + unique[idx].len();
            if let Some(last) = byte_spans.last_mut()
                && pos < last.1
            {
                if end > last.1 {
                    last.1 = end;
                }
            } else {
                if byte_spans.len() >= limit {
                    break;
                }
                byte_spans.push((pos, end));
            }
            if let Some((next_pos, _)) = streams[idx].next() {
                heap.push(Reverse((next_pos, idx)));
            }
        }
    }

    if folded.is_ascii() {
        return byte_spans
            .into_iter()
            .map(|(start, end)| SearchTextSpan {
                start: start as u32,
                end: end as u32,
            })
            .collect();
    }

    let mut out = Vec::with_capacity(byte_spans.len());
    let mut cursor_byte = 0usize;
    let mut cursor_u16 = 0usize;
    for (start_byte, end_byte) in byte_spans {
        cursor_u16 += utf16_len(&folded[cursor_byte..start_byte]);
        let start_u16 = cursor_u16;
        cursor_u16 += utf16_len(&folded[start_byte..end_byte]);
        let end_u16 = cursor_u16;
        cursor_byte = end_byte;
        out.push(SearchTextSpan {
            start: start_u16 as u32,
            end: end_u16 as u32,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_ascii_accents_hangul_greek_math_and_turkish_identically_to_js() {
        assert_eq!(fold_bulk("Fix the CAFÉ menu", true), "fix the cafe menu");
        assert_eq!(fold_bulk("Cafe\u{0301} menu", true), "cafe menu");
        assert_eq!(fold_bulk("a ≠ b", true), "a = b");
        // Greek word-final Sigma folds to medial sigma U+03C3 (matching per-char foldChar).
        assert_eq!(fold_bulk("ΣΟΦΟΣ", true), "σοφοσ");
        // Turkish dotless i when ascii_simple_lower is false.
        assert_eq!(fold_bulk("I İ Ì", false), "ı ı ı");
        assert_eq!(fold_bulk("I İ Ì", true), "i i i");
        // Hangul syllables stay composed (NFC), and decomposed Hangul Jamo composes into syllables.
        assert_eq!(fold_bulk("한", true), "한");
        assert_eq!(fold_bulk("\u{1112}\u{1161}\u{11AB}", true), "한");
        assert_eq!(fold_bulk("한글 검색", true), "한글 검색");
    }

    #[test]
    fn fold_with_map_tracks_exact_utf16_offsets() {
        let text = "🦊Cafe\u{0301}!";
        let (folded, from) = fold_with_map(text, true);
        assert_eq!(folded, "🦊cafe!");
        // 🦊 is 2 UTF-16 units (0, 0), C=2, a=3, f=4, e=5, combining acute (6) dropped, !=7, end=8.
        assert_eq!(from, vec![0, 0, 2, 3, 4, 5, 7, 8]);

        // Decomposed Hangul Jamo maps back to the start of the syllable in the original text.
        let (hangul_folded, hangul_from) = fold_with_map("\u{1112}\u{1161}\u{11AB}!", true);
        assert_eq!(hangul_folded, "한!");
        assert_eq!(hangul_from, vec![0, 3, 4]);
    }

    #[test]
    fn builds_snippets_for_decomposed_accents_hangul_and_surrogate_pairs() {
        let decomposed = format!("{}Cafe\u{0301} menu special", "prefix ".repeat(10));
        let folded_decomposed = fold_bulk(&decomposed, true);
        let snip = build_snippet(&decomposed, &folded_decomposed, "cafe", true);
        assert!(snip.starts_with('\u{2026}'));
        assert!(snip.contains("Cafe\u{0301} menu"));

        let hangul = format!(
            "{}한글 검색어 확인{}",
            "머리말 ".repeat(12),
            " 꼬리말".repeat(60)
        );
        let folded_hangul = fold_bulk(&hangul, true);
        let word = fold_bulk("검색어", true);
        let hsnip = build_snippet(&hangul, &folded_hangul, &word, true);
        assert!(hsnip.starts_with('\u{2026}'));
        assert!(hsnip.ends_with('\u{2026}'));
        assert!(hsnip.contains("한글 검색어 확인"));

        let short = "한글 검색어 확인";
        assert_eq!(
            build_snippet(short, &fold_bulk(short, true), &word, true),
            short
        );

        // Surrogate pair right at the cut boundaries.
        let emoji = format!("a{}needle{}z", "🦊".repeat(15), "🦊".repeat(90));
        let folded_emoji = fold_bulk(&emoji, true);
        let esnip = build_snippet(&emoji, &folded_emoji, "needle", true);
        assert!(esnip.starts_with('\u{2026}'));
        assert!(esnip.ends_with('\u{2026}'));
        assert!(esnip.contains("needle"));
    }

    #[test]
    fn match_spans_utf16_merges_overlaps_and_uses_utf16_code_units() {
        // 🦊 is 2 UTF-16 units: "🦊foobar 🦊foo"
        let folded = "🦊foobar 🦊foo";
        let spans = match_spans_utf16(folded, &["foo".to_owned(), "foobar".to_owned()], 10);
        assert_eq!(
            spans,
            vec![
                SearchTextSpan { start: 2, end: 8 },
                SearchTextSpan { start: 11, end: 14 },
            ]
        );
    }
}
