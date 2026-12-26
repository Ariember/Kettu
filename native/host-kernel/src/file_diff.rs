//! Bounded Files pane previews. Keep the full edit script off the host event loop.

use crate::diff::{
    DIFF_MAX_LINES, DiffLineOpType as Op, MyersDiffOptions, common_edges, diff_lines_myers_ops,
};
use crate::js_text::utf16_len;
use napi::{Env, Task, bindgen_prelude::AsyncTask};
use napi_derive::napi;
use serde::Serialize;
use std::ops::Range;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewLine {
    old_line: Option<usize>,
    new_line: Option<usize>,
    start: usize,
    end: usize,
}

#[derive(Serialize)]
struct FileDiffPreview {
    additions: usize,
    deletions: usize,
    hunks: Vec<Vec<PreviewLine>>,
    truncated: bool,
}

pub struct FileDiffTask {
    before: String,
    after: String,
    context: usize,
    max_hunks: usize,
    max_lines: usize,
}

#[napi]
pub fn file_diff_preview(
    before: String,
    after: String,
    context: u32,
    max_hunks: u32,
    max_lines: u32,
) -> AsyncTask<FileDiffTask> {
    AsyncTask::new(FileDiffTask {
        before,
        after,
        context: context as usize,
        max_hunks: max_hunks as usize,
        max_lines: max_lines as usize,
    })
}

impl Task for FileDiffTask {
    type Output = Option<String>;
    type JsValue = Option<String>;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        // Only offsets cross back to JS. Escaped line contents can otherwise
        // dwarf the byte budget before the host can redact and truncate them.
        self.preview()
            .map(|preview| serde_json::to_string(&preview))
            .transpose()
            .map_err(|_| napi::Error::from_reason("Could not encode file diff preview"))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(output)
    }
}

// Consume each source in order. The offsets index the original JS strings,
// including both characters of CRLF between lines, just like str::lines.
fn line_spans(text: &str) -> impl Iterator<Item = (usize, Range<usize>)> {
    let mut offset = 0;
    text.split_inclusive('\n')
        .map(move |line| {
            let start = offset;
            offset += utf16_len(line);
            let ending = if line.ends_with("\r\n") {
                2
            } else {
                usize::from(line.ends_with('\n'))
            };
            start..offset - ending
        })
        .enumerate()
}

