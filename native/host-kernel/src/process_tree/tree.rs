//! Process-tree traversal, PID-reuse start-time checks, detached-group
//! exemption, and safe POSIX signal target selection.

use std::collections::{HashMap, HashSet, VecDeque};

use super::{NativeProcessIdInput, NativeProcessRowInput, NativeTreeRootInput};

/// Maximum difference between two readings of the same process start time.
pub(super) const START_SLACK_MS: f64 = 2_000.0;

/// Window after task launch used to disambiguate identical command candidates
/// or conservatively bind a unique direct child process.
pub(super) const COMMAND_DISAMBIGUATE_WINDOW_MS: f64 = 5_000.0;

/// Canonical IEEE-754 bit pattern for JS SameValueZero numeric map keys
/// (treats `-0.0` and `+0.0` as equal and normalizes all NaN payloads).
#[inline]
pub(super) fn canon_num_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0f64.to_bits()
    } else if v.is_nan() {
        f64::NAN.to_bits()
    } else {
        v.to_bits()
    }
}

#[inline]
pub(super) fn is_process(
    row_pid: f64,
    row_started_at: f64,
    id_pid: f64,
    id_started_at: f64,
) -> bool {
    row_pid == id_pid && (row_started_at - id_started_at).abs() <= START_SLACK_MS
}

// On POSIX, every process group belongs to exactly one session, so leaving the
// root's session (`setsid` / `{ detached: true }`) or process group (`setpgid`)
// always changes `pgid`.
#[inline]
fn is_detached_from_group(row_pgid: f64, root_pgid: f64) -> bool {
    row_pgid > 0.0 && root_pgid > 0.0 && row_pgid != root_pgid
}

pub(super) fn tree_of_indices(
    rows: &[NativeProcessRowInput],
    root: &NativeTreeRootInput,
    platform: &str,
    exclude_detached_opt: bool,
    self_pid: f64,
) -> Vec<u32> {
    let is_win32 = platform == "win32";
    let exclude_detached = exclude_detached_opt && !is_win32;

    let mut children: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, row) in rows.iter().enumerate() {
        children
            .entry(canon_num_bits(row.ppid))
            .or_default()
            .push(idx);
    }

    let holder_idx = rows.iter().position(|row| row.pid == root.pid);
    let root_runs = holder_idx.is_some_and(|idx| {
        let holder = &rows[idx];
        is_process(holder.pid, holder.started_at, root.pid, root.started_at)
    });

    // A recorded non-root member carries the group it belonged to when noted;
    // if it has since detached into another process group or session, exempt it
    // and its entire subtree.
    if exclude_detached
        && root_runs
        && let Some(recorded_pgid) = root.pgid
        && let Some(h_idx) = holder_idx
        && is_detached_from_group(rows[h_idx].pgid, recorded_pgid)
    {
        return Vec::new();
    }

    let root_pgid = if !is_win32 {
        if root_runs {
            rows[holder_idx.expect("holder exists when root_runs")].pgid
        } else {
            root.pgid.unwrap_or(root.pid)
        }
    } else {
        root.pid
    };

    let earliest = root.started_at - START_SLACK_MS;
    let latest = if root_runs {
        f64::INFINITY
    } else {
        root.seen_at.unwrap_or(f64::NEG_INFINITY) + START_SLACK_MS
    };
    let ran = |row: &NativeProcessRowInput| row.started_at >= earliest && row.started_at <= latest;

    let mut member_pids: HashSet<u64> = HashSet::new();
    let mut member_indices: Vec<u32> = Vec::new();

    let mut add = |member_indices: &mut Vec<u32>, idx: usize| {
        let row = &rows[idx];
        if row.pid <= 1.0 || row.pid == self_pid {
            return;
        }
        if !member_pids.insert(canon_num_bits(row.pid)) {
            return;
        }
        member_indices.push(idx as u32);
    };

    if root_runs && let Some(h_idx) = holder_idx {
        add(&mut member_indices, h_idx);
    }

    // Once another process holds the root's pid, the group id may be that
    // process's. When `exclude_detached` is enabled and `root` did not lead its
    // own group (e.g. a recorded non-root member), skip scanning `pgid == root.pid`.
    if !is_win32
        && (root_runs || holder_idx.is_none())
        && (!exclude_detached || root_pgid == root.pid)
    {
        for (idx, row) in rows.iter().enumerate() {
            if row.pgid == root.pid && ran(row) {
                add(&mut member_indices, idx);
            }
        }
    }

    if is_win32
        && !root_runs
        && let Some(root_children) = children.get(&canon_num_bits(root.pid))
    {
        for &child_idx in root_children {
            let child = &rows[child_idx];
            let started_at_or_after_holder =
                holder_idx.is_some_and(|h_idx| child.started_at >= rows[h_idx].started_at);
            if ran(child) && !started_at_or_after_holder {
                add(&mut member_indices, child_idx);
            }
        }
    }

    let mut cursor = 0;
    while cursor < member_indices.len() {
        let parent_idx = member_indices[cursor] as usize;
        cursor += 1;
        let parent_pid = rows[parent_idx].pid;
        let parent_started_at = rows[parent_idx].started_at;
        let Some(child_indices) = children.get(&canon_num_bits(parent_pid)) else {
            continue;
        };
        for &child_idx in child_indices {
            let child = &rows[child_idx];
            if child.started_at < parent_started_at - START_SLACK_MS {
                continue;
            }
            if exclude_detached && is_detached_from_group(child.pgid, root_pgid) {
                continue;
            }
            add(&mut member_indices, child_idx);
        }
    }

    member_indices
}

