//! Search-index diff line extraction for unstructured and structured tool diffs.
//!
//! Runs synchronously on the thread database worker via N-API, avoiding JSON
//! serialization of large file bodies while matching JavaScript UTF-16 budgets,
//! whitespace trimming, line splitting, and balanced truncation semantics.

use std::collections::{HashMap, HashSet};

use napi_derive::napi;

use crate::diff::{DIFF_MAX_LINES, DIFF_MAX_MYERS_D, DiffLineOpType, common_edges, myers_core};
use crate::js_text::{trim_js as js_trim, utf16_len};

/// Maximum Myers edit distance for unstructured diffs before falling back to
/// linear frequency cancellation.
const MAX_UNSTRUCTURED_DIFF_EDIT_DISTANCE: usize = 256;

#[napi(object)]
#[derive(Debug, Clone)]
pub struct MessageDiffHunkInput {
    pub old_text: String,
    pub new_text: String,
}

/// Extracts balanced, deduplicated changed lines from an unstructured diff.
#[napi]
pub fn extract_message_diff_lines(
    old_text: String,
    new_text: String,
    budget: Option<u32>,
    seen: Option<Vec<String>>,
) -> Vec<String> {
    let limit = budget.map(|value| value as usize);
    extract_unstructured_lines(&old_text, &new_text, limit, seen.as_deref(), None)
}

/// Extracts balanced, deduplicated changed lines from structured diff hunks.
#[napi]
pub fn extract_structured_message_diff_lines(
    hunks: Vec<MessageDiffHunkInput>,
    budget: Option<u32>,
    seen: Option<Vec<String>>,
) -> Vec<String> {
    let limit = budget.map(|value| value as usize);
    extract_structured_lines(&hunks, limit, seen.as_deref(), None)
}

pub(crate) fn extract_unstructured_lines(
    old_text: &str,
    new_text: &str,
    budget: Option<usize>,
    seen: Option<&[String]>,
    seen_set: Option<&HashSet<String>>,
) -> Vec<String> {
    if matches!(budget, Some(0)) || old_text == new_text {
        return Vec::new();
    }

    let before = split_lines(old_text);
    let after = split_lines(new_text);
    let (old_mid, new_mid) = strip_common_edges(&before, &after);
    if old_mid.is_empty() && new_mid.is_empty() {
        return Vec::new();
    }

    let mut removed = Vec::new();
    let mut added = Vec::new();
    collect_middle_diff(
        old_mid,
        new_mid,
        Some(MAX_UNSTRUCTURED_DIFF_EDIT_DISTANCE),
        &mut removed,
        &mut added,
    );
    collect_balanced_diff_lines(&removed, &added, budget, seen, seen_set)
}

pub(crate) fn extract_structured_lines(
    hunks: &[MessageDiffHunkInput],
    budget: Option<usize>,
    seen: Option<&[String]>,
    seen_set: Option<&HashSet<String>>,
) -> Vec<String> {
    if matches!(budget, Some(0)) || hunks.is_empty() {
        return Vec::new();
    }

    let mut removed = Vec::new();
    let mut added = Vec::new();

    for hunk in hunks {
        if hunk.old_text == hunk.new_text {
            continue;
        }
        let before = split_lines(&hunk.old_text);
        let after = split_lines(&hunk.new_text);
        let (old_mid, new_mid) = strip_common_edges(&before, &after);
        collect_middle_diff(old_mid, new_mid, None, &mut removed, &mut added);
    }

    collect_balanced_diff_lines(&removed, &added, budget, seen, seen_set)
}

/// Splits on `\n` or `\r\n` and omits a single trailing empty sentinel, matching
/// JavaScript `text.split(/\r?\n/)` with a popped trailing `""`.
fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.lines().collect()
}

fn strip_common_edges<'b, 'a>(
    before: &'b [&'a str],
    after: &'b [&'a str],
) -> (&'b [&'a str], &'b [&'a str]) {
    let (start, end) = common_edges(before, after);
    (
        &before[start..before.len() - end],
        &after[start..after.len() - end],
    )
}

