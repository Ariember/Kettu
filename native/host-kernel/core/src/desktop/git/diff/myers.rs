//! Bounded Myers line-level diff algorithm for desktop Git diff previews.

use std::collections::HashMap;

const DIFF_MAX_LINES: usize = 20_000;
const DIFF_MAX_MYERS_D: usize = 1_500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Equal,
    Delete,
    Insert,
}

fn myers_core<T: PartialEq>(mid_old: &[T], mid_new: &[T], max_d: usize) -> Option<Vec<Op>> {
    let (n, m) = (mid_old.len(), mid_new.len());
    let (n_i32, m_i32) = (i32::try_from(n).ok()?, i32::try_from(m).ok()?);
    i32::try_from(max_d).ok()?;
    let v_len = max_d.checked_mul(2)?.checked_add(1)?;

    let offset = max_d as isize;
    let mut v = vec![0i32; v_len];
    let mut trace = Vec::new();
    let mut found_d = None;

    for d in 0..=max_d {
        trace.extend_from_slice(&v[max_d - d..=max_d + d]);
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
            while x < n_i32 && y < m_i32 && mid_old[x as usize] == mid_new[y as usize] {
                x += 1;
                y += 1;
            }
            v[(offset + k) as usize] = x;
            if x >= n_i32 && y >= m_i32 {
                found_d = Some(d);
                break;
            }
            k += 2;
        }
        if found_d.is_some() {
            break;
        }
    }

    let found_d = found_d?;
    let mut mid_ops = Vec::with_capacity(n.max(m) + found_d);
    let (mut x, mut y) = (n_i32, m_i32);
    for d in (1..=found_d).rev() {
        let prev = &trace[d * d..d * d + 2 * d + 1];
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
            mid_ops.push(Op::Equal);
            x -= 1;
            y -= 1;
        }
        if x == prev_x {
            mid_ops.push(Op::Insert);
            y -= 1;
        } else {
            mid_ops.push(Op::Delete);
            x -= 1;
        }
    }
    while x > 0 && y > 0 {
        mid_ops.push(Op::Equal);
        x -= 1;
        y -= 1;
    }
    mid_ops.reverse();
    Some(mid_ops)
}

pub(super) fn diff_lines_myers_ops<'a>(
    old_lines: &[&'a str],
    new_lines: &[&'a str],
) -> Option<Vec<Op>> {
    let min_len = old_lines.len().min(new_lines.len());
    let mut prefix = 0usize;
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }
    let max_suffix = (old_lines.len() - prefix).min(new_lines.len() - prefix);
    let mut suffix = 0usize;
    while suffix < max_suffix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mid_old = &old_lines[prefix..old_lines.len() - suffix];
    let mid_new = &new_lines[prefix..new_lines.len() - suffix];
    let (n, m) = (mid_old.len(), mid_new.len());
    if n + m > DIFF_MAX_LINES {
        return None;
    }
    if n == 0 && m == 0 {
        return Some(vec![Op::Equal; prefix]);
    }
    let max_d = (n + m).min(DIFF_MAX_MYERS_D);
    if n.abs_diff(m) > max_d {
        return None;
    }
    if n == 0 || m == 0 {
        let change = if n == 0 { Op::Insert } else { Op::Delete };
        let mut out = vec![Op::Equal; prefix + n + m + suffix];
        out[prefix..prefix + n + m].fill(change);
        return Some(out);
    }

    let mid_ops = if n + m > 32 {
        let mut ids: HashMap<&'a str, u32> = HashMap::with_capacity((n + m).min(4096));
        let mut next_id = 0u32;
        let mut intern = |slice: &[&'a str]| {
            slice
                .iter()
                .map(|&line| {
                    *ids.entry(line).or_insert_with(|| {
                        let id = next_id;
                        next_id += 1;
                        id
                    })
                })
                .collect::<Vec<_>>()
        };
        let old_ids = intern(mid_old);
        let new_ids = intern(mid_new);
        myers_core(&old_ids, &new_ids, max_d)?
    } else {
        myers_core(mid_old, mid_new, max_d)?
    };

    let mut out = Vec::with_capacity(prefix + mid_ops.len() + suffix);
    out.resize(prefix, Op::Equal);
    out.extend_from_slice(&mid_ops);
    out.resize(out.len() + suffix, Op::Equal);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_edits_and_enforces_edit_distance_bounds() {
        let old = ["a\n", "b\n", "c\n"];
        let new = ["a\n", "x\n", "c\n", "d\n"];
        assert_eq!(
            diff_lines_myers_ops(&old, &new),
            Some(vec![
                Op::Equal,
                Op::Delete,
                Op::Insert,
                Op::Equal,
                Op::Insert,
            ])
        );

        let too_far_old: Vec<String> = (0..1_600).map(|i| format!("o{i}\n")).collect();
        let too_far_new: Vec<String> = (0..1_600).map(|i| format!("n{i}\n")).collect();
        let old_refs: Vec<&str> = too_far_old.iter().map(String::as_str).collect();
        let new_refs: Vec<&str> = too_far_new.iter().map(String::as_str).collect();
        assert_eq!(diff_lines_myers_ops(&old_refs, &new_refs), None);
    }
}
