//! Native busy/idle shell detection for Windows and Unix terminals.
//!
//! Keeps process-tree construction, console-helper filtering, foreground
//! process-group exclusion, and background root aggregation inside Rust so only
//! compact terminal busy summaries cross the N-API boundary.

use std::collections::{HashMap, HashSet, VecDeque};

use napi_derive::napi;

#[napi(object)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeUnixBusyTerminalInput {
    pub shell_pid: f64,
    pub busy: bool,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeUnixBackgroundProcess {
    pub pid: u32,
    pub comm: String,
    pub argv: Vec<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeUnixBusyTerminalResult {
    pub shell_pid: u32,
    pub report_foreground: bool,
    pub background_roots: Vec<NativeUnixBackgroundProcess>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeWindowsProcess {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ValidatedUnixTerminalInput {
    pub shell_pid: u32,
    pub busy: bool,
}

#[cfg(any(unix, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnixProcessMeta {
    pub pid: u32,
    pub ppid: u32,
    pub pgrp: u32,
    pub tpgid: Option<u32>,
    pub state: String,
    pub comm: String,
}

/// Whether `name` is a Windows console host helper rather than a user command.
#[cfg(any(windows, test))]
pub(super) fn is_console_helper(name: &str) -> bool {
    let trimmed = name.trim();
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    let stem = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".com"))
        .or_else(|| base.strip_suffix(".cmd"))
        .or_else(|| base.strip_suffix(".bat"))
        .unwrap_or(&base);
    matches!(
        stem,
        "conhost" | "openconsole" | "winpty-agent" | "conpty_console_list_agent"
    )
}

/// Returns the subset of `shell_pids` that have at least one descendant process
/// other than Windows console helpers. Console helper nodes are traversed
/// transparently and PID-reuse cycles terminate safely.
#[cfg(any(windows, test))]
pub(super) fn find_busy_windows_shell_pids(
    shell_pids: &[u32],
    entries: &[NativeWindowsProcess],
) -> Vec<u32> {
    if shell_pids.is_empty() || entries.is_empty() {
        return Vec::new();
    }

    let mut children_by_parent: HashMap<u32, Vec<&NativeWindowsProcess>> = HashMap::new();
    for entry in entries {
        if entry.pid == 0 || entry.parent_pid == 0 || entry.pid == entry.parent_pid {
            continue;
        }
        children_by_parent
            .entry(entry.parent_pid)
            .or_default()
            .push(entry);
    }

    let mut seen_shells = HashSet::with_capacity(shell_pids.len());
    let mut busy_shells = Vec::new();

    for &shell_pid in shell_pids {
        if shell_pid == 0 || !seen_shells.insert(shell_pid) {
            continue;
        }
        let mut visited = HashSet::new();
        visited.insert(shell_pid);
        let mut queue = VecDeque::new();
        queue.push_back(shell_pid);
        let mut has_child = false;

        while let Some(current) = queue.pop_front() {
            let Some(children) = children_by_parent.get(&current) else {
                continue;
            };
            for &child in children {
                if !visited.insert(child.pid) {
                    continue;
                }
                if !is_console_helper(&child.name) {
                    has_child = true;
                    break;
                }
                queue.push_back(child.pid);
            }
            if has_child {
                break;
            }
        }

        if has_child {
            busy_shells.push(shell_pid);
        }
    }

    busy_shells
}

