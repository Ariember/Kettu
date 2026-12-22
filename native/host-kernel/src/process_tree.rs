//! Process-tree analysis, command-line matching, and safe POSIX signal target
//! selection for Kettu's agent host.
//!
//! All algorithms are pure in-memory Rust computations exposed synchronously
//! over N-API so TypeScript keeps only OS/IPC orchestration and test-injection
//! seams without duplicating tree traversal or shell-command parsing.

mod command;
mod tree;

use napi_derive::napi;

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeProcessRowInput {
    pub pid: f64,
    pub ppid: f64,
    pub pgid: f64,
    pub started_at: f64,
    pub command: Option<String>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeTreeRootInput {
    pub pid: f64,
    pub started_at: f64,
    pub seen_at: Option<f64>,
    pub pgid: Option<f64>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeProcessIdInput {
    pub pid: f64,
    pub started_at: f64,
}

fn resolve_self_pid(self_pid: Option<f64>) -> f64 {
    self_pid.unwrap_or_else(|| f64::from(std::process::id()))
}

/// Returns the indices into `rows` belonging to `root`'s process tree, preserving
/// traversal order, start-time PID-reuse checks, and POSIX detached-group exemption.
#[napi]
pub fn analyze_process_tree(
    rows: Vec<NativeProcessRowInput>,
    root: NativeTreeRootInput,
    platform: String,
    exclude_detached: Option<bool>,
    self_pid: Option<f64>,
) -> Vec<u32> {
    tree::tree_of_indices(
        &rows,
        &root,
        &platform,
        exclude_detached.unwrap_or(false),
        resolve_self_pid(self_pid),
    )
}

/// Returns the indices into `rows` of all verified descendants under `pid` by
/// parent links alone, filtering out processes started before their parent.
#[napi]
pub fn find_process_descendants(rows: Vec<NativeProcessRowInput>, pid: f64) -> Vec<u32> {
    tree::descendants_of_indices(&rows, pid)
}

/// Computes POSIX signal targets (negative `-pgid` for owned groups, positive
/// `pid` otherwise) while preserving insertion order.
#[napi]
pub fn select_signal_targets(members: Vec<NativeProcessRowInput>, leaders: Vec<f64>) -> Vec<f64> {
    tree::select_signal_targets(&members, &leaders)
}

/// Computes safe POSIX signal targets for a command subtree: uses `-pgid` only
/// when a subtree process leads that group and no outside process in `all_rows`
/// shares it; otherwise targets individual positive PIDs.
#[napi]
pub fn select_safe_subtree_signal_targets(
    subtree: Vec<NativeProcessRowInput>,
    all_rows: Vec<NativeProcessRowInput>,
) -> Vec<f64> {
    tree::select_safe_subtree_signal_targets(&subtree, &all_rows)
}

/// Locates the top-level row indices in `rows` inside `root`'s process tree
/// that match `command` using tiered shell/env/runner/JVM/runtime matching.
#[napi]
pub fn find_command_roots(
    rows: Vec<NativeProcessRowInput>,
    root: NativeTreeRootInput,
    platform: String,
    command: String,
    started_at: f64,
    self_pid: Option<f64>,
) -> Vec<u32> {
    command::find_command_root_indices(
        &rows,
        &root,
        &platform,
        &command,
        started_at,
        resolve_self_pid(self_pid),
    )
}

/// Conservatively locates a single newly spawned direct child of `root` inside
/// the startup window that is not already in `excluded_processes`.
#[napi]
pub fn find_unique_direct_child(
    rows: Vec<NativeProcessRowInput>,
    root: NativeTreeRootInput,
    platform: String,
    started_at: f64,
    excluded_processes: Option<Vec<NativeProcessIdInput>>,
    self_pid: Option<f64>,
) -> Option<u32> {
    let excluded = excluded_processes.unwrap_or_default();
    tree::find_unique_direct_child_index(
        &rows,
        &root,
        &platform,
        started_at,
        &excluded,
        resolve_self_pid(self_pid),
    )
}