pub(super) fn descendants_of_indices(rows: &[NativeProcessRowInput], pid: f64) -> Vec<u32> {
    let Some(root_idx) = rows.iter().position(|row| row.pid == pid) else {
        return Vec::new();
    };

    let mut children: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, row) in rows.iter().enumerate() {
        children
            .entry(canon_num_bits(row.ppid))
            .or_default()
            .push(idx);
    }

    let mut found = vec![false; rows.len()];
    let mut out = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back(root_idx);

    while let Some(parent_idx) = queue.pop_front() {
        let parent = &rows[parent_idx];
        let Some(child_indices) = children.get(&canon_num_bits(parent.pid)) else {
            continue;
        };
        for &idx in child_indices {
            if idx == root_idx || found[idx] {
                continue;
            }
            let row = &rows[idx];
            if row.started_at < parent.started_at - START_SLACK_MS {
                continue;
            }
            found[idx] = true;
            out.push(idx as u32);
            queue.push_back(idx);
        }
    }

    out
}

pub(super) fn select_signal_targets(
    members: &[NativeProcessRowInput],
    leaders: &[f64],
) -> Vec<f64> {
    let leader_set: HashSet<u64> = leaders.iter().map(|&v| canon_num_bits(v)).collect();
    let mut seen: HashSet<u64> = HashSet::new();
    let mut targets: Vec<f64> = Vec::new();

    for row in members {
        let target = if row.pgid > 1.0 && leader_set.contains(&canon_num_bits(row.pgid)) {
            -row.pgid
        } else {
            row.pid
        };
        if seen.insert(canon_num_bits(target)) {
            targets.push(target);
        }
    }

    targets
}

pub(super) fn select_safe_subtree_signal_targets(
    subtree: &[NativeProcessRowInput],
    all_rows: &[NativeProcessRowInput],
) -> Vec<f64> {
    let subtree_pids: HashSet<u64> = subtree.iter().map(|r| canon_num_bits(r.pid)).collect();
    let mut outsider_pgids: HashSet<u64> = HashSet::new();
    for other in all_rows {
        if !subtree_pids.contains(&canon_num_bits(other.pid)) {
            outsider_pgids.insert(canon_num_bits(other.pgid));
        }
    }

    let mut safe_groups: HashSet<u64> = HashSet::new();
    for row in subtree {
        if row.pgid <= 1.0 || row.pgid != row.pid {
            continue;
        }
        let pgid_bits = canon_num_bits(row.pgid);
        if !outsider_pgids.contains(&pgid_bits) {
            safe_groups.insert(pgid_bits);
        }
    }

    let mut seen: HashSet<u64> = HashSet::new();
    let mut targets: Vec<f64> = Vec::new();
    for row in subtree {
        let target = if safe_groups.contains(&canon_num_bits(row.pgid)) {
            -row.pgid
        } else {
            row.pid
        };
        if seen.insert(canon_num_bits(target)) {
            targets.push(target);
        }
    }

    targets
}