/// Computes per-terminal foreground reporting and top-level background root
/// processes from lightweight Unix process metadata, invoking `resolve_process`
/// ONLY for the final selected background root PIDs.
#[cfg(any(unix, test))]
pub(super) fn compute_unix_busy_terminals<F>(
    terminals: &[ValidatedUnixTerminalInput],
    processes: &[UnixProcessMeta],
    exclude_pids: &[u32],
    mut resolve_process: F,
) -> Vec<NativeUnixBusyTerminalResult>
where
    F: FnMut(u32, &str) -> (String, Vec<String>),
{
    if terminals.is_empty() {
        return Vec::new();
    }

    let mut by_pid: HashMap<u32, &UnixProcessMeta> = HashMap::with_capacity(processes.len());
    let mut children_by_ppid: HashMap<u32, Vec<&UnixProcessMeta>> = HashMap::new();
    for proc in processes {
        if proc.pid == 0 || super::is_dead_unix_state(&proc.state) {
            continue;
        }
        by_pid.insert(proc.pid, proc);
        if proc.ppid != proc.pid {
            children_by_ppid.entry(proc.ppid).or_default().push(proc);
        }
    }

    let mut excluded_pids: HashSet<u32> = HashSet::new();
    let mut caller_pgrps: HashSet<u32> = HashSet::new();

    for &pid in exclude_pids {
        if pid == 0 {
            continue;
        }
        // Exclude the caller process and its entire descendant subtree.
        let mut queue = VecDeque::new();
        if excluded_pids.insert(pid) {
            queue.push_back(pid);
        }
        while let Some(current) = queue.pop_front() {
            if let Some(children) = children_by_ppid.get(&current) {
                for &child in children {
                    if excluded_pids.insert(child.pid) {
                        queue.push_back(child.pid);
                    }
                }
            }
        }
        if let Some(proc) = by_pid.get(&pid)
            && proc.pgrp > 0
        {
            caller_pgrps.insert(proc.pgrp);
        }
    }

    // Same-pgrp direct ancestors (e.g. `sh -c "kettu restart"`) also belong to the caller.
    for &pid in exclude_pids {
        let Some(leaf) = by_pid.get(&pid) else {
            continue;
        };
        if leaf.pgrp == 0 {
            continue;
        }
        let mut visited = HashSet::new();
        visited.insert(leaf.pid);
        let mut cursor = by_pid.get(&leaf.ppid).copied();
        while let Some(proc) = cursor {
            if !visited.insert(proc.pid) || proc.pgrp != leaf.pgrp {
                break;
            }
            excluded_pids.insert(proc.pid);
            cursor = by_pid.get(&proc.ppid).copied();
        }
    }

    let mut results = Vec::with_capacity(terminals.len());

    for terminal in terminals {
        let shell = by_pid.get(&terminal.shell_pid).copied();
        let shell_tpgid = shell.and_then(|s| s.tpgid.filter(|&tpgid| tpgid > 0 && tpgid != s.pgrp));

        let mut descendants: Vec<&UnixProcessMeta> = Vec::new();
        let mut seen = HashSet::new();
        seen.insert(terminal.shell_pid);
        let mut queue = VecDeque::new();
        if let Some(direct) = children_by_ppid.get(&terminal.shell_pid) {
            for &child in direct {
                queue.push_back(child);
            }
        }
        while let Some(proc) = queue.pop_front() {
            if !seen.insert(proc.pid) {
                continue;
            }
            if !excluded_pids.contains(&proc.pid) {
                descendants.push(proc);
            }
            if let Some(children) = children_by_ppid.get(&proc.pid) {
                for &child in children {
                    if !seen.contains(&child.pid) {
                        queue.push_back(child);
                    }
                }
            }
        }

        let foreground_is_caller_only = shell_tpgid.is_some_and(|tpgid| {
            caller_pgrps.contains(&tpgid) && !descendants.iter().any(|proc| proc.pgrp == tpgid)
        });
        let report_foreground = terminal.busy && !foreground_is_caller_only;

        let mut background_set: HashSet<u32> = HashSet::new();
        let mut background_list: Vec<&UnixProcessMeta> = Vec::new();
        for proc in descendants {
            if report_foreground && shell_tpgid == Some(proc.pgrp) {
                continue;
            }
            background_set.insert(proc.pid);
            background_list.push(proc);
        }

        let mut roots: Vec<&UnixProcessMeta> = background_list
            .into_iter()
            .filter(|proc| !background_set.contains(&proc.ppid))
            .collect();
        roots.sort_by_key(|proc| proc.pid);

        let background_roots = roots
            .into_iter()
            .map(|root| {
                let (comm, argv) = resolve_process(root.pid, &root.comm);
                NativeUnixBackgroundProcess {
                    pid: root.pid,
                    comm,
                    argv,
                }
            })
            .collect();

        results.push(NativeUnixBusyTerminalResult {
            shell_pid: terminal.shell_pid,
            report_foreground,
            background_roots,
        });
    }

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_busy_skips_console_helpers_traverses_through_them_and_handles_cycles() {
        let entries = vec![
            // Idle shell with only console helpers underneath.
            NativeWindowsProcess {
                pid: 1000,
                parent_pid: 500,
                name: "pwsh.exe".into(),
            },
            NativeWindowsProcess {
                pid: 1001,
                parent_pid: 1000,
                name: "C:\\Windows\\System32\\conhost.exe".into(),
            },
            NativeWindowsProcess {
                pid: 1002,
                parent_pid: 1001,
                name: "OpenConsole.EXE".into(),
            },
            NativeWindowsProcess {
                pid: 1003,
                parent_pid: 1000,
                name: "conpty_console_list_agent.exe".into(),
            },
            // Busy shell with a user process underneath a console helper.
            NativeWindowsProcess {
                pid: 2000,
                parent_pid: 500,
                name: "pwsh.exe".into(),
            },
            NativeWindowsProcess {
                pid: 2001,
                parent_pid: 2000,
                name: "winpty-agent.exe".into(),
            },
            NativeWindowsProcess {
                pid: 2002,
                parent_pid: 2001,
                name: "node.exe".into(),
            },
            // Shell with a PID-reuse cycle among console helpers.
            NativeWindowsProcess {
                pid: 3000,
                parent_pid: 500,
                name: "pwsh.exe".into(),
            },
            NativeWindowsProcess {
                pid: 3001,
                parent_pid: 3000,
                name: "conhost.exe".into(),
            },
            NativeWindowsProcess {
                pid: 3002,
                parent_pid: 3001,
                name: "openconsole.exe".into(),
            },
            NativeWindowsProcess {
                pid: 3001,
                parent_pid: 3002,
                name: "conhost.exe".into(),
            },
        ];

        assert!(is_console_helper("conhost.exe"));
        assert!(is_console_helper("C:\\Tools\\OpenConsole.EXE"));
        assert!(is_console_helper("winpty-agent.cmd"));
        assert!(is_console_helper("conpty_console_list_agent.exe"));
        assert!(!is_console_helper("node.exe"));

        let busy = find_busy_windows_shell_pids(&[1000, 2000, 3000, 2000], &entries);
        assert_eq!(busy, vec![2000]);
    }

    #[test]
    fn unix_busy_excludes_caller_group_dedups_background_roots_and_resolves_only_roots() {
        let processes = vec![
            // Terminal 1: foreground is caller's `sh -c "kettu restart"` plus one background job with a child.
            UnixProcessMeta {
                pid: 100,
                ppid: 1,
                pgrp: 100,
                tpgid: Some(200),
                state: "S".into(),
                comm: "zsh".into(),
            },
            UnixProcessMeta {
                pid: 200,
                ppid: 100,
                pgrp: 200,
                tpgid: Some(200),
                state: "S".into(),
                comm: "sh".into(),
            },
            UnixProcessMeta {
                pid: 201,
                ppid: 200,
                pgrp: 200,
                tpgid: Some(200),
                state: "S".into(),
                comm: "kettu".into(),
            },
            UnixProcessMeta {
                pid: 300,
                ppid: 100,
                pgrp: 300,
                tpgid: Some(200),
                state: "S".into(),
                comm: "sleep".into(),
            },
            UnixProcessMeta {
                pid: 301,
                ppid: 300,
                pgrp: 300,
                tpgid: Some(200),
                state: "S".into(),
                comm: "worker".into(),
            },
            // Dead zombie under shell must be ignored.
            UnixProcessMeta {
                pid: 302,
                ppid: 100,
                pgrp: 302,
                tpgid: Some(200),
                state: "Z".into(),
                comm: "defunct".into(),
            },
            // Terminal 2: busy foreground job (not caller) + unrelated background root.
            UnixProcessMeta {
                pid: 400,
                ppid: 1,
                pgrp: 400,
                tpgid: Some(410),
                state: "S".into(),
                comm: "bash".into(),
            },
            UnixProcessMeta {
                pid: 410,
                ppid: 400,
                pgrp: 410,
                tpgid: Some(410),
                state: "R".into(),
                comm: "cargo".into(),
            },
            UnixProcessMeta {
                pid: 420,
                ppid: 400,
                pgrp: 420,
                tpgid: Some(410),
                state: "S".into(),
                comm: "tail".into(),
            },
            // Unrelated system process should never have argv resolved.
            UnixProcessMeta {
                pid: 999,
                ppid: 1,
                pgrp: 999,
                tpgid: None,
                state: "S".into(),
                comm: "systemd".into(),
            },
        ];

        let mut resolved_pids = Vec::new();
        let results = compute_unix_busy_terminals(
            &[
                ValidatedUnixTerminalInput {
                    shell_pid: 100,
                    busy: true,
                },
                ValidatedUnixTerminalInput {
                    shell_pid: 400,
                    busy: true,
                },
            ],
            &processes,
            &[201],
            |pid, comm| {
                resolved_pids.push(pid);
                (
                    comm.to_string(),
                    vec![comm.to_string(), format!("arg-{pid}")],
                )
            },
        );

        // Only the two background roots (300 and 420) should have argv resolved.
        assert_eq!(resolved_pids, vec![300, 420]);
        assert_eq!(
            results,
            vec![
                NativeUnixBusyTerminalResult {
                    shell_pid: 100,
                    report_foreground: false,
                    background_roots: vec![NativeUnixBackgroundProcess {
                        pid: 300,
                        comm: "sleep".into(),
                        argv: vec!["sleep".into(), "arg-300".into()],
                    }],
                },
                NativeUnixBusyTerminalResult {
                    shell_pid: 400,
                    report_foreground: true,
                    background_roots: vec![NativeUnixBackgroundProcess {
                        pid: 420,
                        comm: "tail".into(),
                        argv: vec!["tail".into(), "arg-420".into()],
                    }],
                },
            ]
        );
    }

    #[test]
    fn unix_busy_terminates_safely_on_ppid_cycles() {
        let processes = vec![
            UnixProcessMeta {
                pid: 10,
                ppid: 11,
                pgrp: 10,
                tpgid: Some(10),
                state: "S".into(),
                comm: "sh".into(),
            },
            UnixProcessMeta {
                pid: 11,
                ppid: 10,
                pgrp: 10,
                tpgid: Some(10),
                state: "S".into(),
                comm: "helper".into(),
            },
        ];

        let results = compute_unix_busy_terminals(
            &[ValidatedUnixTerminalInput {
                shell_pid: 10,
                busy: false,
            }],
            &processes,
            &[11],
            |_, comm| (comm.to_string(), vec![comm.to_string()]),
        );
        assert_eq!(results.len(), 1);
        assert!(!results[0].report_foreground);
        assert!(results[0].background_roots.is_empty());
    }
}
