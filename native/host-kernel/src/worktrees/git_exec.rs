//! Git subprocess execution and host-callback bridge for async worktree operations.
//!
//! Supports both direct Tokio Git execution (preserving custom Git environment, timeouts,
//! bounded pipes, and Windows Job / Unix process-group supervision) and host-provided `Exec`
//! callbacks (preserving host concurrency pools, teardown cancellation, and test hooks).

use crate::exec::{ExecRequest, execute_command};
use crate::host_paths::{
    dirname_for_platform, is_absolute_for_platform, is_inside, join_path, resolve_git_path,
    resolve_path, strip_windows_prefix,
};
use crate::process_status::os_error_code;
use crate::worktrees::layout::fold_ref;
use crate::worktrees::ops::WorktreeHostCall;
use crate::worktrees::verify::{self, IsSafeLeftoverDirInput, ListedWorktree, VerifyDotGitOutput};
use crate::worktrees::{PlatformKind, folder_name, same_path, trim_trailing_seps};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};

pub(crate) const GIT_TIMEOUT_MS: u32 = 10_000;
pub(crate) const WORKTREE_ADD_TIMEOUT_MS: u32 = 300_000;
pub(crate) const WORKTREE_REMOVE_TIMEOUT_MS: u32 = 120_000;
pub(crate) const DEFAULT_ADD_RETRY_DELAYS_MS: &[u64] = &[100, 200, 400, 800];
pub(crate) const DEFAULT_REMOVE_RETRY_DELAYS_MS: &[u64] = &[100, 200, 400, 800];

const DEFAULT_MAX_BUFFER: u32 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GitExecResult {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) failure: Option<String>,
    pub(crate) message: String,
}

impl GitExecResult {
    pub(crate) fn ok(&self) -> bool {
        self.failure.is_none() && self.code == Some(0)
    }