fn collect_middle_diff<'a>(
    old_mid: &[&'a str],
    new_mid: &[&'a str],
    max_distance: Option<usize>,
    removed: &mut Vec<&'a str>,
    added: &mut Vec<&'a str>,
) {
    if old_mid.is_empty() && new_mid.is_empty() {
        return;
    }
    if old_mid.is_empty() {
        added.extend_from_slice(new_mid);
        return;
    }
    if new_mid.is_empty() {
        removed.extend_from_slice(old_mid);
        return;
    }
    // Common edges are already stripped, so a single line on each side is guaranteed unequal.
    if old_mid.len() == 1 && new_mid.len() == 1 {
        removed.push(old_mid[0]);
        added.push(new_mid[0]);
        return;
    }

    // Structured hunks share the editor's budget. Raw edits have their own
    // distance bound so moving a line across a long file still indexes it.
    let lines = old_mid.len() + new_mid.len();
    let limit = max_distance.unwrap_or(DIFF_MAX_MYERS_D).min(lines);
    if (max_distance.is_some() || lines <= DIFF_MAX_LINES)
        && old_mid.len().abs_diff(new_mid.len()) <= limit
        && let Some(ops) = myers_core(old_mid, new_mid, limit)
    {
        let mut o_idx = 0usize;
        let mut n_idx = 0usize;
        for op in ops {
            match op {
                DiffLineOpType::Equal => {
                    o_idx += 1;
                    n_idx += 1;
                }
                DiffLineOpType::Delete => {
                    if let Some(&line) = old_mid.get(o_idx) {
                        removed.push(line);
                    }
                    o_idx += 1;
                }
                DiffLineOpType::Insert => {
                    if let Some(&line) = new_mid.get(n_idx) {
                        added.push(line);
                    }
                    n_idx += 1;
                }
            }
        }
        return;
    }

    diff_lines_by_frequency(old_mid, new_mid, removed, added);
}

/// Linear O(N + M) fallback that cancels unchanged lines by multiplicity and
/// preserves source order for net deletions and insertions.
fn diff_lines_by_frequency<'a>(
    a: &[&'a str],
    b: &[&'a str],
    removed: &mut Vec<&'a str>,
    added: &mut Vec<&'a str>,
) {
    let mut b_counts: HashMap<&'a str, usize> = HashMap::with_capacity(b.len().min(4096));
    for &line in b {
        *b_counts.entry(line).or_insert(0) += 1;
    }
    let mut a_counts: HashMap<&'a str, usize> = HashMap::with_capacity(a.len().min(4096));
    for &line in a {
        *a_counts.entry(line).or_insert(0) += 1;
    }

    for &line in a {
        if let Some(count) = b_counts.get_mut(line)
            && *count > 0
        {
            *count -= 1;
        } else {
            removed.push(line);
        }
    }
    for &line in b {
        if let Some(count) = a_counts.get_mut(line)
            && *count > 0
        {
            *count -= 1;
        } else {
            added.push(line);
        }
    }
}

/// Counts UTF-16 code units up to `cap`, stopping early so multi-megabyte lines
/// stay bounded by `O(cap)`.
#[inline]
fn utf16_len_capped(s: &str, cap: usize) -> usize {
    if cap == 0 {
        return 0;
    }
    let mut units = 0usize;
    for &b in s.as_bytes() {
        units += usize::from((b & 0xC0) != 0x80) + usize::from(b >= 0xF0);
        if units >= cap {
            return cap;
        }
    }
    units
}

/// Returns the longest valid UTF-8 prefix of `s` with at most `max_units` UTF-16
/// code units, never splitting a surrogate pair.
pub(crate) fn slice_utf16(s: &str, max_units: usize) -> &str {
    if max_units == 0 {
        return "";
    }
    // Every valid UTF-8 string satisfies `utf16_len(s) <= s.len()`.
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

struct LocalCollector<'s> {
    parts: Vec<String>,
    seen: HashSet<String>,
    external_seen: Option<&'s HashSet<String>>,
    max_seen_bytes: usize,
    total: usize,
    limit: Option<usize>,
}

impl<'s> LocalCollector<'s> {
    fn new(
        limit: Option<usize>,
        initial_seen: Option<&[String]>,
        external_seen: Option<&'s HashSet<String>>,
    ) -> Self {
        let mut seen = HashSet::new();
        let mut max_seen_bytes = 0usize;
        if let Some(items) = initial_seen {
            seen.reserve(items.len());
            for item in items {
                max_seen_bytes = max_seen_bytes.max(item.len());
                seen.insert(item.clone());
            }
        }
        if let Some(ext) = external_seen {
            for item in ext {
                max_seen_bytes = max_seen_bytes.max(item.len());
            }
        }
        Self {
            parts: Vec::new(),
            seen,
            external_seen,
            max_seen_bytes,
            total: 0,
            limit,
        }
    }

    #[inline]
    fn contains_seen(&self, value: &str) -> bool {
        if value.len() > self.max_seen_bytes {
            return false;
        }
        self.seen.contains(value)
            || self
                .external_seen
                .is_some_and(|external| external.contains(value))
    }

    fn push_text(&mut self, value: &str) {
        let trimmed = js_trim(value);
        if trimmed.is_empty() || self.contains_seen(trimmed) {
            return;
        }
        let piece = if let Some(limit) = self.limit {
            let sep = usize::from(!self.parts.is_empty());
            let Some(remaining) = limit.checked_sub(self.total.saturating_add(sep)) else {
                return;
            };
            if remaining == 0 {
                return;
            }
            let sliced = slice_utf16(trimmed, remaining);
            if sliced.is_empty() {
                return;
            }
            sliced
        } else {
            trimmed
        };
        let piece_len = utf16_len(piece);
        let owned = piece.to_owned();
        self.max_seen_bytes = self.max_seen_bytes.max(owned.len());
        self.seen.insert(owned.clone());
        self.parts.push(owned);
        self.total += piece_len + usize::from(self.parts.len() > 1);
    }

    fn push_lines(&mut self, lines: &[&str], budget: Option<usize>) {
        if matches!(budget, Some(0)) {
            return;
        }
        let start_total = self.total;
        let start_parts = self.parts.len();
        for &line in lines {
            if let Some(limit) = self.limit
                && self.total >= limit
            {
                break;
            }
            let Some(budget) = budget else {
                self.push_text(line);
                continue;
            };
            let had_prior = start_parts > 0 && self.parts.len() > start_parts;
            let used = self
                .total
                .saturating_sub(start_total)
                .saturating_sub(usize::from(had_prior));
            let sep = usize::from(self.parts.len() > start_parts);
            let Some(left) = budget.checked_sub(used.saturating_add(sep)) else {
                break;
            };
            if left == 0 {
                break;
            }
            let trimmed = js_trim(line);
            if trimmed.is_empty() || self.contains_seen(trimmed) {
                continue;
            }
            let candidate = slice_utf16(trimmed, left);
            if candidate.is_empty() {
                continue;
            }
            self.push_text(candidate);
        }
    }
}

fn measure_lines_up_to<'a>(lines: &[&'a str], collector: &LocalCollector<'_>, cap: usize) -> usize {
    if cap == 0 {
        return 0;
    }
    let mut local: HashSet<&'a str> = HashSet::new();
    let mut total = 0usize;
    for &line in lines {
        let trimmed = js_trim(line);
        if trimmed.is_empty() || collector.contains_seen(trimmed) || !local.insert(trimmed) {
            continue;
        }
        let sep = usize::from(total > 0);
        let need = cap.saturating_sub(total.saturating_add(sep));
        if need == 0 {
            return cap;
        }
        let len = utf16_len_capped(trimmed, need);
        total = total.saturating_add(sep).saturating_add(len);
        if total >= cap {
            return cap;
        }
    }
    total
}

