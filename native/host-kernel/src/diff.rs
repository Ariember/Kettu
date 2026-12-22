//! Lossless structured diff kernel for live and persisted edits.
//!
//! Provides bounded Myers shortest-edit-script line diffing, adaptive unique-context
//! hunk compaction, and single-pass atomic reverse hunk application.

use std::collections::HashMap;

use crate::js_text::utf16_len;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Default `oldText.length + newText.length` (UTF-16 code units) threshold for compaction (16 KiB).
pub const COMPACT_DIFF_THRESHOLD: usize = 16 * 1024;

/// Default maximum compacted-to-original size ratio (strict `<` check).
pub const COMPACT_DIFF_MAX_RATIO: f64 = 0.5;

/// Default maximum middle diff line count (`midOld.len() + midNew.len()`) for bounded Myers.
pub const DIFF_MAX_LINES: usize = 20_000;

/// Default maximum edit distance `D` for bounded Myers.
pub const DIFF_MAX_MYERS_D: usize = 1_500;

/// Default initial context lines around each change hunk.
pub const DIFF_DEFAULT_CONTEXT_LINES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffLineOpType {
    Equal,
    Delete,
    Insert,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLineOp {
    #[serde(rename = "type")]
    pub kind: DiffLineOpType,
    pub line: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MyersDiffOptions {
    #[serde(default)]
    pub max_lines: Option<f64>,
    #[serde(default)]
    pub max_d: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[napi_derive::napi(object)]
pub struct CompactDiffOptions {
    #[serde(default)]
    pub max_lines: Option<f64>,
    #[serde(default)]
    pub max_d: Option<f64>,
    #[serde(default)]
    pub threshold: Option<f64>,
    #[serde(default)]
    pub max_ratio: Option<f64>,
    #[serde(default)]
    pub context_lines: Option<f64>,
    #[serde(default)]
    pub tool_kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    #[serde(default)]
    pub old_start: usize,
    #[serde(default)]
    pub new_start: usize,
    pub old_text: String,
    pub new_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_start: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_end: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReverseHunksErrorReason {
    ContentMismatch,
    AmbiguousMatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReverseHunksResult {
    Ok { text: String },
    Err { reason: ReverseHunksErrorReason },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum ReverseHunksWire {
    Ok {
        ok: bool,
        text: String,
    },
    Err {
        ok: bool,
        reason: ReverseHunksErrorReason,
    },
}

impl From<ReverseHunksResult> for ReverseHunksWire {
    fn from(value: ReverseHunksResult) -> Self {
        match value {
            ReverseHunksResult::Ok { text } => Self::Ok { ok: true, text },
            ReverseHunksResult::Err { reason } => Self::Err { ok: false, reason },
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompactInput {
    old_text: String,
    new_text: String,
    #[serde(default)]
    options: Option<CompactDiffOptions>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReverseInput {
    text: String,
    hunks: Vec<DiffHunk>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinesInput {
    old_lines: Vec<String>,
    new_lines: Vec<String>,
    #[serde(default)]
    options: Option<MyersDiffOptions>,
}

#[derive(Debug, Clone, Copy)]
struct OpRange {
    start: usize,
    end: usize,
    expand_step: usize,
}

/// Dispatch entrypoint for native `diff.*` operations.
pub fn run(op: &str, input: Value) -> Result<Value, String> {
    match op {
        "diff.compact" => {
            let req: CompactInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid input for diff.compact: {err}"))?;
            match compact_diff(&req.old_text, &req.new_text, req.options.as_ref()) {
                Some(hunks) => serde_json::to_value(hunks).map_err(|err| err.to_string()),
                None => Ok(Value::Null),
            }
        }
        "diff.reverse" => {
            let req: ReverseInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid input for diff.reverse: {err}"))?;
            let result = apply_reverse_hunks(&req.text, &req.hunks);
            serde_json::to_value(ReverseHunksWire::from(result)).map_err(|err| err.to_string())
        }
        "diff.lines" => {
            let req: LinesInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid input for diff.lines: {err}"))?;
            let old_refs: Vec<&str> = req.old_lines.iter().map(String::as_str).collect();
            let new_refs: Vec<&str> = req.new_lines.iter().map(String::as_str).collect();
            match diff_lines_myers(&old_refs, &new_refs, req.options.as_ref()) {
                Some(ops) => serde_json::to_value(ops).map_err(|err| err.to_string()),
                None => Ok(Value::Null),
            }
        }
        _ => Err(format!("unknown diff operation: {op}")),
    }
}

fn hunk_lines_to_text(lines: &[&str], at_end: bool) -> String {
    if at_end {
        return lines.join("\n");
    }
    if lines.is_empty() {
        return String::new();
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn hunk_text_to_lines(text: &str, at_end: bool) -> Vec<&str> {
    if at_end {
        return text.split('\n').collect();
    }
    if text.is_empty() {
        return Vec::new();
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    body.split('\n').collect()
}

/// Only callers reconstructing an edit script need a copy of each frontier.
/// The thread digest asks for the distance alone and caps comparisons per edit.
fn myers_distance<T: PartialEq>(
    mid_old: &[T],
    mid_new: &[T],
    max_d: usize,
    max_work: usize,
    mut trace: Option<&mut Vec<i32>>,
) -> Option<usize> {
    let n = mid_old.len();
    let m = mid_new.len();
    let n_i32 = i32::try_from(n).ok()?;
    let m_i32 = i32::try_from(m).ok()?;
    i32::try_from(max_d).ok()?;
    let v_len = max_d.checked_mul(2)?.checked_add(1)?;

    let offset = max_d as isize;
    let mut v = vec![0i32; v_len];
    let mut work = 0usize;
    for d in 0..=max_d {
        if let Some(rows) = trace.as_mut() {
            // Depth d occupies [d * d .. (d + 1) * (d + 1)].
            rows.extend_from_slice(&v[max_d - d..=max_d + d]);
        }
        let d_i = d as isize;
        let mut k = -d_i;
        while k <= d_i {
            let mut x = if d == 0 {
                0
            } else if k == -d_i
                || (k != d_i && v[(offset + k - 1) as usize] < v[(offset + k + 1) as usize])
            {
                v[(offset + k + 1) as usize]
            } else {
                v[(offset + k - 1) as usize] + 1
            };
            let mut y = x - (k as i32);
            let start = x;
            while x < n_i32 && y < m_i32 && mid_old[x as usize] == mid_new[y as usize] {
                x += 1;
                y += 1;
            }
            v[(offset + k) as usize] = x;
            if x >= n_i32 && y >= m_i32 {
                return Some(d);
            }
            work += 1 + (x - start) as usize;
            k += 2;
        }
        // Finish a whole frontier before stopping, as the thread worker did.
        if work > max_work {
            return None;
        }
    }
    None
}

/// Match the diagonal order and tie-breaking of `diffLinesMyers` in the shared protocol.
pub(crate) fn myers_core<T: PartialEq>(
    mid_old: &[T],
    mid_new: &[T],
    max_d: usize,
) -> Option<Vec<DiffLineOpType>> {
    let mut trace = Vec::new();
    let found_d = myers_distance(mid_old, mid_new, max_d, usize::MAX, Some(&mut trace))?;
    let (n, m) = (mid_old.len(), mid_new.len());

    let mut mid_ops = Vec::with_capacity(n.max(m) + found_d);
    let mut x = n as i32;
    let mut y = m as i32;
    for d in (1..=found_d).rev() {
        let row_start = d * d;
        let prev = &trace[row_start..row_start + 2 * d + 1];
        let d_i = d as isize;
        let k = (x - y) as isize;
        let prev_k = if k == -d_i
            || (k != d_i && prev[(k - 1 + d_i) as usize] < prev[(k + 1 + d_i) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let prev_x = prev[(prev_k + d_i) as usize];
        let prev_y = prev_x - (prev_k as i32);
        while x > prev_x && y > prev_y {
            mid_ops.push(DiffLineOpType::Equal);
            x -= 1;
            y -= 1;
        }
        if x == prev_x {
            mid_ops.push(DiffLineOpType::Insert);
            y -= 1;
        } else {
            mid_ops.push(DiffLineOpType::Delete);
            x -= 1;
        }
    }
    while x > 0 && y > 0 {
        mid_ops.push(DiffLineOpType::Equal);
        x -= 1;
        y -= 1;
    }
    mid_ops.reverse();
    Some(mid_ops)
}

pub(crate) fn common_edges<T: PartialEq>(old_lines: &[T], new_lines: &[T]) -> (usize, usize) {
    let mut prefix = 0usize;
    let min_len = old_lines.len().min(new_lines.len());
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    let max_suffix = (old_lines.len() - prefix).min(new_lines.len() - prefix);
    while suffix < max_suffix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    (prefix, suffix)
}

pub fn digest_counts(before: &[u16], after: &[u16]) -> Option<(usize, usize)> {
    const MAX_WORK: usize = 2_000_000;
    const LF: u16 = b'\n' as u16;
    // Keep CR and unpaired surrogates. A final LF terminates the preceding line.
    fn lines(text: &[u16]) -> Vec<&[u16]> {
        if text.is_empty() {
            return Vec::new();
        }
        text.strip_suffix(&[LF])
            .unwrap_or(text)
            .split(|&c| c == LF)
            .collect()
    }
    let old = lines(before);
    let new = lines(after);
    let (prefix, suffix) = common_edges(&old, &new);
    let a = &old[prefix..old.len() - suffix];
    let b = &new[prefix..new.len() - suffix];
    if a.is_empty() || b.is_empty() {
        return Some((b.len(), a.len()));
    }
    // Reaching depth d already costs at least d * (d + 1) / 2 steps.
    let max_d = (a.len() + b.len()).min((2 * MAX_WORK).isqrt());
    if a.len().abs_diff(b.len()) > max_d {
        return None;
    }
    let distance = myers_distance(a, b, max_d, MAX_WORK, None)?;
    let common = (a.len() + b.len() - distance) / 2;
    Some((b.len() - common, a.len() - common))
}

/// Computes bounded Myers edit operations without cloning line strings.
fn diff_lines_myers_ops(
    old_lines: &[&str],
    new_lines: &[&str],
    options: Option<&MyersDiffOptions>,
) -> Option<Vec<DiffLineOpType>> {
    let max_lines = options
        .and_then(|o| o.max_lines)
        .unwrap_or(DIFF_MAX_LINES as f64);
    let max_d_budget = options
        .and_then(|o| o.max_d)
        .unwrap_or(DIFF_MAX_MYERS_D as f64);
    let (prefix, suffix) = common_edges(old_lines, new_lines);
    let mid_old = &old_lines[prefix..old_lines.len() - suffix];
    let mid_new = &new_lines[prefix..new_lines.len() - suffix];
    let n = mid_old.len();
    let m = mid_new.len();

    if ((n + m) as f64) > max_lines {
        return None;
    }
    if n == 0 && m == 0 {
        return Some(vec![DiffLineOpType::Equal; prefix]);
    }

    let max_d_f = ((n + m) as f64).min(max_d_budget);
    if !max_d_f.is_finite() || max_d_f < 0.0 {
        return None;
    }
    let max_d = max_d_f.floor() as usize;

    // Intern middle lines to dense u32 IDs for non-trivial regions so Myers snake
    // comparisons run on integers while preserving exact string equality.
    let mid_ops = if n + m > 32 {
        let mut ids: HashMap<&str, u32> = HashMap::with_capacity((n + m).min(4096));
        let mut next_id = 0u32;
        let mut old_ids = Vec::with_capacity(n);
        for &line in mid_old {
            let id = *ids.entry(line).or_insert_with(|| {
                let id = next_id;
                next_id += 1;
                id
            });
            old_ids.push(id);
        }
        let mut new_ids = Vec::with_capacity(m);
        for &line in mid_new {
            let id = *ids.entry(line).or_insert_with(|| {
                let id = next_id;
                next_id += 1;
                id
            });
            new_ids.push(id);
        }
        myers_core(&old_ids, &new_ids, max_d)?
    } else {
        myers_core(mid_old, mid_new, max_d)?
    };

    let mut out = Vec::with_capacity(prefix + mid_ops.len() + suffix);
    out.resize(prefix, DiffLineOpType::Equal);
    out.extend_from_slice(&mid_ops);
    out.resize(out.len() + suffix, DiffLineOpType::Equal);
    Some(out)
}

/// Bounded Myers shortest-edit-script line diff; returns `None` if budget is exceeded.
pub fn diff_lines_myers(
    old_lines: &[&str],
    new_lines: &[&str],
    options: Option<&MyersDiffOptions>,
) -> Option<Vec<DiffLineOp>> {
    let ops = diff_lines_myers_ops(old_lines, new_lines, options)?;
    let mut out = Vec::with_capacity(ops.len());
    let mut o_idx = 0usize;
    let mut n_idx = 0usize;
    for kind in ops {
        let line = match kind {
            DiffLineOpType::Equal => {
                let s = old_lines[o_idx];
                o_idx += 1;
                n_idx += 1;
                s
            }
            DiffLineOpType::Delete => {
                let s = old_lines[o_idx];
                o_idx += 1;
                s
            }
            DiffLineOpType::Insert => {
                let s = new_lines[n_idx];
                n_idx += 1;
                s
            }
        };
        out.push(DiffLineOp {
            kind,
            line: line.to_owned(),
        });
    }
    Some(out)
}

fn find_line_sequence_matches(
    haystack: &[&str],
    needle: &[&str],
    at_start: bool,
    at_end: bool,
    max_matches: usize,
) -> Vec<usize> {
    let len = needle.len();
    if len == 0 || len > haystack.len() {
        return Vec::new();
    }

    let matches_at = |start: usize| -> bool {
        if haystack[start] != needle[0] || haystack[start + len - 1] != needle[len - 1] {
            return false;
        }
        len <= 2 || haystack[start + 1..start + len - 1] == needle[1..len - 1]
    };

    if at_start && at_end {
        return if len == haystack.len() && matches_at(0) {
            vec![0]
        } else {
            Vec::new()
        };
    }
    if at_start {
        return if matches_at(0) { vec![0] } else { Vec::new() };
    }
    if at_end {
        let start = haystack.len() - len;
        return if matches_at(start) {
            vec![start]
        } else {
            Vec::new()
        };
    }

    let mut hits = Vec::with_capacity(max_matches);
    let max_start = haystack.len() - len;
    for start in 0..=max_start {
        if matches_at(start) {
            hits.push(start);
            if hits.len() >= max_matches {
                break;
            }
        }
    }
    hits
}

fn is_unique_slice_in_new_lines(
    new_lines: &[&str],
    line_index: &HashMap<&str, Vec<usize>>,
    slice_start: usize,
    slice_len: usize,
    at_start: bool,
    at_end: bool,
) -> bool {
    if slice_len == 0 || slice_len > new_lines.len() {
        return false;
    }
    if at_start && at_end {
        return slice_start == 0 && slice_len == new_lines.len();
    }
    if at_start {
        return slice_start == 0;
    }
    if at_end {
        return slice_start + slice_len == new_lines.len();
    }

    let mut pivot_offset = 0usize;
    let mut pivot_positions: &[usize] = line_index
        .get(new_lines[slice_start])
        .map_or(&[], Vec::as_slice);
    if pivot_positions.len() > 1 {
        for (offset, &line) in new_lines[slice_start..slice_start + slice_len]
            .iter()
            .enumerate()
            .skip(1)
        {
            let positions: &[usize] = line_index.get(line).map_or(&[], Vec::as_slice);
            if positions.len() < pivot_positions.len() {
                pivot_positions = positions;
                pivot_offset = offset;
                if pivot_positions.len() <= 1 {
                    break;
                }
            }
        }
    }

    let max_start = new_lines.len() - slice_len;
    let target = &new_lines[slice_start..slice_start + slice_len];
    let mut hits = 0usize;
    for &pos in pivot_positions {
        if pos < pivot_offset {
            continue;
        }
        let cand_start = pos - pivot_offset;
        if cand_start > max_start {
            continue;
        }
        let cand = &new_lines[cand_start..cand_start + slice_len];
        if cand == target {
            hits += 1;
            if hits > 1 {
                return false;
            }
        }
    }
    hits == 1
}

fn merge_op_ranges(ranges: &[OpRange]) -> Vec<OpRange> {
    if ranges.len() <= 1 {
        return ranges.to_vec();
    }
    let mut merged = Vec::with_capacity(ranges.len());
    merged.push(ranges[0]);
    for &curr in &ranges[1..] {
        let prev = merged.last_mut().expect("merged is non-empty");
        if curr.start <= prev.end.saturating_add(1) {
            prev.end = prev.end.max(curr.end);
            prev.expand_step = prev.expand_step.max(curr.expand_step);
        } else {
            merged.push(curr);
        }
    }
    merged
}

fn build_line_char_prefix(lines: &[&str]) -> Vec<usize> {
    let mut prefix = Vec::with_capacity(lines.len() + 1);
    prefix.push(0);
    let mut acc = 0usize;
    for &line in lines {
        acc += utf16_len(line) + 1;
        prefix.push(acc);
    }
    prefix
}

/// Losslessly compacts a whole-file edit into uniquely anchored `DiffHunk`s.
/// Returns `None` if guards, Myers budget, compression ratio, or reverse verification fails.
pub fn compact_diff(
    old_text: &str,
    new_text: &str,
    options: Option<&CompactDiffOptions>,
) -> Option<Vec<DiffHunk>> {
    if new_text.is_empty() {
        return None;
    }
    if options.and_then(|o| o.tool_kind.as_deref()) == Some("delete") {
        return None;
    }
    if old_text == new_text {
        return None;
    }

    let threshold = options
        .and_then(|o| o.threshold)
        .unwrap_or(COMPACT_DIFF_THRESHOLD as f64);
    let max_ratio = options
        .and_then(|o| o.max_ratio)
        .unwrap_or(COMPACT_DIFF_MAX_RATIO);
    let context_lines_raw = options
        .and_then(|o| o.context_lines)
        .unwrap_or(DIFF_DEFAULT_CONTEXT_LINES as f64);
    let context_lines = if context_lines_raw.is_nan() || context_lines_raw <= 0.0 {
        0usize
    } else if context_lines_raw >= usize::MAX as f64 {
        usize::MAX
    } else {
        context_lines_raw.floor() as usize
    };

    let original_size = utf16_len(old_text) + utf16_len(new_text);
    if (original_size as f64) <= threshold || max_ratio.is_nan() || max_ratio <= 0.0 {
        return None;
    }

    let old_lines: Vec<&str> = old_text.split('\n').collect();
    let new_lines: Vec<&str> = new_text.split('\n').collect();
    let myers_opts = options.map(|o| MyersDiffOptions {
        max_lines: o.max_lines,
        max_d: o.max_d,
    });
    let ops = diff_lines_myers_ops(&old_lines, &new_lines, myers_opts.as_ref())?;
    if ops.is_empty() {
        return None;
    }

    let mut old_pos = vec![0usize; ops.len() + 1];
    let mut new_pos = vec![0usize; ops.len() + 1];
    let mut change_indices = Vec::new();
    let mut equal_count = 0usize;
    let mut o_idx = 0usize;
    let mut n_idx = 0usize;
    for (i, &op) in ops.iter().enumerate() {
        old_pos[i] = o_idx;
        new_pos[i] = n_idx;
        match op {
            DiffLineOpType::Equal => {
                equal_count += 1;
                o_idx += 1;
                n_idx += 1;
            }
            DiffLineOpType::Delete => {
                change_indices.push(i);
                o_idx += 1;
            }
            DiffLineOpType::Insert => {
                change_indices.push(i);
                n_idx += 1;
            }
        }
    }
    old_pos[ops.len()] = o_idx;
    new_pos[ops.len()] = n_idx;

    if change_indices.is_empty() || equal_count == 0 {
        return None;
    }

    let mut ranges: Vec<OpRange> = Vec::new();
    let initial_expand_step = context_lines.max(1);
    let last_op = ops.len() - 1;
    for &idx in &change_indices {
        let h_start = idx.saturating_sub(context_lines);
        let h_end = idx.saturating_add(context_lines).min(last_op);
        if let Some(prev) = ranges.last_mut()
            && h_start <= prev.end.saturating_add(1)
        {
            prev.end = prev.end.max(h_end);
        } else {
            ranges.push(OpRange {
                start: h_start,
                end: h_end,
                expand_step: initial_expand_step,
            });
        }
    }

    let mut line_index: HashMap<&str, Vec<usize>> = HashMap::with_capacity(new_lines.len());
    for (i, &line) in new_lines.iter().enumerate() {
        line_index.entry(line).or_default().push(i);
    }
    let old_char_prefix = build_line_char_prefix(&old_lines);
    let new_char_prefix = build_line_char_prefix(&new_lines);
    let size_limit = (original_size as f64) * max_ratio;

    let mut expanded = true;
    while expanded {
        expanded = false;
        ranges = merge_op_ranges(&ranges);

        let mut lower_bound_chars = 0usize;
        for r in &ranges {
            lower_bound_chars += (old_char_prefix[old_pos[r.end + 1]]
                - old_char_prefix[old_pos[r.start]])
                + (new_char_prefix[new_pos[r.end + 1]] - new_char_prefix[new_pos[r.start]]);
        }
        // An atEnd hunk can omit at most 2 trailing '\n' chars relative to the prefix sum.
        if (lower_bound_chars as f64) - 2.0 >= size_limit {
            return None;
        }

        for r in &mut ranges {
            let n_start = new_pos[r.start];
            let n_end = new_pos[r.end + 1];
            let at_start = r.start == 0;
            let at_end = r.end == last_op;
            let needle_len = n_end - n_start;

            let unique = needle_len > 0
                && is_unique_slice_in_new_lines(
                    &new_lines,
                    &line_index,
                    n_start,
                    needle_len,
                    at_start,
                    at_end,
                );

            if !unique {
                if at_start && at_end {
                    continue;
                }
                let step = r.expand_step;
                r.start = r.start.saturating_sub(step);
                r.end = r.end.saturating_add(step).min(last_op);
                r.expand_step = step.saturating_mul(2);
                expanded = true;
            }
        }
    }

    ranges = merge_op_ranges(&ranges);
    if ranges.is_empty() {
        return None;
    }

    let mut hunks = Vec::with_capacity(ranges.len());
    let mut compact_size = 0usize;
    for r in &ranges {
        let o_start = old_pos[r.start];
        let o_end = old_pos[r.end + 1];
        let n_start = new_pos[r.start];
        let n_end = new_pos[r.end + 1];
        let at_start = r.start == 0;
        let at_end = r.end == last_op;

        let hunk_old = hunk_lines_to_text(&old_lines[o_start..o_end], at_end);
        let hunk_new = hunk_lines_to_text(&new_lines[n_start..n_end], at_end);
        compact_size += utf16_len(&hunk_old) + utf16_len(&hunk_new);

        hunks.push(DiffHunk {
            old_start: o_start + 1,
            new_start: n_start + 1,
            old_text: hunk_old,
            new_text: hunk_new,
            at_start: at_start.then_some(true),
            at_end: at_end.then_some(true),
        });
    }

    if (compact_size as f64) >= size_limit {
        return None;
    }

    // Verify lossless byte-for-byte reverse reconstruction before returning hunks.
    match apply_reverse_hunks(new_text, &hunks) {
        ReverseHunksResult::Ok { text } if text == old_text => Some(hunks),
        _ => None,
    }
}

/// Single-pass atomic reverse patch application over strictly anchored, uniquely matched hunks.
pub fn apply_reverse_hunks(current_text: &str, hunks: &[DiffHunk]) -> ReverseHunksResult {
    if hunks.is_empty() {
        return ReverseHunksResult::Ok {
            text: current_text.to_owned(),
        };
    }

    let current_lines: Vec<&str> = current_text.split('\n').collect();
    let mut matched: Vec<(usize, usize, Vec<&str>)> = Vec::with_capacity(hunks.len());

    for hunk in hunks {
        let at_start = hunk.at_start == Some(true);
        let at_end = hunk.at_end == Some(true);
        let needle = hunk_text_to_lines(&hunk.new_text, at_end);
        let replacement = hunk_text_to_lines(&hunk.old_text, at_end);

        if needle.is_empty() {
            return ReverseHunksResult::Err {
                reason: ReverseHunksErrorReason::ContentMismatch,
            };
        }

        let hits = find_line_sequence_matches(&current_lines, &needle, at_start, at_end, 2);
        if hits.is_empty() {
            return ReverseHunksResult::Err {
                reason: ReverseHunksErrorReason::ContentMismatch,
            };
        }
        if hits.len() > 1 {
            return ReverseHunksResult::Err {
                reason: ReverseHunksErrorReason::AmbiguousMatch,
            };
        }

        let start = hits[0];
        let end = start + needle.len();
        if let Some(&(_, prev_end, _)) = matched.last()
            && start < prev_end
        {
            return ReverseHunksResult::Err {
                reason: ReverseHunksErrorReason::ContentMismatch,
            };
        }
        matched.push((start, end, replacement));
    }

    let mut out: Vec<&str> = Vec::with_capacity(current_lines.len());
    let mut cursor = 0usize;
    for (start, end, old_lines) in matched {
        out.extend_from_slice(&current_lines[cursor..start]);
        out.extend_from_slice(&old_lines);
        cursor = end;
    }
    out.extend_from_slice(&current_lines[cursor..]);
    ReverseHunksResult::Ok {
        text: out.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_large_file(line_count: usize, eol: &str, trailing_eol: bool) -> String {
        let mut out = String::new();
        for i in 1..=line_count {
            if i > 1 {
                out.push_str(eol);
            }
            out.push_str(&format!("const line_{i:04} = {i};"));
        }
        if trailing_eol {
            out.push_str(eol);
        }
        out
    }

    fn edit_line(text: &str, line_number: usize, replacement: &str) -> String {
        let mut lines: Vec<&str> = text.split('\n').collect();
        lines[line_number - 1] = replacement;
        lines.join("\n")
    }

    #[test]
    fn myers_tie_break_and_prefix_suffix() {
        let ops = diff_lines_myers(&["a"], &["b"], None).expect("within budget");
        assert_eq!(
            ops,
            vec![
                DiffLineOp {
                    kind: DiffLineOpType::Delete,
                    line: "a".to_owned(),
                },
                DiffLineOp {
                    kind: DiffLineOpType::Insert,
                    line: "b".to_owned(),
                },
            ]
        );

        // Equal-length shortest paths: must prefer delete before insert (matches TS).
        let tie = diff_lines_myers(&["a", "b", "a"], &["b", "a", "b"], None).expect("tie");
        let kinds: Vec<DiffLineOpType> = tie.iter().map(|o| o.kind).collect();
        assert_eq!(
            kinds,
            vec![
                DiffLineOpType::Delete,
                DiffLineOpType::Equal,
                DiffLineOpType::Equal,
                DiffLineOpType::Insert,
            ]
        );

        // Fast prefix/suffix stripping plus interning path (> 32 middle lines).
        let old_owned: Vec<String> = (0..120).map(|i| format!("row-{i}")).collect();
        let mut new_owned = old_owned.clone();
        new_owned[40] = "changed-40".to_owned();
        new_owned[85] = "changed-85".to_owned();
        let old_refs: Vec<&str> = old_owned.iter().map(String::as_str).collect();
        let new_refs: Vec<&str> = new_owned.iter().map(String::as_str).collect();
        let big_ops = diff_lines_myers(&old_refs, &new_refs, None).expect("interned");
        let reconstructed_new: Vec<&str> = big_ops
            .iter()
            .filter(|op| op.kind != DiffLineOpType::Delete)
            .map(|op| op.line.as_str())
            .collect();
        assert_eq!(reconstructed_new, new_refs);
    }

    #[test]
    fn myers_respects_budgets() {
        let old = ["a", "b", "c", "d"];
        let new = ["w", "x", "y", "z"];
        assert!(
            diff_lines_myers(
                &old,
                &new,
                Some(&MyersDiffOptions {
                    max_lines: Some(7.0),
                    max_d: None,
                }),
            )
            .is_none()
        );
        assert!(
            diff_lines_myers(
                &old,
                &new,
                Some(&MyersDiffOptions {
                    max_lines: None,
                    max_d: Some(4.0),
                }),
            )
            .is_none()
        );
        assert!(
            diff_lines_myers(
                &["same", "lines"],
                &["same", "lines"],
                Some(&MyersDiffOptions {
                    max_lines: Some(0.0),
                    max_d: Some(0.0),
                }),
            )
            .is_some()
        );
    }

    #[test]
    fn compact_and_reverse_single_and_multi_hunk_lossless() {
        let before = make_large_file(700, "\n", true);
        let single_after = edit_line(&before, 320, "const line_0320 = 99999;");
        let hunks = compact_diff(&before, &single_after, None).expect("single hunk");
        assert_eq!(hunks.len(), 1);
        assert!(hunks[0].old_start > 310);
        assert_eq!(hunks[0].new_start, hunks[0].old_start);
        assert_eq!(hunks[0].at_start, None);
        assert_eq!(hunks[0].at_end, None);
        assert_eq!(
            apply_reverse_hunks(&single_after, &hunks),
            ReverseHunksResult::Ok {
                text: before.clone()
            }
        );

        let multi_after = edit_line(
            &edit_line(&before, 80, "const line_0080 = -1;"),
            620,
            "const line_0620 = -2;",
        );
        let multi = compact_diff(&before, &multi_after, None).expect("multi hunk");
        assert_eq!(multi.len(), 2);
        assert!(multi[0].old_start > 70);
        assert!(multi[1].old_start > 610);
        assert_eq!(
            apply_reverse_hunks(&multi_after, &multi),
            ReverseHunksResult::Ok { text: before }
        );
    }

    #[test]
    fn crlf_and_trailing_newline_preservation() {
        let crlf_before = make_large_file(700, "\r\n", true);
        let crlf_after = edit_line(&crlf_before, 350, "const line_0350 = 42;\r");
        let hunks = compact_diff(&crlf_before, &crlf_after, None).expect("crlf compact");
        assert_eq!(
            apply_reverse_hunks(&crlf_after, &hunks),
            ReverseHunksResult::Ok { text: crlf_before }
        );

        // Removing trailing newline at EOF sets atEnd and reverses byte-for-byte.
        let with_eof = make_large_file(700, "\n", true);
        let without_eof = with_eof.strip_suffix('\n').unwrap().to_owned();
        let eof_hunks = compact_diff(&with_eof, &without_eof, None).expect("eof drop");
        assert_eq!(eof_hunks.len(), 1);
        assert_eq!(eof_hunks[0].at_end, Some(true));
        assert_eq!(
            apply_reverse_hunks(&without_eof, &eof_hunks),
            ReverseHunksResult::Ok {
                text: with_eof.clone()
            }
        );

        // Adding trailing newline at EOF also reverses cleanly.
        let add_eof_hunks = compact_diff(&without_eof, &with_eof, None).expect("eof add");
        assert_eq!(add_eof_hunks[0].at_end, Some(true));
        assert_eq!(
            apply_reverse_hunks(&with_eof, &add_eof_hunks),
            ReverseHunksResult::Ok { text: without_eof }
        );
    }

    #[test]
    fn utf16_length_matches_js_threshold_semantics() {
        for sample in [
            "",
            "ascii",
            "hello\u{00E9}",
            "\u{4E2D}\u{6587}",
            "\u{1F600}a\u{1F680}",
        ] {
            assert_eq!(utf16_len(sample), sample.encode_utf16().count());
        }

        // 200 lines of 20 CJK chars each: ~12,000 UTF-8 bytes per side (~24 KiB > 16 KiB)
        // but only ~4,200 UTF-16 code units per side (~8,400 <= 16,384) -> must NOT compact.
        let cjk_lines: Vec<String> = (1..=200)
            .map(|i| format!("{}{i:04}", "\u{6D4B}".repeat(16)))
            .collect();
        let before = format!("{}\n", cjk_lines.join("\n"));
        let after = edit_line(&before, 100, "\u{6539}\u{53D8}");
        assert!(before.len() + after.len() > COMPACT_DIFF_THRESHOLD);
        assert!(utf16_len(&before) + utf16_len(&after) <= COMPACT_DIFF_THRESHOLD);
        assert!(compact_diff(&before, &after, None).is_none());
    }

    #[test]
    fn unique_context_expansion_and_reverse_ambiguity_safety() {
        // Repeated identical blocks force adaptive context expansion until globally unique.
        let mut lines: Vec<String> = Vec::new();
        for block in 0..80 {
            lines.push(format!("// block {block}"));
            for _ in 0..10 {
                lines.push("    repeated_statement();".to_owned());
            }
        }
        let before = format!("{}\n", lines.join("\n"));
        let mut after_lines = lines;
        after_lines[40 * 11 + 5] = "    changed_statement();".to_owned();
        let after = format!("{}\n", after_lines.join("\n"));
        let hunks = compact_diff(&before, &after, None).expect("expanded to unique");
        assert_eq!(
            apply_reverse_hunks(&after, &hunks),
            ReverseHunksResult::Ok { text: before }
        );

        // Reverse rejects ambiguous unanchored hunk, empty needle, and overlapping hunks.
        let dup_text = "x\na\nx\na\nx\n";
        let ambiguous = apply_reverse_hunks(
            dup_text,
            &[DiffHunk {
                old_start: 2,
                new_start: 2,
                old_text: "b\n".to_owned(),
                new_text: "a\n".to_owned(),
                at_start: None,
                at_end: None,
            }],
        );
        assert_eq!(
            ambiguous,
            ReverseHunksResult::Err {
                reason: ReverseHunksErrorReason::AmbiguousMatch
            }
        );

        let empty_needle = apply_reverse_hunks(
            "a\nb\n",
            &[DiffHunk {
                old_start: 1,
                new_start: 1,
                old_text: "x\n".to_owned(),
                new_text: String::new(),
                at_start: None,
                at_end: None,
            }],
        );
        assert_eq!(
            empty_needle,
            ReverseHunksResult::Err {
                reason: ReverseHunksErrorReason::ContentMismatch
            }
        );

        // Out-of-order hunks must fail atomically with content_mismatch.
        let out_of_order = apply_reverse_hunks(
            "one\ntwo\nthree\nfour\n",
            &[
                DiffHunk {
                    old_start: 3,
                    new_start: 3,
                    old_text: "THREE\n".to_owned(),
                    new_text: "three\n".to_owned(),
                    at_start: None,
                    at_end: None,
                },
                DiffHunk {
                    old_start: 1,
                    new_start: 1,
                    old_text: "ONE\n".to_owned(),
                    new_text: "one\n".to_owned(),
                    at_start: Some(true),
                    at_end: None,
                },
            ],
        );
        assert_eq!(
            out_of_order,
            ReverseHunksResult::Err {
                reason: ReverseHunksErrorReason::ContentMismatch
            }
        );
    }

    #[test]
    fn json_rpc_dispatch_contract() {
        let before = make_large_file(700, "\n", true);
        let after = edit_line(&before, 1, "const line_0001 = 0;");

        // toolKind: delete skips compaction -> JSON null.
        let skipped = run(
            "diff.compact",
            json!({
                "oldText": before,
                "newText": after,
                "options": { "toolKind": "delete" }
            }),
        )
        .expect("run");
        assert!(skipped.is_null());

        // Start-of-file edit omits atEnd and sets atStart: true.
        let compacted = run(
            "diff.compact",
            json!({
                "oldText": before,
                "newText": after
            }),
        )
        .expect("run");
        let hunks = compacted.as_array().expect("hunks array");
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].get("atStart"), Some(&json!(true)));
        assert_eq!(hunks[0].get("atEnd"), None);

        let reversed = run(
            "diff.reverse",
            json!({
                "text": after,
                "hunks": hunks
            }),
        )
        .expect("reverse");
        assert_eq!(reversed, json!({ "ok": true, "text": before }));

        let line_ops = run(
            "diff.lines",
            json!({
                "oldLines": ["a", "b"],
                "newLines": ["a", "c"]
            }),
        )
        .expect("lines");
        assert_eq!(
            line_ops,
            json!([
                { "type": "equal", "line": "a" },
                { "type": "delete", "line": "b" },
                { "type": "insert", "line": "c" }
            ])
        );

        assert!(run("diff.unknown", json!({})).is_err());
        assert!(run("diff.reverse", json!({ "text": 123 })).is_err());
    }
}