    fn failed(failure: &str, message: impl Into<String>) -> Self {
        Self {
            code: None,
            stdout: String::new(),
            stderr: String::new(),
            failure: Some(failure.to_owned()),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum WorktreeOpError {
    RepoUnborn {
        path: String,
    },
    BaseNotFound {
        base: String,
    },
    OutsideRoot,
    NamesTaken {
        first: String,
        last: String,
    },
    TooManyRepos {
        available: Vec<String>,
        #[serde(rename = "projectRoot")]
        project_root: String,
    },
    RepoNotInProject {
        path: String,
    },
    NoValidRepos,
    AmbiguousRepo {
        input: String,
        candidates: Vec<String>,
    },
    UnusableBranch {
        name: String,
        reason: String,
    },
    InvalidBase {
        field: String,
        reason: String,
        max: usize,
    },
    ChangedSinceInspected,
    UnsavedCommits,
    NotOfProject,
    NotTaskFolder,
    TargetExists {
        path: String,
    },
    BranchGone {
        branch: String,
    },
    BranchDeleteFailed {
        branch: String,
        result: Box<GitExecResult>,
    },
    GitCommandFailed {
        label: String,
        result: Box<GitExecResult>,
    },
    RawGitError {
        message: String,
    },
    Errno {
        code: String,
        message: String,
    },
    Cancelled,
}

impl WorktreeOpError {
    pub(crate) fn git_error(label: &str, result: GitExecResult) -> Self {
        Self::GitCommandFailed {
            label: label.to_owned(),
            result: Box::new(result),
        }
    }

    pub(crate) fn errno_from_io(err: &io::Error, context: &str) -> Self {
        let code = os_error_code(err);
        Self::Errno {
            code: code.to_owned(),
            message: format!("{context} ({code})"),
        }
    }
}

pub(crate) struct NativeGitRunner {
    binary: String,
    env: BTreeMap<String, String>,
    permits: Semaphore,
    host_status: bool,
}

impl NativeGitRunner {
    pub(crate) fn new(
        binary: String,
        env: BTreeMap<String, String>,
        concurrency: usize,
        host_status: bool,
    ) -> Self {
        Self {
            binary,
            env,
            permits: Semaphore::new(concurrency),
            host_status,
        }
    }

    async fn run(
        &self,
        cwd: &str,
        args: &[String],
        timeout_ms: u32,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> GitExecResult {
        let _permit = tokio::select! {
            biased;
            _ = wait_cancelled(&mut cancel_rx) => return GitExecResult::failed("killed", "The command was aborted"),
            permit = self.permits.acquire() => match permit {
                Ok(permit) => permit,
                Err(_) => return GitExecResult::failed("killed", "The git service was disposed"),
            }
        };
        execute_native_git(&self.binary, args, cwd, &self.env, timeout_ms, cancel_rx).await
    }
}

// Reuse the kernel's supervised process runner. Keep its pipe buffers out
// of the nested worktree futures, which can be several levels deep.
async fn execute_native_git(
    command: &str,
    args: &[String],
    cwd: &str,
    env: &BTreeMap<String, String>,
    timeout_ms: u32,
    mut cancel_rx: watch::Receiver<bool>,
) -> GitExecResult {
    let request = ExecRequest {
        command: command.to_owned(),
        args: args.to_vec(),
        cwd: Some(cwd.to_owned()),
        env: Some(env.clone()),
        timeout_ms,
        max_stdout_bytes: DEFAULT_MAX_BUFFER,
        max_stderr_bytes: DEFAULT_MAX_BUFFER,
    };
    let (cancel, receiver) = oneshot::channel();
    let mut process = Box::pin(execute_command(request, receiver));
    let result = tokio::select! {
        biased;
        _ = wait_cancelled(&mut cancel_rx) => {
            let _ = cancel.send(());
            process.await
        }
        output = &mut process => output,
    };
    let output = match result {
        Ok(output) => output,
        Err(err) => return GitExecResult::failed("spawn", err.reason),
    };
    let failure = if output.cancelled {
        Some(("killed", "The command was aborted".to_owned()))
    } else if output.cwd_missing {
        Some(("cwd-missing", "Working directory does not exist".to_owned()))
    } else if output.spawn_error_code.as_deref() == Some("ENOENT") {
        Some(("not-found", "Command was not found on PATH".to_owned()))
    } else if let Some(reason) = output.spawn_error_message {
        Some(("spawn", reason))
    } else if output.max_buffer_exceeded {
        Some(("max-buffer", "Command output exceeded maxBuffer".to_owned()))
    } else if output.timed_out {
        Some(("timeout", format!("timed out after {timeout_ms} ms")))
    } else if output.code.is_none() {
        let message = output
            .signal
            .map(|name| format!("Command terminated by signal {name}"))
            .unwrap_or_else(|| "The command was terminated".to_owned());
        Some(("killed", message))
    } else {
        None
    };
    GitExecResult {
        code: output.code,
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        failure: failure.as_ref().map(|(kind, _)| (*kind).to_owned()),
        message: failure.map(|(_, message)| message).unwrap_or_default(),
    }
}

async fn wait_cancelled(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|v| *v).await;
}

#[derive(Clone)]
pub(crate) enum GitExecutor {
    Native(Arc<NativeGitRunner>),
    Callback,
}

#[derive(Clone)]
pub(crate) struct HostBridge {
    pub(crate) platform: PlatformKind,
    pub(crate) home_dir: String,
    pub(crate) add_retry_delays_ms: Vec<u64>,
    pub(crate) remove_retry_delays_ms: Vec<u64>,
    pub(crate) git_executor: GitExecutor,
    pub(crate) retention: super::saved_commits::Retention,
    pub(crate) has_taken_by_pr: bool,
    pub(crate) has_still_wanted: bool,
    pub(crate) has_custom_realpath: bool,
    pub(crate) has_custom_read_dot_git_pointer: bool,
    call_tx: Option<mpsc::Sender<WorktreeHostCall>>,
    pending: Arc<Mutex<HashMap<u32, oneshot::Sender<String>>>>,
    next_id: Arc<AtomicU32>,
    cancel_rx: watch::Receiver<bool>,
    warnings: Arc<Mutex<Vec<String>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TakenByPrResponse {
    taken: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StillWantedResponse {
    wanted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RealpathResponse {
    ok: bool,
    path: Option<String>,
    code: Option<String>,
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadDotGitPointerResponse {
    pointer: Option<String>,
}

impl HostBridge {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        platform: PlatformKind,
        home_dir: String,
        add_retry_delays_ms: Vec<u64>,
        remove_retry_delays_ms: Vec<u64>,
        git_executor: GitExecutor,
        retention: super::saved_commits::Retention,
        has_taken_by_pr: bool,
        has_still_wanted: bool,
        has_custom_realpath: bool,
        has_custom_read_dot_git_pointer: bool,
        call_tx: Option<mpsc::Sender<WorktreeHostCall>>,
        pending: Arc<Mutex<HashMap<u32, oneshot::Sender<String>>>>,
        cancel_rx: watch::Receiver<bool>,
    ) -> Self {
        Self {
            platform,
            home_dir,
            add_retry_delays_ms,
            remove_retry_delays_ms,
            git_executor,
            retention,
            has_taken_by_pr,
            has_still_wanted,
            has_custom_realpath,
            has_custom_read_dot_git_pointer,
            call_tx,
            pending,
            next_id: Arc::new(AtomicU32::new(1)),
            cancel_rx,
            warnings: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// A cancelled add still needs bounded Git commands to unregister its
    /// worktree. Never detach callback requests that need a live JS host.
    pub(crate) fn for_rollback(&self) -> (Self, Option<watch::Sender<bool>>) {
        let mut cleanup = self.clone();
        if matches!(self.git_executor, GitExecutor::Native(_)) {
            let (tx, rx) = watch::channel(false);
            cleanup.cancel_rx = rx;
            cleanup.has_custom_realpath = false;
            return (cleanup, Some(tx));
        }
        (cleanup, None)
    }

    pub(crate) fn check_cancelled(&self) -> Result<(), WorktreeOpError> {
        if *self.cancel_rx.borrow() {
            Err(WorktreeOpError::Cancelled)
        } else {
            Ok(())
        }
    }

    pub(crate) fn cancel_receiver(&self) -> watch::Receiver<bool> {
        self.cancel_rx.clone()
    }

    pub(crate) async fn sleep_cancellable(&self, ms: u64) -> Result<(), WorktreeOpError> {
        if *self.cancel_rx.borrow() {
            return Err(WorktreeOpError::Cancelled);
        }
        if ms == 0 {
            return Ok(());
        }
        let mut rx = self.cancel_rx.clone();
        tokio::select! {
            biased;
            _ = wait_cancelled(&mut rx) => Err(WorktreeOpError::Cancelled),
            _ = tokio::time::sleep(std::time::Duration::from_millis(ms)) => Ok(()),
        }
    }

    pub(crate) fn is_windows(&self) -> bool {
        self.platform.is_windows()
    }

    pub(crate) fn long_paths(&self) -> &'static [&'static str] {
        if self.is_windows() {
            &["-c", "core.longpaths=true"]
        } else {
            &[]
        }
    }

    pub(crate) fn push_warnings(&self, mut items: Vec<String>) {
        if items.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.warnings.lock() {
            guard.append(&mut items);
        }
    }

    pub(crate) fn drain_warnings(&self) -> Vec<String> {
        self.warnings
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }

    async fn call_host(&self, mut call: WorktreeHostCall) -> Result<String, WorktreeOpError> {
        if *self.cancel_rx.borrow() {
            return Err(WorktreeOpError::Cancelled);
        }
        let Some(tx) = self.call_tx.as_ref() else {
            return Err(WorktreeOpError::RawGitError {
                message: "Host callback channel is unavailable".to_owned(),
            });
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        call.id = id;
        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut guard = self
                .pending
                .lock()
                .map_err(|_| WorktreeOpError::Cancelled)?;
            guard.insert(id, resp_tx);
        }
        if tx.send(call).await.is_err() {
            if let Ok(mut guard) = self.pending.lock() {
                guard.remove(&id);
            }
            return Err(WorktreeOpError::Cancelled);
        }
        let mut cancel_rx = self.cancel_rx.clone();
        tokio::select! {
            _ = wait_cancelled(&mut cancel_rx) => {
                if let Ok(mut guard) = self.pending.lock() {
                    guard.remove(&id);
                }
                Err(WorktreeOpError::Cancelled)
            }
            res = resp_rx => res.map_err(|_| WorktreeOpError::Cancelled),
        }
    }

    pub(crate) async fn git(
        &self,
        cwd: &str,
        args: &[String],
        timeout_ms: u32,
    ) -> Result<GitExecResult, WorktreeOpError> {
        match &self.git_executor {
            GitExecutor::Native(runner)
                if !(runner.host_status && args.first().is_some_and(|arg| arg == "status")) =>
            {
                Ok(Box::pin(runner.run(cwd, args, timeout_ms, self.cancel_rx.clone())).await)
            }
            // Keep expensive status scans on the host's dedicated pool.
            GitExecutor::Native(_) | GitExecutor::Callback => {
                let raw = self
                    .call_host(WorktreeHostCall {
                        id: 0,
                        kind: "git".to_owned(),
                        cwd: Some(cwd.to_owned()),
                        args: Some(args.to_vec()),
                        timeout_ms: Some(timeout_ms),
                        value: None,
                    })
                    .await?;
                serde_json::from_str::<GitExecResult>(&raw).map_err(|_| {
                    WorktreeOpError::RawGitError {
                        message: "Invalid git callback response".to_owned(),
                    }
                })
            }
        }
    }

    pub(crate) async fn git_default(
        &self,
        cwd: &str,
        args: &[&str],
    ) -> Result<GitExecResult, WorktreeOpError> {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        self.git(cwd, &owned, GIT_TIMEOUT_MS).await
    }

    pub(crate) async fn taken_by_pull_request(
        &self,
        branch: &str,
    ) -> Result<bool, WorktreeOpError> {
        if !self.has_taken_by_pr {
            return Ok(false);
        }
        let raw = self
            .call_host(WorktreeHostCall {
                id: 0,
                kind: "takenByPullRequest".to_owned(),
                cwd: None,
                args: None,
                timeout_ms: None,
                value: Some(branch.to_owned()),
            })
            .await?;
        serde_json::from_str::<TakenByPrResponse>(&raw)
            .map(|r| r.taken)
            .map_err(|_| WorktreeOpError::RawGitError {
                message: "Invalid takenByPullRequest callback response".to_owned(),
            })
    }

    pub(crate) async fn still_wanted(&self) -> Result<bool, WorktreeOpError> {
        if !self.has_still_wanted {
            return Ok(true);
        }
        let raw = self
            .call_host(WorktreeHostCall {
                id: 0,
                kind: "stillWanted".to_owned(),
                cwd: None,
                args: None,
                timeout_ms: None,
                value: None,
            })
            .await?;
        serde_json::from_str::<StillWantedResponse>(&raw)
            .map(|r| r.wanted)
            .map_err(|_| WorktreeOpError::RawGitError {
                message: "Invalid stillWanted callback response".to_owned(),
            })
    }

    pub(crate) async fn canonical(&self, value: &str) -> Result<String, WorktreeOpError> {
        let is_windows = self.is_windows();
        if !is_absolute_for_platform(value, is_windows) {
            return Err(WorktreeOpError::Errno {
                code: "EINVAL".to_owned(),
                message: format!("Not an absolute path: {value}"),
            });
        }
        let resolved = resolve_path(value, "", is_windows);
        if self.has_custom_realpath {
            let raw = self
                .call_host(WorktreeHostCall {
                    id: 0,
                    kind: "realpath".to_owned(),
                    cwd: None,
                    args: None,
                    timeout_ms: None,
                    value: Some(resolved),
                })
                .await?;
            let resp = serde_json::from_str::<RealpathResponse>(&raw).map_err(|_| {
                WorktreeOpError::RawGitError {
                    message: "Invalid realpath callback response".to_owned(),
                }
            })?;
            if !resp.ok {
                return Err(WorktreeOpError::Errno {
                    code: resp.code.unwrap_or_else(|| "ENOENT".to_owned()),
                    message: resp
                        .message
                        .unwrap_or_else(|| "Could not canonicalize path".to_owned()),
                });
            }
            let real = resp.path.unwrap_or_default();
            let stripped = if is_windows {
                strip_windows_prefix(&real)
            } else {
                real
            };
            return Ok(trim_trailing_seps(&stripped, is_windows));
        }

        tokio::task::spawn_blocking(move || {
            let real = std::fs::canonicalize(&resolved).map_err(|err| {
                WorktreeOpError::errno_from_io(&err, "Could not canonicalize path")
            })?;
            let real_str = real.to_string_lossy().into_owned();
            let stripped = if is_windows {
                strip_windows_prefix(&real_str)
            } else {
                real_str
            };
            Ok(trim_trailing_seps(&stripped, is_windows))
        })
        .await
        .map_err(|_| WorktreeOpError::RawGitError {
            message: "Canonicalize worker failed".to_owned(),
        })?
    }

    pub(crate) async fn canonical_or_resolved(&self, target_path: &str) -> String {
        if let Ok(canon) = self.canonical(target_path).await {
            return canon;
        }
        let is_windows = self.is_windows();
        let parent = dirname_for_platform(target_path, is_windows);
        if parent != target_path
            && let Ok(canon_parent) = self.canonical(&parent).await
        {
            return join_path(
                &canon_parent,
                &folder_name(target_path, is_windows),
                is_windows,
            );
        }
        resolve_path(target_path, "", is_windows)
    }

    pub(crate) async fn read_dot_git_pointer(&self, dir: &str) -> Option<String> {
        if self.has_custom_read_dot_git_pointer {
            let raw = self
                .call_host(WorktreeHostCall {
                    id: 0,
                    kind: "readDotGitPointer".to_owned(),
                    cwd: None,
                    args: None,
                    timeout_ms: None,
                    value: Some(dir.to_owned()),
                })
                .await
                .ok()?;
            return serde_json::from_str::<ReadDotGitPointerResponse>(&raw)
                .ok()
                .and_then(|r| r.pointer);
        }
        let dir_owned = dir.to_owned();
        let is_windows = self.is_windows();
        tokio::task::spawn_blocking(move || verify::read_dot_git_pointer(&dir_owned, is_windows))
            .await
            .ok()
            .flatten()
    }

    pub(crate) async fn path_exists(&self, target: &str) -> Result<bool, WorktreeOpError> {
        let target_owned = target.to_owned();
        let state = tokio::task::spawn_blocking(move || verify::path_state(&target_owned))
            .await
            .map_err(|_| WorktreeOpError::RawGitError {
                message: "Path state worker failed".to_owned(),
            })?;
        if let Some(code) = state.error_code {
            return Err(WorktreeOpError::Errno {
                code,
                message: state
                    .error_message
                    .unwrap_or_else(|| "Could not inspect path".to_owned()),
            });
        }
        Ok(state.exists)
    }

    pub(crate) async fn is_directory(&self, target: &str) -> bool {
        let target_owned = target.to_owned();
        tokio::task::spawn_blocking(move || verify::is_directory(&target_owned))
            .await
            .unwrap_or(false)
    }

    pub(crate) async fn verify_dot_git(&self, worktree_path: &str) -> VerifyDotGitOutput {
        let path_owned = worktree_path.to_owned();
        let is_windows = self.is_windows();
        tokio::task::spawn_blocking(move || verify::verify_dot_git(&path_owned, is_windows))
            .await
            .unwrap_or_else(|_| VerifyDotGitOutput::Err {
                ok: false,
                reason: "Worktree .git verification worker failed".to_owned(),
            })
    }

    pub(crate) async fn mkdir_all(&self, target: &str) -> Result<(), WorktreeOpError> {
        let target_owned = target.to_owned();
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&target_owned)
                .map_err(|err| WorktreeOpError::errno_from_io(&err, "Could not create directory"))
        })
        .await
        .map_err(|_| WorktreeOpError::RawGitError {
            message: "Directory creation worker failed".to_owned(),
        })?
    }

    pub(crate) async fn list_worktrees(
        &self,
        project_path: &str,
    ) -> Result<Vec<ListedWorktree>, WorktreeOpError> {
        let result = self
            .git_default(project_path, &["worktree", "list", "--porcelain", "-z"])
            .await?;
        if !result.ok() {
            return Err(WorktreeOpError::git_error("git worktree list", result));
        }
        let stdout = result.stdout;
        let is_windows = self.is_windows();
        let canonicalize_native = !self.has_custom_realpath;
        let mut listed = tokio::task::spawn_blocking(move || {
            verify::parse_worktree_list(&stdout, is_windows, canonicalize_native)
        })
        .await
        .map_err(|_| WorktreeOpError::RawGitError {
            message: "Worktree list parser worker failed".to_owned(),
        })?;

        if self.has_custom_realpath {
            for entry in &mut listed {
                if let Ok(canon) = self.canonical(&entry.path).await {
                    entry.path = canon;
                }
            }
        }
        Ok(listed)
    }

    pub(crate) async fn resolve_commit(
        &self,
        cwd: &str,
        rev: &str,
    ) -> Result<Option<String>, WorktreeOpError> {
        if rev.is_empty() || rev.contains('\0') {
            return Ok(None);
        }
        let rev_arg = format!("{rev}^{{commit}}");
        let result = self
            .git_default(
                cwd,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    &rev_arg,
                ],
            )
            .await?;
        if result.failure.is_none() && result.code == Some(1) {
            return Ok(None);
        }
        if !result.ok() {
            return Err(WorktreeOpError::git_error("git rev-parse", result));
        }
        let trimmed = result.stdout.trim();
        Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
    }

    pub(crate) async fn branch_head(
        &self,
        cwd: &str,
        branch: &str,
    ) -> Result<Option<String>, WorktreeOpError> {
        self.resolve_commit(cwd, &format!("refs/heads/{branch}"))
            .await
    }

    /// Fail-closed check for an existing local branch so rollback never deletes a branch
    /// unless we proved it did not exist beforehand.
    pub(crate) async fn has_local_branch(&self, repo_path: &str, branch: &str) -> bool {
        let Ok(result) = self
            .git_default(
                repo_path,
                &["for-each-ref", "--format=%(refname)", "refs/heads/"],
            )
            .await
        else {
            return true;
        };
        if !result.ok() {
            return true;
        }
        let key = fold_ref(branch, self.platform);
        for raw_line in result.stdout.split('\n') {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if let Some(name) = line.strip_prefix("refs/heads/")
                && fold_ref(name, self.platform) == key
            {
                return true;
            }
        }
        false
    }

    pub(crate) async fn resolve_repo_root(&self, target_path: &str) -> (String, String, bool) {
        let is_windows = self.is_windows();
        let top_res = self
            .git_default(target_path, &["rev-parse", "--show-toplevel"])
            .await
            .ok();
        let resolved_top = top_res
            .filter(GitExecResult::ok)
            .map(|r| r.stdout.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(|s| resolve_git_path(target_path, &s, is_windows));

        let canonical_path = self
            .canonical(target_path)
            .await
            .unwrap_or_else(|_| resolve_path(target_path, "", is_windows));
        let canonical_top = match resolved_top {
            Some(ref top) => self.canonical(top).await.unwrap_or_else(|_| top.clone()),
            None => canonical_path.clone(),
        };
        let is_subdir = is_inside(&canonical_path, &canonical_top, is_windows);
        let canonical_repo_root = if is_subdir {
            canonical_top
        } else {
            canonical_path.clone()
        };
        (canonical_path, canonical_repo_root, is_subdir)
    }

    pub(crate) async fn is_safe_leftover_dir(
        &self,
        repo_path: &str,
        target_path: &str,
        container_root: Option<&str>,
    ) -> bool {
        let (canonical_repo, canonical_repo_root, _) = self.resolve_repo_root(repo_path).await;
        let input = IsSafeLeftoverDirInput {
            canonical_repo,
            canonical_repo_root,
            target_path: target_path.to_owned(),
            home_dir: self.home_dir.clone(),
            container_root: container_root.map(str::to_owned),
            platform: self.platform.as_str().to_owned(),
        };
        let is_windows = self.is_windows();
        tokio::task::spawn_blocking(move || verify::is_safe_leftover_dir(&input, is_windows))
            .await
            .unwrap_or(false)
    }

    pub(crate) async fn entry_of(
        &self,
        repo: &str,
        target: &str,
    ) -> Result<Option<ListedWorktree>, WorktreeOpError> {
        let real = self.canonical_or_resolved(target).await;
        Ok(self
            .list_worktrees(repo)
            .await?
            .into_iter()
            .skip(1)
            .find(|entry| {
                self.same_path(&entry.path, &real) || self.same_path(&entry.path, target)
            }))
    }

    /// Resolves the shared Git common directory for `repo`, using a fast `.git` metadata read for
    /// repository roots and linked worktrees before falling back to `git rev-parse --git-common-dir`.
    pub(crate) async fn common_git_dir(
        &self,
        repo: &str,
    ) -> Result<Option<String>, WorktreeOpError> {
        let is_windows = self.is_windows();
        if !self.has_custom_read_dot_git_pointer {
            let repo_owned = repo.to_owned();
            let fast = tokio::task::spawn_blocking(move || {
                let dot_git = join_path(&repo_owned, ".git", is_windows);
                let meta = std::fs::symlink_metadata(&dot_git).ok()?;
                if meta.is_dir() {
                    return Some(dot_git);
                }
                if !meta.is_file() {
                    return None;
                }
                let pointer = verify::read_dot_git_pointer(&repo_owned, is_windows)?;
                let git_dir = resolve_git_path(&repo_owned, &pointer, is_windows);
                let commondir_path = join_path(&git_dir, "commondir", is_windows);
                match std::fs::read_to_string(&commondir_path) {
                    Ok(raw) => {
                        let trimmed = raw.trim();
                        if trimmed.is_empty() {
                            None
                        } else {
                            Some(resolve_git_path(&git_dir, trimmed, is_windows))
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => Some(git_dir),
                    Err(_) => None,
                }
            })
            .await
            .ok()
            .flatten();
            if let Some(dir) = fast {
                return Ok(Some(self.canonical_or_resolved(&dir).await));
            }
        }

        let result = self
            .git_default(repo, &["rev-parse", "--git-common-dir"])
            .await?;
        if matches!(result.failure.as_deref(), Some("timeout" | "killed")) {
            return Err(WorktreeOpError::git_error("git rev-parse", result));
        }
        let raw = if result.ok() {
            result.stdout.trim()
        } else {
            ""
        };
        if raw.is_empty() {
            return Ok(None);
        }
        let resolved = resolve_git_path(repo, raw, is_windows);
        Ok(Some(self.canonical_or_resolved(&resolved).await))
    }

    pub(crate) async fn turn_key(&self, repo: &str) -> Result<String, WorktreeOpError> {
        let target = match self.common_git_dir(repo).await? {
            Some(common) => common,
            None => self.canonical_or_resolved(repo).await,
        };
        Ok(crate::host_paths::path_key(&target, self.is_windows()))
    }

    /// Folders Git currently lists as linked worktrees, which Git refuses to reuse even if missing on disk.
    pub(crate) async fn registered_folders(&self, repo: &str) -> Vec<String> {
        match self.list_worktrees(repo).await {
            Ok(listed) => listed.into_iter().skip(1).map(|entry| entry.path).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub(crate) fn same_path(&self, a: &str, b: &str) -> bool {
        same_path(a, b, self.is_windows())
    }
}
