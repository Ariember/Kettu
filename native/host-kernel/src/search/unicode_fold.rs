//! UTF-16 highlight spans for the Node search bindings.

use kettu_host_core::find_match_byte_spans;
pub(crate) use kettu_host_core::search::fold::{build_snippet, fold_bulk};
use napi_derive::napi;

use crate::js_text::utf16_len;

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchTextSpan {
    pub start: u32,
    pub end: u32,
}

/// Finds all non-overlapping merged highlight spans in `folded` as JS UTF-16 `[start, end)`
/// code-unit indices.
pub(crate) fn match_spans_utf16(
    folded: &str,
    words: &[String],
    limit: usize,
) -> Vec<SearchTextSpan> {
    let byte_spans = find_match_byte_spans(folded, words, limit);
    if byte_spans.is_empty() {
        return Vec::new();
    }

    if folded.is_ascii() {
        return byte_spans
            .into_iter()
            .map(|span| SearchTextSpan {
                start: span.start as u32,
                end: span.end as u32,
            })
            .collect();
    }

    let mut out = Vec::with_capacity(byte_spans.len());
    let mut cursor_byte = 0usize;
    let mut cursor_u16 = 0usize;
    for span in byte_spans {
        cursor_u16 += utf16_len(&folded[cursor_byte..span.start]);
        let start_u16 = cursor_u16;
        cursor_u16 += utf16_len(&folded[span.start..span.end]);
        let end_u16 = cursor_u16;
        cursor_byte = span.end;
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
    use kettu_host_core::search::fold::fold_with_map;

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
    fn folded_matches_cover_whole_syllables_and_combining_marks() {
        for (text, query, expected) in [
            ("강 가", "가", (2, 3)),
            ("서울강", "서울강", (0, 3)),
            ("한강 서울강", "울강", (4, 6)),
            ("\u{1100}\u{1161}\u{11a8} \u{1100}\u{1161}", "가", (4, 6)),
            ("강 가", "\u{1100}\u{1161}", (2, 3)),
            ("le Café", "cafe", (3, 7)),
            ("le Cafe\u{301}", "café", (3, 8)),
            ("το τέλος εδώ", "ΤΕΛΟΣ", (3, 8)),
            ("ΤΟ ΤΕΛΟΣ ΕΔΩ", "τέλος", (3, 8)),
            ("το τε\u{301}λος", "ΤΕΛΟΣ", (3, 9)),
        ] {
            let (folded, from) = fold_with_map(text, true);
            assert_eq!(from.len(), utf16_len(&folded) + 1);
            let spans = match_spans_utf16(&folded, &[fold_bulk(query, true)], 10);
            assert_eq!(spans.len(), 1, "{text:?}");
            let span = &spans[0];
            assert_eq!(
                (from[span.start as usize], from[span.end as usize]),
                expected,
                "{text:?}"
            );
        }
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

    #[test]
    fn match_spans_utf16_keeps_adjacent_distinct_and_respects_limit_and_duplicates() {
        let folded = "🦊foobar 🦊foo";
        assert_eq!(
            match_spans_utf16(
                folded,
                &[
                    "foo".to_owned(),
                    String::new(),
                    "bar".to_owned(),
                    "foo".to_owned()
                ],
                10,
            ),
            vec![
                SearchTextSpan { start: 2, end: 5 },
                SearchTextSpan { start: 5, end: 8 },
                SearchTextSpan { start: 11, end: 14 },
            ]
        );
        // Limit=1 still merges overlapping words into the first span.
        assert_eq!(
            match_spans_utf16(folded, &["foo".to_owned(), "foobar".to_owned()], 1),
            vec![SearchTextSpan { start: 2, end: 8 }]
        );
        assert!(match_spans_utf16(folded, &["foo".to_owned()], 0).is_empty());
    }
}
