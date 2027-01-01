//! Pure-Rust search helpers shared between the host kernel and GPUI desktop.

pub mod fold;

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::ops::Range;

/// Returns `true` when `text` contains only ASCII and common CJK Unified Ideographs
/// (`U+4E00..=U+9FFF`), which have no canonical decompositions, combining marks,
/// or multi-byte case expansions.
#[inline]
pub fn is_fast_foldable(text: &str) -> bool {
    if text.is_ascii() {
        return true;
    }
    text.chars()
        .all(|ch| ch.is_ascii() || ('\u{4E00}'..='\u{9FFF}').contains(&ch))
}

// SQLite and GPUI prepare the query once, outside the per-row loop. Repeated
// words from other callers still produce identical spans and merge naturally.
fn merged_matches<S: AsRef<str>>(
    folded: &str,
    words: &[S],
    limit: usize,
    mut spans: Option<&mut Vec<Range<usize>>>,
) -> usize {
    if limit == 0 || words.is_empty() || folded.is_empty() {
        return 0;
    }
    if let [word] = words {
        let word = word.as_ref();
        if word.is_empty() {
            return 0;
        }
        let found = folded.match_indices(word).take(limit);
        let Some(spans) = spans else {
            return found.count();
        };
        spans.extend(found.map(|(pos, matched)| pos..pos + matched.len()));
        return spans.len();
    }

    let mut streams: Vec<_> = words
        .iter()
        .map(|word| folded.match_indices(word.as_ref()))
        .collect();
    let mut heap = BinaryHeap::with_capacity(streams.len());
    for (idx, stream) in streams.iter_mut().enumerate() {
        if !words[idx].as_ref().is_empty()
            && let Some((pos, _)) = stream.next()
        {
            heap.push(Reverse((pos, idx)));
        }
    }

    let mut count = 0;
    let mut end = 0;
    while let Some(Reverse((pos, idx))) = heap.pop() {
        let next_end = pos + words[idx].as_ref().len();
        if pos >= end {
            if count == limit {
                break;
            }
            count += 1;
            if let Some(out) = spans.as_deref_mut() {
                out.push(pos..next_end);
            } else if count == limit {
                // A count is final immediately. A highlight can still extend at the limit.
                return count;
            }
        } else if next_end > end
            && let Some(out) = spans.as_deref_mut()
        {
            out[count - 1].end = next_end;
        }
        end = end.max(next_end);
        if let Some((next_pos, _)) = streams[idx].next() {
            heap.push(Reverse((next_pos, idx)));
        }
    }
    count
}

/// Finds up to `limit` non-overlapping UTF-8 byte spans matching any non-empty
/// word in `words` against already-folded `folded`.
///
/// Strictly overlapping matches (`pos < prev.end`) are merged into a single
/// span, while adjacent matches (`pos == prev.end`) remain distinct.
pub fn find_match_byte_spans<S: AsRef<str>>(
    folded: &str,
    words: &[S],
    limit: usize,
) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    merged_matches(folded, words, limit, Some(&mut spans));
    spans
}

/// Counts up to `limit` non-overlapping merged match spans in `folded` without
/// allocating the output span list.
pub fn count_match_byte_spans<S: AsRef<str>>(folded: &str, words: &[S], limit: usize) -> usize {
    merged_matches(folded, words, limit, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_fast_foldable_accepts_ascii_and_common_cjk_only() {
        assert!(is_fast_foldable(""));
        assert!(is_fast_foldable("Hello, world! 123\n\t"));
        assert!(is_fast_foldable("中文测试123ABC"));
        assert!(is_fast_foldable("\u{4E00}\u{9FFF}"));

        // Punctuation outside ASCII/U+4E00..=U+9FFF, combining marks, Hangul,
        // accented Latin, and astral emoji must take the general path.
        assert!(!is_fast_foldable("你好，世界"));
        assert!(!is_fast_foldable("café"));
        assert!(!is_fast_foldable("cafe\u{0301}"));
        assert!(!is_fast_foldable("İstanbul"));
        assert!(!is_fast_foldable("한글"));
        assert!(!is_fast_foldable("🦊"));
    }

    #[test]
    fn find_and_count_handle_empty_and_zero_limit_inputs() {
        assert!(find_match_byte_spans("", &["foo"], 10).is_empty());
        assert!(find_match_byte_spans("foo", &[] as &[&str], 10).is_empty());
        assert!(find_match_byte_spans("foo", &["", ""], 10).is_empty());
        assert!(find_match_byte_spans("foo", &["foo"], 0).is_empty());
        assert_eq!(count_match_byte_spans("foo", &["foo"], 0), 0);
        assert_eq!(count_match_byte_spans("foo", &["", ""], 10), 0);
    }

    #[test]
    fn merges_overlaps_keeps_adjacent_distinct_and_deduplicates_words() {
        assert_eq!(
            find_match_byte_spans("aaaaa", &["aa"], 10),
            vec![0..2, 2..4]
        );
        assert_eq!(
            find_match_byte_spans("foofoo", &["foo", "", "foo"], 10),
            vec![0..3, 3..6]
        );
        assert_eq!(
            find_match_byte_spans("foobar", &["foo", "bar"], 10),
            vec![0..3, 3..6]
        );
        assert_eq!(
            find_match_byte_spans("foobar", &["foo", "foobar"], 10),
            vec![0..6]
        );
        assert_eq!(
            find_match_byte_spans("foobar", &["foobar", "foo"], 10),
            vec![0..6]
        );
        assert_eq!(
            find_match_byte_spans("aba", &["a", "ab"], 10),
            vec![0..2, 2..3]
        );

        // Multi-byte UTF-8 overlapping terms merge on valid char boundaries.
        let cjk = "代码字";
        assert_eq!(
            find_match_byte_spans(cjk, &["代码", "码字"], 10),
            vec![0..9]
        );
        assert_eq!(count_match_byte_spans(cjk, &["代码", "码字"], 10), 1);
    }

    #[test]
    fn limit_allows_overlapping_extension_of_last_span_and_caps_adjacent_spans() {
        // Overlapping words at limit=1 still extend the first span before breaking.
        assert_eq!(
            find_match_byte_spans("foobar foo", &["foo", "foobar"], 1),
            vec![0..6]
        );
        assert_eq!(
            find_match_byte_spans("foobar foo", &["foo", "foobar", "bar"], 1),
            vec![0..6]
        );
        assert_eq!(
            count_match_byte_spans("foobar foo", &["foo", "foobar", "bar"], 1),
            1
        );

        // Adjacent spans each count toward the limit.
        assert_eq!(
            find_match_byte_spans("foofoofoo", &["foo"], 2),
            vec![0..3, 3..6]
        );
        assert_eq!(
            find_match_byte_spans("foobarbaz", &["foo", "bar", "baz"], 2),
            vec![0..3, 3..6]
        );
        assert_eq!(
            count_match_byte_spans("foobarbaz", &["foo", "bar", "baz"], 2),
            2
        );
    }
}