impl FileDiffTask {
    fn preview(&self) -> Option<FileDiffPreview> {
        // As in the Files pane, CRLF and LF compare equal and a final LF ends a line.
        let old: Vec<_> = self.before.lines().collect();
        let new: Vec<_> = self.after.lines().collect();
        let (prefix, suffix) = common_edges(&old, &new);
        let skip = prefix.saturating_sub(self.context);
        let tail = suffix.saturating_sub(self.context);
        // The shared line diff applies only the line budget to a pure insertion
        // or deletion. Such a change needs no Myers search.
        let one_sided = prefix + suffix == old.len().min(new.len());
        let options = one_sided.then_some(MyersDiffOptions {
            max_lines: None,
            max_d: Some(DIFF_MAX_LINES as f64),
        });
        let ops = diff_lines_myers_ops(
            &old[skip..old.len() - tail],
            &new[skip..new.len() - tail],
            options.as_ref(),
        )?;
        let mut preview = FileDiffPreview {
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
            truncated: false,
        };
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for (index, op) in ops.iter().enumerate() {
            match op {
                Op::Equal => continue,
                Op::Insert => preview.additions += 1,
                Op::Delete => preview.deletions += 1,
            }
            let start = index.saturating_sub(self.context);
            let end = (index + 1).saturating_add(self.context).min(ops.len());
            if let Some(last) = ranges.last_mut()
                && start <= last.end
            {
                last.end = end;
            } else if ranges.len() < self.max_hunks {
                ranges.push(start..end);
            } else {
                preview.truncated = true;
            }
        }

        let (mut a, mut b) = (skip, skip);
        let mut before = line_spans(&self.before);
        let mut after = line_spans(&self.after);
        let mut cursor = 0;
        let mut remaining = self.max_lines;
        for range in ranges {
            // Only unchanged lines can occur between two retained ranges.
            a += range.start - cursor;
            b += range.start - cursor;
            cursor = range.end;
            let mut lines = Vec::new();
            for op in &ops[range] {
                if remaining == 0 {
                    preview.truncated = true;
                    break;
                }
                let (_, span) = if *op == Op::Insert {
                    after.find(|(index, _)| *index == b)
                } else {
                    before.find(|(index, _)| *index == a)
                }
                .expect("diff ops reference increasing source lines");
                let old_line = (*op != Op::Insert).then(|| {
                    a += 1;
                    a
                });
                let new_line = (*op != Op::Delete).then(|| {
                    b += 1;
                    b
                });
                lines.push(PreviewLine {
                    old_line,
                    new_line,
                    start: span.start,
                    end: span.end,
                });
                remaining -= 1;
            }
            if lines.is_empty() {
                break;
            }
            preview.hunks.push(lines);
        }
        Some(preview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(before: &str, after: &str) -> FileDiffTask {
        FileDiffTask {
            before: before.into(),
            after: after.into(),
            context: 3,
            max_hunks: 200,
            max_lines: 2_000,
        }
    }

    #[test]
    fn line_endings_and_final_newline_do_not_create_changes() {
        for (before, after) in [("", ""), ("\n", "\r\n"), ("one\r\n\r\ntwo", "one\n\ntwo\n")] {
            let input = task(before, after);
            let diff = input.preview().unwrap();
            assert_eq!((diff.additions, diff.deletions), (0, 0));
            assert!(diff.hunks.is_empty());
            assert!(!diff.truncated);
        }
    }

    #[test]
    fn spans_index_the_original_js_text_without_serializing_source_lines() {
        assert_eq!(
            line_spans("a\u{1f4ac}\r\n\n\u{754c}\nend\r").collect::<Vec<_>>(),
            vec![(0, 0..3), (1, 5..5), (2, 6..7), (3, 8..12)]
        );
        let prefix = "\u{1b}".repeat(1024 * 1024);
        let mut input = task(&format!("{prefix}a"), &format!("{prefix}b"));
        let output = input.compute().unwrap().unwrap();
        assert!(output.len() < 256);
        assert_eq!(input.preview().unwrap().hunks[0][0].end, prefix.len() + 1);
    }

    #[test]
    fn folds_only_gaps_larger_than_both_contexts_and_preserves_both_offsets() {
        let start = "head\n".repeat(100);
        let near = "near\n".repeat(6);
        let far = "far\n".repeat(7);
        let tail = "tail\n".repeat(100);
        let before = format!("{start}{near}old\n{far}last\n{tail}");
        let after = format!("{start}insert\n{near}new\n{far}{tail}");
        let input = task(&before, &after);
        let diff = input.preview().unwrap();
        assert_eq!((diff.additions, diff.deletions), (2, 2));
        assert_eq!(diff.hunks.len(), 2);
        let first = &diff.hunks[0];
        assert_eq!(first.len(), 15);
        assert_eq!(first[0].old_line, Some(98));
        assert_eq!((first[3].old_line, first[3].new_line), (None, Some(101)));
        assert_eq!(&before[first[10].start..first[10].end], "old");
        assert_eq!((first[10].old_line, first[10].new_line), (Some(107), None));
        assert_eq!(&after[first[11].start..first[11].end], "new");
        let second = &diff.hunks[1];
        assert_eq!(second.len(), 7);
        assert_eq!(
            (second[0].old_line, second[0].new_line),
            (Some(112), Some(113))
        );
        assert_eq!(&before[second[3].start..second[3].end], "last");
        assert_eq!(second[6].new_line, Some(118));
        assert!(!diff.truncated);

        let mut limited = task(&before, &after);
        limited.max_hunks = 1;
        let clipped = limited.preview().unwrap();
        assert_eq!(clipped.hunks.len(), 1);
        assert_eq!((clipped.additions, clipped.deletions), (2, 2));
        assert!(clipped.truncated);
    }

    #[test]
    fn keeps_full_counts_for_large_additions_and_rejects_over_budget_changes() {
        let input = task("", &"add\n".repeat(2_500));
        let diff = input.preview().unwrap();
        assert_eq!((diff.additions, diff.deletions), (2_500, 0));
        assert_eq!(diff.hunks[0].len(), 2_000);
        assert!(diff.truncated);
        let input = task(&"old\n".repeat(2_000), "");
        let diff = input.preview().unwrap();
        assert_eq!((diff.additions, diff.deletions), (0, 2_000));
        assert!(!diff.truncated);
        assert!(
            task("", &"add\n".repeat(DIFF_MAX_LINES + 1))
                .preview()
                .is_none()
        );
        assert!(task("old", &"add\n".repeat(1_502)).preview().is_none());
    }
}