fn collect_balanced_diff_lines(
    removed: &[&str],
    added: &[&str],
    budget: Option<usize>,
    initial_seen: Option<&[String]>,
    external_seen: Option<&HashSet<String>>,
) -> Vec<String> {
    if removed.is_empty() && added.is_empty() {
        return Vec::new();
    }
    if matches!(budget, Some(0)) {
        return Vec::new();
    }

    let mut collector = LocalCollector::new(budget, initial_seen, external_seen);
    let Some(remaining) = budget else {
        collector.push_lines(removed, None);
        collector.push_lines(added, None);
        return collector.parts;
    };

    let removed_len = measure_lines_up_to(removed, &collector, remaining);
    let added_len = measure_lines_up_to(added, &collector, remaining);
    if removed_len == 0 {
        collector.push_lines(added, Some(remaining));
        return collector.parts;
    }
    if added_len == 0 {
        collector.push_lines(removed, Some(remaining));
        return collector.parts;
    }

    // Balance remaining budget between removed and added lines so a large change
    // on one side cannot crowd out the opposite side.
    let available = remaining.saturating_sub(1);
    let half = available / 2;
    let (removed_budget, added_budget) = if removed_len <= half {
        (removed_len, available - removed_len)
    } else if added_len <= half {
        (available - added_len, added_len)
    } else {
        (half, available - half)
    };
    collector.push_lines(removed, Some(removed_budget));
    collector.push_lines(added, Some(added_budget));
    collector.parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_changed_lines_for_unstructured_diff() {
        let old_text = "keep-1\n  old-value  \nkeep-2\nkeep-3\n";
        let new_text = "keep-1\n  new-value  \nkeep-2\nkeep-3\n";
        assert_eq!(
            extract_unstructured_lines(old_text, new_text, Some(1024), None, None),
            vec!["old-value", "new-value"]
        );
    }

    #[test]
    fn indexes_moves_in_large_files_with_a_small_edit_distance() {
        let shared = "same\n".repeat(21_000);
        assert_eq!(
            extract_unstructured_lines(
                &format!("moved\n{shared}"),
                &format!("{shared}moved\n"),
                Some(64),
                None,
                None
            ),
            vec!["moved"]
        );
    }

    #[test]
    fn handles_newlines_and_identical_line_content() {
        assert!(
            extract_unstructured_lines("a\r\nb\r\n", "a\nb\n", Some(100), None, None).is_empty()
        );
        assert!(extract_unstructured_lines("a\nb\n", "a\nb", Some(100), None, None).is_empty());
        assert_eq!(
            extract_unstructured_lines("a\rb", "a\rc", Some(100), None, None),
            vec!["a\rb", "a\rc"]
        );
        assert_eq!(split_lines(""), Vec::<&str>::new());
        assert_eq!(split_lines("\n"), vec![""]);
        assert_eq!(split_lines("\r\n"), vec![""]);
        assert_eq!(split_lines("a\nb\n\n"), vec!["a", "b", ""]);
    }

    #[test]
    fn balances_budget_between_large_removals_and_additions() {
        let old_text = (0..100)
            .map(|i| format!("removed_line_{i:03}_payload"))
            .collect::<Vec<_>>()
            .join("\n");
        let new_text = "added_single_token\n".to_string();

        let lines = extract_unstructured_lines(&old_text, &new_text, Some(80), None, None);
        let joined = lines.join("\n");
        assert!(utf16_len(&joined) <= 80);
        assert!(lines.iter().any(|line| line == "added_single_token"));
        assert!(lines.iter().any(|line| line.starts_with("removed_line_")));
    }

    #[test]
    fn falls_back_to_frequency_diff_past_edit_distance_cap() {
        let mut old_lines = Vec::new();
        let mut new_lines = Vec::new();
        for i in 0..300 {
            old_lines.push(format!("old_unique_{i}"));
            new_lines.push(format!("new_unique_{i}"));
            if i % 3 == 0 {
                let shared = format!("shared_line_{i}");
                old_lines.push(shared.clone());
                new_lines.push(shared);
            }
        }
        let lines = extract_unstructured_lines(
            &old_lines.join("\n"),
            &new_lines.join("\n"),
            None,
            None,
            None,
        );
        assert_eq!(lines.len(), 600);
        assert!(!lines.iter().any(|line| line.starts_with("shared_line_")));
        assert_eq!(lines.first().map(String::as_str), Some("old_unique_0"));
        assert_eq!(lines.get(300).map(String::as_str), Some("new_unique_0"));
    }

    #[test]
    fn extracts_structured_multi_hunk_changes_without_context() {
        let hunks = vec![
            MessageDiffHunkInput {
                old_text: "ctx-1\nold-a\nctx-2\n".to_string(),
                new_text: "ctx-1\nnew-a\nctx-2\n".to_string(),
            },
            MessageDiffHunkInput {
                old_text: "ctx-3\nold-b\nctx-4".to_string(),
                new_text: "ctx-3\nnew-b\nctx-4".to_string(),
            },
        ];
        assert_eq!(
            extract_structured_lines(&hunks, Some(256), None, None),
            vec!["old-a", "old-b", "new-a", "new-b"]
        );
    }

    #[test]
    fn aligns_js_trim_and_utf16_surrogate_pair_boundaries() {
        // BOM (\u{FEFF}) is trimmed like JS; NEL (\u{0085}) is preserved like JS.
        let lines = extract_unstructured_lines(
            "\u{FEFF}  bom-old  \n\u{0085}nel-old",
            "\u{3000}bom-new\u{00A0}\n\u{0085}nel-new",
            Some(256),
            None,
            None,
        );
        assert_eq!(
            lines,
            vec!["bom-old", "\u{0085}nel-old", "bom-new", "\u{0085}nel-new"]
        );

        // Surrogate pair (2 UTF-16 units) must not be split when budget falls mid-pair.
        let emoji = extract_unstructured_lines("a\u{1F600}b", "c\u{1F600}d", Some(5), None, None);
        assert_eq!(emoji, vec!["a", "c"]);
        assert!(utf16_len(&emoji.join("\n")) <= 5);

        // Single-unit budget with leading 2-unit emoji skips the unspliceable line cleanly.
        let skipped = extract_unstructured_lines("\u{1F600}\nok", "xy", Some(3), None, None);
        assert_eq!(skipped, vec!["o", "x"]);
        assert!(utf16_len(&skipped.join("\n")) <= 3);

        // Budget of 1 with both sides non-empty matches TS `available = remaining - 1 = 0`.
        assert!(extract_unstructured_lines("old", "new", Some(1), None, None).is_empty());
        assert!(extract_unstructured_lines("old", "new", Some(0), None, None).is_empty());
    }

    #[test]
    fn honors_initial_seen_and_deduplicates_across_sides() {
        let initial = vec!["already".to_string()];
        let lines = extract_unstructured_lines(
            "already\n  dup  \nkeep-old\n",
            "dup\nkeep-new\n",
            Some(256),
            Some(&initial),
            None,
        );
        assert_eq!(lines, vec!["dup", "keep-old", "keep-new"]);
    }

    #[test]
    fn handles_extreme_single_line_and_high_line_count_inputs() {
        let huge_old = format!("old_{}", "a".repeat(200_000));
        let huge_new = format!("new_{}", "b".repeat(200_000));
        let single = extract_unstructured_lines(&huge_old, &huge_new, Some(64), None, None);
        assert_eq!(single.len(), 2);
        assert!(single[0].starts_with("old_"));
        assert!(single[1].starts_with("new_"));
        assert!(utf16_len(&single.join("\n")) <= 64);

        let line_count = DIFF_MAX_LINES + 50;
        let many_old = (0..line_count)
            .map(|i| {
                if i == 0 {
                    "first_old".to_string()
                } else {
                    format!("same_{i}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let many_new = (0..line_count)
            .map(|i| {
                if i == line_count - 1 {
                    "last_new".to_string()
                } else {
                    format!("same_{i}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let degraded = extract_unstructured_lines(&many_old, &many_new, Some(256), None, None);
        assert!(degraded.contains(&"first_old".to_string()));
        assert!(degraded.contains(&"last_new".to_string()));
    }
}