pub(super) fn find_unique_direct_child_index(
    rows: &[NativeProcessRowInput],
    root: &NativeTreeRootInput,
    platform: &str,
    started_at: f64,
    excluded: &[NativeProcessIdInput],
    self_pid: f64,
) -> Option<u32> {
    if !started_at.is_finite() || started_at <= 0.0 {
        return None;
    }

    let tree_indices = tree_of_indices(rows, root, platform, false, self_pid);
    let earliest = started_at - START_SLACK_MS;
    let latest = started_at + COMMAND_DISAMBIGUATE_WINDOW_MS;

    let mut unique: Option<u32> = None;
    for idx in tree_indices {
        let row = &rows[idx as usize];
        if row.pid == root.pid || row.pid == self_pid {
            continue;
        }
        if row.ppid != root.pid {
            continue;
        }
        if row.started_at <= 0.0 || row.started_at < earliest || row.started_at > latest {
            continue;
        }
        if excluded
            .iter()
            .any(|proc| is_process(row.pid, row.started_at, proc.pid, proc.started_at))
        {
            continue;
        }
        if unique.is_some() {
            return None;
        }
        unique = Some(idx);
    }

    unique
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, ppid: u32, pgid: u32, started_at: f64) -> NativeProcessRowInput {
        NativeProcessRowInput {
            pid: f64::from(pid),
            ppid: f64::from(ppid),
            pgid: f64::from(pgid),
            started_at,
            command: None,
        }
    }

    #[test]
    fn tree_of_handles_detached_exemption_and_windows_synthetic_pgid() {
        let root = NativeTreeRootInput {
            pid: 100.0,
            started_at: 10_000.0,
            seen_at: None,
            pgid: None,
        };
        let rows = vec![
            row(100, 50, 100, 10_000.0),
            row(101, 100, 100, 10_500.0),
            row(102, 101, 100, 10_800.0),
            row(200, 100, 200, 11_000.0),
            row(201, 200, 200, 11_200.0),
        ];

        let all_pids: Vec<u32> = tree_of_indices(&rows, &root, "darwin", false, 9999.0)
            .into_iter()
            .map(|i| rows[i as usize].pid as u32)
            .collect();
        assert_eq!(all_pids, vec![100, 101, 102, 200, 201]);

        let non_detached: Vec<u32> = tree_of_indices(&rows, &root, "darwin", true, 9999.0)
            .into_iter()
            .map(|i| rows[i as usize].pid as u32)
            .collect();
        assert_eq!(non_detached, vec![100, 101, 102]);

        let win_rows = vec![
            row(100, 1, 100, 10_000.0),
            row(101, 100, 101, 10_500.0),
            row(102, 101, 102, 10_800.0),
        ];
        let win_pids: Vec<u32> = tree_of_indices(&win_rows, &root, "win32", true, 9999.0)
            .into_iter()
            .map(|i| win_rows[i as usize].pid as u32)
            .collect();
        assert_eq!(win_pids, vec![100, 101, 102]);
    }

    #[test]
    fn tree_of_handles_exited_roots_pid_reuse_and_recorded_pgid_detachment() {
        // Exited root on Windows where PID 100 was reused by a newer process at 20_000.
        let win_root = NativeTreeRootInput {
            pid: 100.0,
            started_at: 10_000.0,
            seen_at: Some(15_000.0),
            pgid: None,
        };
        let win_rows = vec![
            row(100, 1, 100, 20_000.0),
            row(101, 100, 101, 12_000.0),
            row(102, 100, 102, 20_500.0),
        ];
        let win_pids: Vec<u32> = tree_of_indices(&win_rows, &win_root, "win32", false, 9999.0)
            .into_iter()
            .map(|i| win_rows[i as usize].pid as u32)
            .collect();
        assert_eq!(win_pids, vec![101]);

        // Recorded non-root member that detached after being noted is exempted.
        let detached_member = NativeTreeRootInput {
            pid: 200.0,
            started_at: 11_000.0,
            seen_at: Some(12_000.0),
            pgid: Some(100.0),
        };
        let posix_rows = vec![row(200, 1, 200, 11_000.0), row(201, 200, 200, 11_500.0)];
        assert!(tree_of_indices(&posix_rows, &detached_member, "linux", true, 9999.0).is_empty());
    }

    #[test]
    fn signal_targets_and_safe_subtree_targets_never_signal_shared_groups() {
        let rows = vec![
            row(100, 1, 100, 10_000.0),
            row(201, 100, 100, 12_000.0),
            row(202, 201, 100, 12_500.0),
        ];
        assert_eq!(
            select_safe_subtree_signal_targets(&rows[1..], &rows),
            vec![201.0, 202.0]
        );

        let dedicated = vec![
            row(100, 1, 100, 10_000.0),
            row(301, 100, 301, 12_000.0),
            row(302, 301, 301, 12_500.0),
        ];
        assert_eq!(
            select_safe_subtree_signal_targets(&dedicated[1..], &dedicated),
            vec![-301.0]
        );

        assert_eq!(
            select_signal_targets(&dedicated, &[100.0, 301.0]),
            vec![-100.0, -301.0]
        );
    }

    #[test]
    fn descendants_and_unique_direct_child_respect_start_times_and_exclusions() {
        let rows = vec![
            row(100, 1, 100, 100_000.0),
            row(101, 100, 101, 50_000.0), // Older than parent -> PID reuse.
            row(102, 100, 102, 159_000.0),
            row(103, 100, 103, 159_500.0),
            row(104, 103, 103, 159_700.0),
        ];
        let desc: Vec<u32> = descendants_of_indices(&rows, 100.0)
            .into_iter()
            .map(|i| rows[i as usize].pid as u32)
            .collect();
        assert_eq!(desc, vec![102, 103, 104]);

        let root = NativeTreeRootInput {
            pid: 100.0,
            started_at: 100_000.0,
            seen_at: None,
            pgid: None,
        };
        assert_eq!(
            find_unique_direct_child_index(&rows, &root, "darwin", 159_000.0, &[], 9999.0),
            None
        );
        let excluded = vec![NativeProcessIdInput {
            pid: 102.0,
            started_at: 159_000.0,
        }];
        let unique =
            find_unique_direct_child_index(&rows, &root, "darwin", 159_000.0, &excluded, 9999.0)
                .expect("unique child");
        assert_eq!(rows[unique as usize].pid as u32, 103);
    }
}
