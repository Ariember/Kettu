//! Async multi-repository Git worktree orchestration on Tokio.
//!
//! Owns the full scheduling, concurrency, path validation, branch conflict retry, nested
//! repository handling, filesystem verification, and atomic rollback for `create`, `addRepository`,
//! `recreate`, `remove`, `inspect`, `renameBranch`, `resolveLinkedWorktree`, `defaultBase`, and
//! `prune`, reusing existing native `verify` and `task_folder` modules directly.

use crate::host_paths::{
    dirname_for_platform, is_absolute_for_platform, is_inside, join_path, path_key,
    resolve_git_path, resolve_path,
};
use crate::worktrees::git_exec::{
    DEFAULT_ADD_RETRY_DELAYS_MS, DEFAULT_REMOVE_RETRY_DELAYS_MS, GitExecResult, GitExecutor,
    HostBridge, NativeGitRunner, WORKTREE_ADD_TIMEOUT_MS, WorktreeOpError,
};
use crate::worktrees::layout::{
    DefaultRepositoriesSetting, MAX_BASE_REF_LENGTH, MAX_LOST_NAMES, MAX_SUFFIX, RANDOM_SUFFIXES,
    RepoPathMapping, ResolveRequestedResult, SelectRepositoriesResult, TASK_FOLDER_CONCURRENCY,
    WORKTREE_DEFAULT_REPO_LIMIT, base_ref_problem, branch_problem, compute_task_folder_layout,
    extract_unreadable_worktree_id, fold_ref, folder_name_for, group_by_nesting_layers,
    has_nested_child, infer_task_folder_project_root, is_branch_made_meanwhile, is_node_absolute,
    is_worktree_gitdir_pointer, name_with_suffix, nested_child_rel_paths,
    normalize_relative_repo_path, resolve_added_repository_path, resolve_requested_repositories,
    select_worktree_repositories, sha256_hex_prefix8, sort_deepest_first,
    stderr_mentions_broken_worktree, task_folder_name_for,
};
use crate::worktrees::rollback::{
    RollbackWorktreeTarget, capture_worktree_pre_add_state, remove_container_safely_with_retry,
    remove_registered_worktree_with_retry, rollback_attempted_worktree, rollback_task_folder,
};
use crate::worktrees::saved_commits::{
    Commit, LeavingCommit, Retention, SavedCommits, UnsavedCommits,
};
use crate::worktrees::task_folder::{
    self, AgentDirCopy, CountExtraFilesInput, SharePlainEntriesInput, SharedRootInput,
};
use crate::worktrees::turns::{TurnGuard, acquire_turn};
use crate::worktrees::verify::{
    self, EnsureRootInput, ProbeExplicitRepoInput, VerifyDotGitOutput, is_commit_oid,
};
use crate::worktrees::{PlatformKind, folder_name, inside_root, relative_path};
use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{Mutex as AsyncMutex, OnceCell, Semaphore, mpsc, oneshot, watch};
use tokio::task::JoinSet;

const HOST_CALL_CHANNEL_CAPACITY: usize = 64;
const MERGE_CHECK_CACHE_SIZE: usize = 4096;
const MERGE_CACHE_INSTANCES_MAX: usize = 64;

#[napi(object, object_from_js = false, use_nullable = true)]
pub struct WorktreeHostCall {
    pub id: u32,
    pub kind: String,
    pub cwd: Option<String>,
    pub args: Option<Vec<String>>,
    pub timeout_ms: Option<u32>,
    pub value: Option<String>,
}

struct OpInner {
    calls: AsyncMutex<Option<mpsc::Receiver<WorktreeHostCall>>>,
    pending: Arc<Mutex<HashMap<u32, oneshot::Sender<String>>>>,
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<Option<String>>,
}

#[napi]
pub struct NativeWorktreeOp {
    inner: Arc<OpInner>,
}

#[napi]
impl NativeWorktreeOp {
    #[napi]
    pub fn next_call<'env>(
        &self,
        env: &'env Env,
    ) -> Result<PromiseRaw<'env, Option<WorktreeHostCall>>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move {
            let mut guard = inner.calls.lock().await;
            let Some(rx) = guard.as_mut() else {
                return Ok(None);
            };
            match rx.recv().await {
                Some(call) => Ok(Some(call)),
                None => {
                    *guard = None;
                    Ok(None)
                }
            }
        })
    }

    #[napi]
    pub fn respond(&self, id: u32, payload_json: String) -> Result<()> {
        let sender = self
            .inner
            .pending
            .lock()
            .map_err(|_| Error::from_reason("Worktree host callback state poisoned"))?
            .remove(&id);
        if let Some(tx) = sender {
            let _ = tx.send(payload_json);
        }
        Ok(())
    }

    #[napi]
    pub fn finish<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, String>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move {
            let mut rx = inner.done_rx.clone();
            rx.wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|guard| guard.clone())
                .ok_or_else(|| Error::from_reason("Worktree operation supervisor stopped"))
        })
    }

    #[napi]
    pub fn cancel(&self) {
        self.inner.cancel_tx.send_replace(true);
        if let Ok(mut guard) = self.inner.pending.lock() {
            guard.clear();
        }
    }
}

impl Drop for NativeWorktreeOp {
    fn drop(&mut self) {
        if self.inner.done_rx.borrow().is_none() {
            self.cancel();
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeOpRequest {
    platform: String,
    home_dir: String,
    now_ms: Option<i64>,
    saved_commits_days: Option<u16>,
    #[serde(default)]
    add_retry_delays_ms: Option<Vec<u64>>,
    #[serde(default)]
    remove_retry_delays_ms: Option<Vec<u64>>,
    #[serde(default)]
    merge_cache_id: Option<String>,
    #[serde(default)]
    exec_mode: Option<String>,
    #[serde(default)]
    git_binary: Option<String>,
    #[serde(default)]
    git_concurrency: Option<usize>,
    #[serde(default)]
    host_status: bool,
    #[serde(default)]
    has_taken_by_pr: bool,
    #[serde(default)]
    has_still_wanted: bool,
    #[serde(default)]
    has_custom_realpath: bool,
    #[serde(default)]
    has_custom_read_dot_git_pointer: bool,
    #[serde(flatten)]
    payload: WorktreeOpPayload,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum WorktreeOpPayload {
    DefaultBase {
        #[serde(rename = "projectPath")]
        project_path: String,
    },
    ResolveLinkedWorktree {
        #[serde(rename = "targetPath")]
        target_path: String,
    },
    Create {
        #[serde(rename = "projectPath")]
        project_path: String,
        #[serde(default, rename = "projectRoot")]
        project_root: Option<String>,
        #[serde(default)]
        root: Option<String>,
        #[serde(default)]
        base: Option<String>,
        #[serde(rename = "wantedBranch")]
        wanted_branch: String,
        #[serde(default, rename = "randomSuffixes")]
        random_suffixes: Vec<String>,
        #[serde(default)]
        repositories: Option<Vec<String>>,
        #[serde(default, rename = "projectRepositories")]
        project_repositories: Option<Vec<String>>,
        #[serde(default, rename = "ignoreRepositories")]
        ignore_repositories: Option<Vec<String>>,
        #[serde(default, rename = "defaultRepositories")]
        default_repositories: Option<DefaultRepositoriesSetting>,
    },
    RenameBranch {
        #[serde(rename = "projectPath")]
        project_path: String,
        record: WorktreeRecordData,
        current: String,
        wanted: String,
    },
    Inspect {
        #[serde(rename = "projectPath")]
        project_path: String,
        record: WorktreeRecordData,
    },
    Remove {
        #[serde(rename = "projectPath")]
        project_path: String,
        record: WorktreeRecordData,
        #[serde(rename = "branchMode")]
        branch_mode: String,
        expected: WorktreeInspectionData,
        #[serde(default)]
        confirmed: bool,
        #[serde(default, rename = "onlySettled")]
        only_settled: bool,
        #[serde(default, rename = "finishLeftover")]
        finish_leftover: bool,
    },
    AddRepository {
        #[serde(rename = "projectRoot")]
        project_root: String,
        #[serde(rename = "sessionCwd")]
        session_cwd: String,
        record: WorktreeRecordData,
        #[serde(rename = "repositoryPath")]
        repository_path: String,
        #[serde(default)]
        base: Option<String>,
    },
    Recreate {
        #[serde(rename = "projectPath")]
        project_path: String,
        record: WorktreeRecordData,
        #[serde(default, rename = "projectRoot")]
        project_root: Option<String>,
        #[serde(default, rename = "projectRepositories")]
        project_repositories: Option<Vec<String>>,
    },
    SweepSaved {
        #[serde(rename = "projectPath")]
        project_path: String,
    },
    Prune {
        #[serde(rename = "projectPath")]
        project_path: String,
        #[serde(default)]
        record: Option<WorktreeRecordData>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorktreeRepositoryRecordData {
    pub(crate) repo: String,
    pub(crate) path: String,
    pub(crate) base: String,
    pub(crate) base_oid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorktreeRecordData {
    pub(crate) path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cwd: Option<String>,
    pub(crate) branch: String,
    pub(crate) base: String,
    pub(crate) base_oid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) repositories: Option<Vec<WorktreeRepositoryRecordData>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) agent_copies: Vec<AgentDirCopy>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorktreeRepositoryInspectionData {
    pub(crate) repo: String,
    pub(crate) path: String,
    #[serde(flatten)]
    state: WorktreeInspectionData,
}

impl std::ops::Deref for WorktreeRepositoryInspectionData {
    type Target = WorktreeInspectionData;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorktreeInspectionData {
    pub(crate) exists: bool,
    pub(crate) branch_exists: bool,
    pub(crate) head: Option<String>,
    pub(crate) uncommitted: usize,
    pub(crate) unpushed: usize,
    pub(crate) merged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) unsaved_head: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) unlisted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unreachable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unsaved: Option<UnsavedCommits>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    commits: Vec<Commit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) repositories: Option<Vec<WorktreeRepositoryInspectionData>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct KeptRepositoryData {
    repo: String,
    path: String,
    kind: &'static str,
    repo_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoveWorktreeOutput {
    branch_deleted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    kept: Option<Vec<KeptRepositoryData>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    saved: Vec<SavedCommits>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind")]
enum LinkedWorktreeOutput {
    #[serde(rename = "not_linked_worktree")]
    NotLinkedWorktree,
    #[serde(rename = "invalid")]
    Invalid { reason: String },
    #[serde(rename = "linked_worktree", rename_all = "camelCase")]
    LinkedWorktree {
        main_repo_path: String,
        worktree_path: String,
        requested_path: String,
        branch: Option<String>,
        head_oid: Option<String>,
        base: String,
        base_oid: Option<String>,
        bare_main: bool,
    },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeOpOutcome {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<WorktreeOpError>,
    warnings: Vec<String>,
}

#[napi]
pub async fn start_worktree_op(
    request_json: String,
    git_env: Option<BTreeMap<String, String>>,
) -> Result<NativeWorktreeOp> {
    let req: WorktreeOpRequest = serde_json::from_str(&request_json)
        .map_err(|_| Error::from_reason("Invalid worktree operation request"))?;
    let platform = PlatformKind::parse(&req.platform)
        .map_err(|_| Error::from_reason("Unsupported worktree platform"))?;
    let add_retry_delays = req
        .add_retry_delays_ms
        .unwrap_or_else(|| DEFAULT_ADD_RETRY_DELAYS_MS.to_vec());
    let retry_delays = req
        .remove_retry_delays_ms
        .unwrap_or_else(|| DEFAULT_REMOVE_RETRY_DELAYS_MS.to_vec());
    let merge_cache = req.merge_cache_id.as_deref().map(get_merge_cache);

    let use_native_git = matches!(req.exec_mode.as_deref(), Some("native"));
    let git_executor = if use_native_git {
        let binary = req
            .git_binary
            .filter(|name| {
                !name.is_empty()
                    && !name.contains('\0')
                    && (!cfg!(windows) || std::path::Path::new(name).is_absolute())
            })
            .ok_or_else(|| Error::from_reason("Missing resolved Git command"))?;
        let concurrency = req
            .git_concurrency
            .filter(|n| (1..=Semaphore::MAX_PERMITS).contains(n))
            .ok_or_else(|| Error::from_reason("Invalid Git concurrency"))?;
        let env = git_env.ok_or_else(|| Error::from_reason("Missing Git environment"))?;
        GitExecutor::Native(Arc::new(NativeGitRunner::new(
            binary,
            env,
            concurrency,
            req.host_status,
        )))
    } else {
        GitExecutor::Callback
    };

    let needs_channel = !use_native_git
        || req.host_status
        || req.has_taken_by_pr
        || req.has_still_wanted
        || req.has_custom_realpath
        || req.has_custom_read_dot_git_pointer;
    let (call_tx, call_rx) = if needs_channel {
        let (tx, rx) = mpsc::channel(HOST_CALL_CHANNEL_CAPACITY);
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };

    let pending: Arc<Mutex<HashMap<u32, oneshot::Sender<String>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (done_tx, done_rx) = watch::channel(None);

    let bridge = HostBridge::new(
        platform,
        req.home_dir,
        add_retry_delays,
        retry_delays,
        git_executor,
        Retention::new(req.now_ms, req.saved_commits_days),
        req.has_taken_by_pr,
        req.has_still_wanted,
        req.has_custom_realpath,
        req.has_custom_read_dot_git_pointer,
        call_tx,
        Arc::clone(&pending),
        cancel_rx,
    );

    let payload = req.payload;
    tokio::spawn(async move {
        let outcome = match dispatch_op(&bridge, merge_cache.as_ref(), payload).await {
            Ok(result) => WorktreeOpOutcome {
                ok: true,
                result: Some(result),
                error: None,
                warnings: bridge.drain_warnings(),
            },
            Err(error) => WorktreeOpOutcome {
                ok: false,
                result: None,
                error: Some(error),
                warnings: bridge.drain_warnings(),
            },
        };
        let encoded = serde_json::to_string(&outcome).unwrap_or_else(|_| {
            r#"{"ok":false,"error":{"kind":"rawGitError","message":"Could not encode worktree result"},"warnings":[]}"#.to_owned()
        });
        done_tx.send_replace(Some(encoded));
    });

    Ok(NativeWorktreeOp {
        inner: Arc::new(OpInner {
            calls: AsyncMutex::new(call_rx),
            pending,
            cancel_tx,
            done_rx,
        }),
    })
}

async fn dispatch_op(
    bridge: &HostBridge,
    merge_cache: Option<&Arc<MergeCheckCache>>,
    payload: WorktreeOpPayload,
) -> std::result::Result<Value, WorktreeOpError> {
    match payload {
        WorktreeOpPayload::DefaultBase { project_path } => {
            let resolved = resolve_default_base(bridge, &project_path).await?;
            encode_value(resolved.map(|r| r.base))
        }
        WorktreeOpPayload::ResolveLinkedWorktree { target_path } => {
            let out = resolve_linked_worktree(bridge, &target_path).await;
            encode_value(out)
        }
        WorktreeOpPayload::Create {
            project_path,
            project_root,
            root,
            base,
            wanted_branch,
            random_suffixes,
            repositories,
            project_repositories,
            ignore_repositories,
            default_repositories,
        } => {
            let record = create_worktree(
                bridge,
                CreateParams {
                    project_path,
                    project_root,
                    root,
                    base,
                    wanted_branch,
                    random_suffixes,
                    repositories,
                    project_repositories,
                    ignore_repositories,
                    default_repositories,
                },
            )
            .await?;
            encode_value(record)
        }
        WorktreeOpPayload::RenameBranch {
            project_path,
            record,
            current,
            wanted,
        } => {
            let renamed = rename_branch(bridge, &project_path, &record, &current, &wanted).await?;
            encode_value(renamed)
        }
        WorktreeOpPayload::Inspect {
            project_path,
            record,
        } => {
            let inspection = inspect_worktree(bridge, merge_cache, &project_path, &record).await?;
            encode_value(inspection)
        }
        WorktreeOpPayload::Remove {
            project_path,
            record,
            branch_mode,
            expected,
            confirmed,
            only_settled,
            finish_leftover,
        } => {
            let mode = BranchRemovalMode::parse(&branch_mode)?;
            let out = remove_worktree(
                bridge,
                merge_cache,
                &project_path,
                &record,
                mode,
                &expected,
                confirmed,
                only_settled,
                finish_leftover,
            )
            .await?;
            encode_value(out)
        }
        WorktreeOpPayload::AddRepository {
            project_root,
            session_cwd,
            record,
            repository_path,
            base,
        } => {
            let added = add_repository(
                bridge,
                &project_root,
                &session_cwd,
                &record,
                &repository_path,
                base.as_deref(),
            )
            .await?;
            encode_value(added)
        }
        WorktreeOpPayload::Recreate {
            project_path,
            record,
            project_root,
            project_repositories,
        } => {
            let copies = recreate_worktree(
                bridge,
                &project_path,
                &record,
                project_root.as_deref(),
                project_repositories.as_deref(),
            )
            .await?;
            encode_value(copies)
        }
        WorktreeOpPayload::SweepSaved { project_path } => {
            let _turn = in_turn_for_repos(bridge, std::slice::from_ref(&project_path)).await?;
            bridge.sweep_saved(&project_path).await?;
            Ok(Value::Null)
        }
        WorktreeOpPayload::Prune {
            project_path,
            record,
        } => {
            prune_worktree(bridge, &project_path, record.as_ref()).await?;
            Ok(Value::Null)
        }
    }
}

fn encode_value<T: Serialize>(value: T) -> std::result::Result<Value, WorktreeOpError> {
    serde_json::to_value(value).map_err(|_| WorktreeOpError::RawGitError {
        message: "Could not encode worktree operation result".to_owned(),
    })
}

fn check_branch(name: &str) -> std::result::Result<(), WorktreeOpError> {
    if let Some(reason) = branch_problem(name) {
        return Err(WorktreeOpError::UnusableBranch {
            name: name.to_owned(),
            reason: reason.to_owned(),
        });
    }
    Ok(())
}

fn check_base(name: &str) -> std::result::Result<(), WorktreeOpError> {
    if let Some(reason) = base_ref_problem(name) {
        return Err(WorktreeOpError::InvalidBase {
            field: "base".to_owned(),
            reason: reason.to_owned(),
            max: MAX_BASE_REF_LENGTH,
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Bounded concurrency helper (preserves deterministic input order)
// ---------------------------------------------------------------------------

async fn map_limit<T, R, F, Fut>(
    items: Vec<T>,
    limit: usize,
    func: F,
) -> std::result::Result<Vec<R>, WorktreeOpError>
where
    T: Send + 'static,
    R: Send + 'static,
    F: Fn(T) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = std::result::Result<R, WorktreeOpError>> + Send + 'static,
{
    let total = items.len();
    if total == 0 {
        return Ok(Vec::new());
    }
    let semaphore = Arc::new(Semaphore::new(limit.max(1)));
    let func = Arc::new(func);
    let mut set = JoinSet::new();
    for (idx, item) in items.into_iter().enumerate() {
        let sem = Arc::clone(&semaphore);
        let f = Arc::clone(&func);
        set.spawn(async move {
            let _permit = sem
                .acquire_owned()
                .await
                .map_err(|_| WorktreeOpError::Cancelled)?;
            let value = f(item).await?;
            Ok::<(usize, R), WorktreeOpError>((idx, value))
        });
    }

    let mut slots: Vec<Option<R>> = (0..total).map(|_| None).collect();
    let mut first_err: Option<WorktreeOpError> = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok((idx, value))) => slots[idx] = Some(value),
            Ok(Err(err)) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
            Err(_) => {
                if first_err.is_none() {
                    first_err = Some(WorktreeOpError::RawGitError {
                        message: "Concurrent worktree task failed".to_owned(),
                    });
                }
            }
        }
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(slots.into_iter().map(Option::unwrap).collect())
}

// ---------------------------------------------------------------------------
// Shared Git ref / base / taken-names helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct TakenNames {
    local: HashSet<String>,
    remote: Vec<String>,
}

impl TakenNames {
    fn on_remote(&self, name: &str, platform: PlatformKind) -> bool {
        let suffix = format!("/{}", fold_ref(name, platform));
        self.remote.iter().any(|r| r.ends_with(&suffix))
    }

    fn is_taken_git(&self, name: &str, platform: PlatformKind) -> bool {
        let key = fold_ref(name, platform);
        self.local.contains(&key) || self.on_remote(name, platform)
    }
}

async fn taken_names(
    bridge: &HostBridge,
    cwd: &str,
) -> std::result::Result<TakenNames, WorktreeOpError> {
    let result = bridge
        .git_default(
            cwd,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/",
                "refs/remotes/",
            ],
        )
        .await?;
    if !result.ok() {
        return Err(WorktreeOpError::git_error("git for-each-ref", result));
    }
    let mut local = HashSet::new();
    let mut remote = Vec::new();
    for raw_line in result.stdout.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(name) = line.strip_prefix("refs/heads/") {
            local.insert(fold_ref(name, bridge.platform));
        } else if let Some(name) = line.strip_prefix("refs/remotes/") {
            remote.push(fold_ref(name, bridge.platform));
        }
    }
    Ok(TakenNames { local, remote })
}

async fn has_upstream(
    bridge: &HostBridge,
    cwd: &str,
    branch: &str,
) -> std::result::Result<bool, WorktreeOpError> {
    for key in ["remote", "merge"] {
        let cfg = format!("branch.{branch}.{key}");
        let result = bridge.git_default(cwd, &["config", "--get", &cfg]).await?;
        if result.failure.is_none() && result.code == Some(1) {
            continue;
        }
        if !result.ok() {
            return Err(WorktreeOpError::git_error("git config", result));
        }
        return Ok(true);
    }
    Ok(false)
}

async fn ensure_root_for(
    bridge: &HostBridge,
    project_path: &str,
    root: Option<&str>,
) -> std::result::Result<String, WorktreeOpError> {
    let is_windows = bridge.is_windows();
    let name = folder_name(project_path, is_windows);
    let (beside, fallback) = if root.is_none() {
        let parent = dirname_for_platform(project_path, is_windows);
        let beside_path = join_path(&parent, &format!("{name}-worktrees"), is_windows);
        let hash = sha256_hex_prefix8(&path_key(project_path, is_windows));
        let kettu_dir = join_path(&bridge.home_dir, ".kettu", is_windows);
        let wt_dir = join_path(&kettu_dir, "worktrees", is_windows);
        let fallback_path = join_path(&wt_dir, &format!("{name}-{hash}"), is_windows);
        (Some(beside_path), Some(fallback_path))
    } else {
        (None, None)
    };
    let req = EnsureRootInput {
        root: root.map(str::to_owned),
        beside,
        fallback,
        platform: bridge.platform.as_str().to_owned(),
    };
    let res = tokio::task::spawn_blocking(move || verify::ensure_root(&req, is_windows))
        .await
        .map_err(|_| WorktreeOpError::RawGitError {
            message: "Ensure root worker failed".to_owned(),
        })?;
    if !res.ok {
        return Err(WorktreeOpError::Errno {
            code: res.error_code.unwrap_or_else(|| "EIO".to_owned()),
            message: res
                .error_message
                .unwrap_or_else(|| "Could not create worktree root".to_owned()),
        });
    }
    res.root.ok_or_else(|| WorktreeOpError::Errno {
        code: "EIO".to_owned(),
        message: "Could not resolve worktree root".to_owned(),
    })
}

async fn symbolic_ref_short(bridge: &HostBridge, cwd: &str, ref_name: &str) -> Option<String> {
    let result = bridge
        .git_default(cwd, &["symbolic-ref", "--quiet", "--short", ref_name])
        .await
        .ok()?;
    if !result.ok() {
        return None;
    }
    let val = result.stdout.trim();
    (!val.is_empty()).then(|| val.to_owned())
}

async fn is_inside_work_tree(bridge: &HostBridge, cwd: &str) -> bool {
    bridge
        .git_default(cwd, &["rev-parse", "--is-inside-work-tree"])
        .await
        .ok()
        .is_some_and(|r| r.ok() && r.stdout.trim() == "true")
}

async fn is_ancestor(
    bridge: &HostBridge,
    cwd: &str,
    a: &str,
    b: &str,
) -> std::result::Result<bool, WorktreeOpError> {
    let result = bridge
        .git_default(cwd, &["merge-base", "--is-ancestor", a, b])
        .await?;
    if result.failure.is_none() && result.code == Some(1) {
        return Ok(false);
    }
    if !result.ok() {
        return Err(WorktreeOpError::git_error("git merge-base", result));
    }
    Ok(true)
}

async fn primary_remote(bridge: &HostBridge, repo: &str) -> Option<String> {
    let result = bridge.git_default(repo, &["remote"]).await.ok()?;
    if !result.ok() {
        return None;
    }
    let remotes: Vec<&str> = result
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if remotes.contains(&"origin") {
        Some("origin".to_owned())
    } else if remotes.len() == 1 {
        Some(remotes[0].to_owned())
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct ResolvedBase {
    base: String,
    base_oid: String,
}

async fn pick_local_or_remote(
    bridge: &HostBridge,
    repo: &str,
    branch_name: &str,
    remote: Option<&str>,
) -> std::result::Result<Option<ResolvedBase>, WorktreeOpError> {
    let local_ref = format!("refs/heads/{branch_name}");
    let remote_ref = remote.map(|r| format!("refs/remotes/{r}/{branch_name}"));
    let (local_oid, remote_oid) = tokio::join!(bridge.resolve_commit(repo, &local_ref), async {
        match remote_ref.as_deref() {
            Some(r) => bridge.resolve_commit(repo, r).await,
            None => Ok(None),
        }
    });
    let local_oid = local_oid?;
    let remote_oid = remote_oid?;

    if let (Some(l_oid), Some(r_oid), Some(rem)) = (&local_oid, &remote_oid, remote) {
        if l_oid == r_oid {
            return Ok(Some(ResolvedBase {
                base: branch_name.to_owned(),
                base_oid: l_oid.clone(),
            }));
        }
        if is_ancestor(bridge, repo, l_oid, r_oid)
            .await
            .unwrap_or(false)
        {
            return Ok(Some(ResolvedBase {
                base: format!("{rem}/{branch_name}"),
                base_oid: r_oid.clone(),
            }));
        }
        if is_ancestor(bridge, repo, r_oid, l_oid)
            .await
            .unwrap_or(false)
        {
            return Ok(Some(ResolvedBase {
                base: branch_name.to_owned(),
                base_oid: l_oid.clone(),
            }));
        }
        return Ok(Some(ResolvedBase {
            base: format!("{rem}/{branch_name}"),
            base_oid: r_oid.clone(),
        }));
    }
    if let (Some(r_oid), Some(rem)) = (remote_oid, remote) {
        return Ok(Some(ResolvedBase {
            base: format!("{rem}/{branch_name}"),
            base_oid: r_oid,
        }));
    }
    if let Some(l_oid) = local_oid {
        return Ok(Some(ResolvedBase {
            base: branch_name.to_owned(),
            base_oid: l_oid,
        }));
    }
    Ok(None)
}

async fn resolve_default_base(
    bridge: &HostBridge,
    repo: &str,
) -> std::result::Result<Option<ResolvedBase>, WorktreeOpError> {
    if !is_inside_work_tree(bridge, repo).await {
        return Ok(None);
    }
    let remote = primary_remote(bridge, repo).await;
    if let Some(ref rem) = remote {
        let sym_ref = format!("refs/remotes/{rem}/HEAD");
        if let Ok(sym) = bridge
            .git_default(repo, &["symbolic-ref", "--quiet", &sym_ref])
            .await
            && sym.ok()
        {
            let target = sym.stdout.trim();
            let prefix = format!("refs/remotes/{rem}/");
            if let Some(branch_name) = target.strip_prefix(&prefix)
                && !branch_name.is_empty()
                && let Some(found) =
                    pick_local_or_remote(bridge, repo, branch_name, Some(rem)).await?
            {
                return Ok(Some(found));
            }
        }
    }

    for candidate in ["main", "master"] {
        if let Some(found) =
            pick_local_or_remote(bridge, repo, candidate, remote.as_deref()).await?
        {
            return Ok(Some(found));
        }
    }

    if let Some(head_branch) = symbolic_ref_short(bridge, repo, "HEAD").await
        && let Some(branch_oid) = bridge
            .resolve_commit(repo, &format!("refs/heads/{head_branch}"))
            .await?
    {
        return Ok(Some(ResolvedBase {
            base: head_branch,
            base_oid: branch_oid,
        }));
    }

    if let Some(head_oid) = bridge.resolve_commit(repo, "HEAD").await? {
        return Ok(Some(ResolvedBase {
            base: "HEAD".to_owned(),
            base_oid: head_oid,
        }));
    }

    Ok(None)
}

async fn resolve_current_or_default_base(
    bridge: &HostBridge,
    repo: &str,
) -> std::result::Result<Option<ResolvedBase>, WorktreeOpError> {
    if !is_inside_work_tree(bridge, repo).await {
        return Ok(None);
    }
    if let Some(head_branch) = symbolic_ref_short(bridge, repo, "HEAD").await
        && let Some(branch_oid) = bridge
            .resolve_commit(repo, &format!("refs/heads/{head_branch}"))
            .await?
    {
        return Ok(Some(ResolvedBase {
            base: head_branch,
            base_oid: branch_oid,
        }));
    }
    resolve_default_base(bridge, repo).await
}

async fn resolve_explicit_base(
    bridge: &HostBridge,
    repo: &str,
    raw_base: &str,
) -> std::result::Result<Option<ResolvedBase>, WorktreeOpError> {
    check_base(raw_base)?;
    if raw_base == "HEAD" {
        if let Some(head_branch) = symbolic_ref_short(bridge, repo, "HEAD").await
            && let Some(branch_oid) = bridge
                .resolve_commit(repo, &format!("refs/heads/{head_branch}"))
                .await?
        {
            return Ok(Some(ResolvedBase {
                base: head_branch,
                base_oid: branch_oid,
            }));
        }
        return Ok(bridge
            .resolve_commit(repo, "HEAD")
            .await?
            .map(|oid| ResolvedBase {
                base: "HEAD".to_owned(),
                base_oid: oid,
            }));
    }
    if raw_base.starts_with("refs/") {
        return Ok(bridge
            .resolve_commit(repo, raw_base)
            .await?
            .map(|oid| ResolvedBase {
                base: raw_base.to_owned(),
                base_oid: oid,
            }));
    }
    if let Some(local_oid) = bridge
        .resolve_commit(repo, &format!("refs/heads/{raw_base}"))
        .await?
    {
        return Ok(Some(ResolvedBase {
            base: raw_base.to_owned(),
            base_oid: local_oid,
        }));
    }
    if let Some(remote_direct_oid) = bridge
        .resolve_commit(repo, &format!("refs/remotes/{raw_base}"))
        .await?
    {
        return Ok(Some(ResolvedBase {
            base: raw_base.to_owned(),
            base_oid: remote_direct_oid,
        }));
    }
    if let Some(remote) = primary_remote(bridge, repo).await {
        let prefixed = format!("{remote}/{raw_base}");
        if let Some(remote_oid) = bridge
            .resolve_commit(repo, &format!("refs/remotes/{prefixed}"))
            .await?
        {
            return Ok(Some(ResolvedBase {
                base: prefixed,
                base_oid: remote_oid,
            }));
        }
    }
    Ok(bridge
        .resolve_commit(repo, raw_base)
        .await?
        .map(|oid| ResolvedBase {
            base: raw_base.to_owned(),
            base_oid: oid,
        }))
}

#[derive(Debug, Clone)]
struct RepoBaseResolution {
    repo: String,
    base: String,
    base_oid: String,
    matched_preferred: bool,
}

async fn resolve_repo_base(
    bridge: &HostBridge,
    repo: &str,
    preferred: Option<&str>,
) -> std::result::Result<RepoBaseResolution, WorktreeOpError> {
    if let Some(pref) = preferred
        && let Some(matched) = resolve_explicit_base(bridge, repo, pref).await?
    {
        return Ok(RepoBaseResolution {
            repo: repo.to_owned(),
            base: matched.base,
            base_oid: matched.base_oid,
            matched_preferred: true,
        });
    }
    if let Some(resolved) = resolve_current_or_default_base(bridge, repo).await? {
        return Ok(RepoBaseResolution {
            repo: repo.to_owned(),
            base: resolved.base,
            base_oid: resolved.base_oid,
            matched_preferred: false,
        });
    }
    Err(WorktreeOpError::RepoUnborn {
        path: repo.to_owned(),
    })
}

// ---------------------------------------------------------------------------
// Explicit deep sub-repository probing
// ---------------------------------------------------------------------------

async fn enclosing_module_roots_for(bridge: &HostBridge, folder: &str) -> Vec<String> {
    let Ok(rev) = bridge
        .git_default(
            folder,
            &["rev-parse", "--absolute-git-dir", "--git-common-dir"],
        )
        .await
    else {
        return Vec::new();
    };
    if !rev.ok() {
        return Vec::new();
    }
    let is_windows = bridge.is_windows();
    let lines: Vec<&str> = rev
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    for raw in lines.into_iter().take(2) {
        let candidate = join_path(
            &resolve_git_path(folder, raw, is_windows),
            "modules",
            is_windows,
        );
        if !bridge.is_directory(&candidate).await {
            continue;
        }
        let Ok(resolved) = bridge.canonical(&candidate).await else {
            continue;
        };
        if seen.insert(path_key(&resolved, is_windows)) {
            roots.push(resolved);
        }
    }
    roots
}

async fn is_valid_explicit_project_repo(
    bridge: &HostBridge,
    resolved: &str,
    canonical_owner_root: &str,
    enclosing_roots_cell: &OnceCell<Vec<String>>,
) -> bool {
    let is_windows = bridge.is_windows();
    if !bridge.is_directory(resolved).await {
        return false;
    }
    let dot_git = join_path(resolved, ".git", is_windows);
    if !bridge.path_exists(&dot_git).await.unwrap_or(false) {
        return false;
    }
    let Ok(rev) = bridge
        .git_default(
            resolved,
            &[
                "rev-parse",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
            ],
        )
        .await
    else {
        return false;
    };
    if !rev.ok() {
        return false;
    }
    let lines: Vec<&str> = rev
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 3 {
        return false;
    }
    let enclosing_module_roots = enclosing_roots_cell
        .get_or_init(|| enclosing_module_roots_for(bridge, canonical_owner_root))
        .await
        .clone();

    let input = ProbeExplicitRepoInput {
        resolved: resolved.to_owned(),
        canonical_owner_root: canonical_owner_root.to_owned(),
        raw_top_level: lines[0].to_owned(),
        raw_git_dir: lines[1].to_owned(),
        raw_common_dir: lines[2].to_owned(),
        enclosing_module_roots,
        platform: bridge.platform.as_str().to_owned(),
    };
    tokio::task::spawn_blocking(move || verify::probe_explicit_repo(&input, is_windows))
        .await
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Per-instance merge-check LRU cache & per-repository turn helpers
// ---------------------------------------------------------------------------

type MergeCacheKey = (&'static str, String, String, String);
type MergeCacheValue = watch::Receiver<Option<Option<bool>>>;

struct MergeCheckCache {
    inner: Mutex<MergeCheckCacheInner>,
}

struct MergeCheckCacheInner {
    entries: HashMap<MergeCacheKey, MergeCacheValue>,
    order: VecDeque<MergeCacheKey>,
}

impl MergeCheckCache {
    fn new() -> Self {
        Self {
            inner: Mutex::new(MergeCheckCacheInner {
                entries: HashMap::new(),
                order: VecDeque::new(),
            }),
        }
    }

    fn touch(order: &mut VecDeque<MergeCacheKey>, key: &MergeCacheKey) {
        if let Some(pos) = order.iter().position(|k| k == key) {
            order.remove(pos);
        }
        order.push_back(key.clone());
    }

    fn begin(
        &self,
        key: MergeCacheKey,
    ) -> (Option<watch::Sender<Option<Option<bool>>>>, MergeCacheValue) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.entries.get(&key).cloned() {
            Self::touch(&mut guard.order, &key);
            return (None, existing);
        }
        let (tx, rx) = watch::channel(None);
        guard.entries.insert(key.clone(), rx.clone());
        guard.order.push_back(key);
        while guard.entries.len() > MERGE_CHECK_CACHE_SIZE {
            if let Some(oldest) = guard.order.pop_front() {
                guard.entries.remove(&oldest);
            } else {
                break;
            }
        }
        (Some(tx), rx)
    }

    fn evict_if_same(&self, key: &MergeCacheKey, tx: &watch::Sender<Option<Option<bool>>>) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .entries
            .get(key)
            .is_some_and(|rx| rx.same_channel(&tx.subscribe()))
        {
            guard.entries.remove(key);
            if let Some(pos) = guard.order.iter().position(|k| k == key) {
                guard.order.remove(pos);
            }
        }
    }
}

struct MergeCacheRegistry {
    by_id: HashMap<String, Arc<MergeCheckCache>>,
    order: VecDeque<String>,
}

static MERGE_CACHES: LazyLock<Mutex<MergeCacheRegistry>> = LazyLock::new(|| {
    Mutex::new(MergeCacheRegistry {
        by_id: HashMap::new(),
        order: VecDeque::new(),
    })
});

fn get_merge_cache(id: &str) -> Arc<MergeCheckCache> {
    let mut guard = MERGE_CACHES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.by_id.get(id).cloned() {
        if let Some(pos) = guard.order.iter().position(|k| k == id) {
            guard.order.remove(pos);
        }
        guard.order.push_back(id.to_owned());
        return existing;
    }
    let cache = Arc::new(MergeCheckCache::new());
    guard.by_id.insert(id.to_owned(), Arc::clone(&cache));
    guard.order.push_back(id.to_owned());
    while guard.by_id.len() > MERGE_CACHE_INSTANCES_MAX {
        if let Some(oldest) = guard.order.pop_front() {
            guard.by_id.remove(&oldest);
        } else {
            break;
        }
    }
    cache
}

struct MergeLeaderGuard<'a> {
    cache: &'a MergeCheckCache,
    key: MergeCacheKey,
    tx: Option<watch::Sender<Option<Option<bool>>>>,
}

impl Drop for MergeLeaderGuard<'_> {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            self.cache.evict_if_same(&self.key, &tx);
            tx.send_replace(Some(None));
        }
    }
}

async fn remembered_merge_check<F, Fut>(
    bridge: &HostBridge,
    cache: Option<&Arc<MergeCheckCache>>,
    name: &'static str,
    cwd: &str,
    target: &str,
    head: &str,
    compute: F,
) -> std::result::Result<bool, WorktreeOpError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<Option<bool>, WorktreeOpError>>,
{
    let Some(cache) = cache else {
        return Ok(compute().await?.unwrap_or(false));
    };
    let key = (name, cwd.to_owned(), target.to_owned(), head.to_owned());
    let (leader_tx, mut rx) = cache.begin(key.clone());
    if let Some(tx) = leader_tx {
        let mut guard = MergeLeaderGuard {
            cache,
            key: key.clone(),
            tx: Some(tx),
        };
        let computed = compute().await;
        match computed {
            Ok(Some(answer)) => {
                if let Some(tx) = guard.tx.take() {
                    tx.send_replace(Some(Some(answer)));
                }
                return Ok(answer);
            }
            Ok(None) => {
                // Drop guard evicts and wakes any waiters with `None`.
                drop(guard);
                return Ok(false);
            }
            Err(err) => {
                drop(guard);
                return Err(err);
            }
        }
    }

    let mut cancel_rx = bridge.cancel_receiver();
    let result = tokio::select! {
        biased;
        _ = cancel_rx.wait_for(|v| *v) => return Err(WorktreeOpError::Cancelled),
        waited = rx.wait_for(Option::is_some) => waited.ok().and_then(|v| *v).flatten(),
    };
    Ok(result.unwrap_or(false))
}

async fn in_turn_for_repos(
    bridge: &HostBridge,
    repos: &[String],
) -> std::result::Result<TurnGuard, WorktreeOpError> {
    let mut keys = Vec::with_capacity(repos.len());
    for repo in repos {
        keys.push(bridge.turn_key(repo).await?);
    }
    acquire_turn(keys, bridge.cancel_receiver()).await
}

static FALLBACK_SUFFIX_SEQ: AtomicU64 = AtomicU64::new(1);

fn branch_candidates(wanted: &str, random_suffixes: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(MAX_SUFFIX + RANDOM_SUFFIXES);
    out.push(wanted.to_owned());
    for n in 2..=MAX_SUFFIX {
        out.push(name_with_suffix(wanted, &n.to_string()));
    }
    for i in 0..RANDOM_SUFFIXES {
        let raw = random_suffixes
            .get(i)
            .map(String::as_str)
            .filter(|s| !s.is_empty());
        let suffix = match raw {
            Some(s) => s.chars().take(6).collect::<String>(),
            None => {
                let seq = FALLBACK_SUFFIX_SEQ.fetch_add(1, Ordering::Relaxed);
                let hash = sha256_hex_prefix8(&format!("{wanted}:{seq}:{i}"));
                hash.chars().take(6).collect::<String>()
            }
        };
        out.push(name_with_suffix(wanted, &suffix));
    }
    out
}

async fn claim_folder(folder: &str) -> std::result::Result<bool, WorktreeOpError> {
    match tokio::fs::create_dir(folder).await {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(WorktreeOpError::errno_from_io(
            &err,
            "Could not create worktree directory",
        )),
    }
}

async fn met_unreadable_record(
    bridge: &HostBridge,
    repo: &str,
    target_path: &str,
    result: &GitExecResult,
) -> bool {
    if result.failure.is_some() {
        return false;
    }
    let Some(id) = extract_unreadable_worktree_id(&result.stderr) else {
        return false;
    };
    let Ok(Some(common_dir)) = bridge.common_git_dir(repo).await else {
        return false;
    };
    let is_windows = bridge.is_windows();
    let record_dir = join_path(
        &join_path(&common_dir, "worktrees", is_windows),
        &id,
        is_windows,
    );
    let gitdir_file = join_path(&record_dir, "gitdir", is_windows);
    let pointer = tokio::fs::read_to_string(&gitdir_file)
        .await
        .unwrap_or_default();
    let trimmed = pointer.trim();
    if trimmed.is_empty() {
        return true;
    }
    let resolved = resolve_git_path(&record_dir, trimmed, is_windows);
    let folder = dirname_for_platform(&resolved, is_windows);
    let (canon_folder, canon_target) = tokio::join!(
        bridge.canonical_or_resolved(&folder),
        bridge.canonical_or_resolved(target_path),
    );
    !bridge.same_path(&canon_folder, &canon_target)
}

async fn clear_failed_add(
    bridge: &HostBridge,
    target: &RollbackWorktreeTarget,
    branch: &str,
) -> bool {
    let Ok(listed) = bridge.list_worktrees(&target.repo).await else {
        return false;
    };
    let canonical_target = bridge.canonical_or_resolved(&target.path).await;
    if listed
        .iter()
        .any(|entry| bridge.same_path(&entry.path, &canonical_target))
    {
        return false;
    }
    let target_owned = target.path.clone();
    let empty_or_missing =
        tokio::task::spawn_blocking(move || match std::fs::read_dir(&target_owned) {
            Ok(mut iter) => iter.next().is_none(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => false,
        })
        .await
        .unwrap_or(false);
    if !empty_or_missing {
        return false;
    }

    let Ok(head) = bridge.branch_head(&target.repo, branch).await else {
        return false;
    };
    let Some(head_oid) = head else {
        return true;
    };
    let folded_branch = fold_ref(branch, bridge.platform);
    if head_oid != target.base_oid
        || target.branch_existed_before
        || listed.iter().any(|entry| {
            entry
                .branch
                .as_deref()
                .is_some_and(|b| fold_ref(b, bridge.platform) == folded_branch)
        })
    {
        return false;
    }

    let ref_name = format!("refs/heads/{branch}");
    let Ok(log) = bridge
        .git_default(
            &target.repo,
            &["log", "-g", "--format=%gs", &ref_name, "--"],
        )
        .await
    else {
        return false;
    };
    if !log.ok() || log.stdout.trim() != format!("branch: Created from {}", target.base_oid) {
        return false;
    }
    bridge
        .git_default(
            &target.repo,
            &["update-ref", "-d", &ref_name, &target.base_oid],
        )
        .await
        .is_ok_and(|res| res.ok())
}

async fn run_worktree_add(
    bridge: &HostBridge,
    repo: &str,
    target_path: &str,
    args: &[String],
    created: Option<(&RollbackWorktreeTarget, &str)>,
) -> std::result::Result<GitExecResult, WorktreeOpError> {
    let mut full_args: Vec<String> = bridge
        .long_paths()
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    full_args.extend(args.iter().cloned());

    let mut result = bridge
        .git(repo, &full_args, WORKTREE_ADD_TIMEOUT_MS)
        .await?;
    for &delay in &bridge.add_retry_delays_ms {
        if result.ok() || !met_unreadable_record(bridge, repo, target_path, &result).await {
            return Ok(result);
        }
        bridge.sleep_cancellable(delay).await?;
        let cleared = match created {
            None => true,
            Some((target, branch)) => clear_failed_add(bridge, target, branch).await,
        };
        if cleared {
            result = bridge
                .git(repo, &full_args, WORKTREE_ADD_TIMEOUT_MS)
                .await?;
        }
    }
    if !result.ok()
        && let Some((target, branch)) = created
        && met_unreadable_record(bridge, repo, target_path, &result).await
    {
        let _ = clear_failed_add(bridge, target, branch).await;
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// create (single-repo + multi-repo task folder)
// ---------------------------------------------------------------------------

struct CreateParams {
    project_path: String,
    project_root: Option<String>,
    root: Option<String>,
    base: Option<String>,
    wanted_branch: String,
    random_suffixes: Vec<String>,
    repositories: Option<Vec<String>>,
    project_repositories: Option<Vec<String>>,
    ignore_repositories: Option<Vec<String>>,
    default_repositories: Option<DefaultRepositoriesSetting>,
}

fn check_checkout(
    result: std::result::Result<crate::worktrees::git_exec::GitExecResult, WorktreeOpError>,
) -> std::result::Result<(), WorktreeOpError> {
    let result = result?;
    if result.ok() {
        Ok(())
    } else {
        Err(WorktreeOpError::git_error("git worktree add", result))
    }
}

async fn create_worktree(
    bridge: &HostBridge,
    params: CreateParams,
) -> std::result::Result<WorktreeRecordData, WorktreeOpError> {
    if let Some(ref base) = params.base {
        check_base(base)?;
    }
    check_branch(&params.wanted_branch)?;

    if params.project_repositories.is_none() && params.repositories.is_none() {
        return create_single(bridge, &params).await;
    }

    let is_windows = bridge.is_windows();
    let raw_owner_root = params
        .project_root
        .as_deref()
        .unwrap_or(&params.project_path);
    let canonical_owner_root = bridge.canonical(raw_owner_root).await.ok();
    let owner_root = canonical_owner_root
        .clone()
        .unwrap_or_else(|| resolve_path(raw_owner_root, "", is_windows));

    let mut canonical_project_repos = Vec::new();
    let mut seen_project = HashSet::new();
    for repo in params.project_repositories.as_deref().unwrap_or(&[]) {
        let candidate = if is_absolute_for_platform(repo, is_windows) {
            repo.clone()
        } else {
            resolve_path(&owner_root, repo, is_windows)
        };
        let resolved = bridge.canonical(&candidate).await.unwrap_or(candidate);
        if seen_project.insert(path_key(&resolved, is_windows)) {
            canonical_project_repos.push(resolved);
        }
    }

    let mut ignored_repo_keys = HashSet::new();
    for raw in params.ignore_repositories.as_deref().unwrap_or(&[]) {
        if let Some(normalized) = normalize_relative_repo_path(raw) {
            ignored_repo_keys.insert(if is_windows {
                normalized.to_lowercase()
            } else {
                normalized
            });
        }
    }

    let mut requested_canonical: Option<Vec<String>> = None;
    if let Some(ref req_repos) = params.repositories {
        if req_repos.is_empty() {
            return Err(WorktreeOpError::NoValidRepos);
        }
        let discovered_project_repos = canonical_project_repos.clone();
        let enclosing_roots_cell = OnceCell::new();
        let mut resolved_requested = Vec::new();
        let mut seen_requested = HashSet::new();
        let mut admitted_explicit = Vec::new();

        for raw in req_repos {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.contains('\0') {
                return Err(WorktreeOpError::RepoNotInProject { path: raw.clone() });
            }
            let (canonical_input, normalized_input) =
                if is_absolute_for_platform(trimmed, is_windows) {
                    let canon = bridge.canonical(trimmed).await.ok();
                    let norm = canon.clone().unwrap_or_else(|| trimmed.to_owned());
                    (canon, norm)
                } else if is_node_absolute(trimmed, is_windows) {
                    (None, trimmed.to_owned())
                } else {
                    let joined = resolve_path(&owner_root, trimmed, is_windows);
                    let canon = bridge.canonical(&joined).await.ok();
                    let norm = canon.clone().unwrap_or_else(|| trimmed.to_owned());
                    (canon, norm)
                };

            let matched = resolve_requested_repositories(
                &discovered_project_repos,
                &[normalized_input],
                &owner_root,
                is_windows,
            );
            let mut resolved_repo: Option<String> = None;
            match matched {
                ResolveRequestedResult::Ok(mut list) => {
                    resolved_repo = list.pop();
                }
                ResolveRequestedResult::Ambiguous { input, candidates } => {
                    return Err(WorktreeOpError::AmbiguousRepo { input, candidates });
                }
                ResolveRequestedResult::Invalid(_) => {
                    if let (Some(canon_owner), Some(canon_in)) =
                        (canonical_owner_root.as_deref(), canonical_input.as_deref())
                    {
                        let inside_owner = is_inside(canon_in, canon_owner, is_windows);
                        let is_owner_self = params.project_repositories.is_none()
                            && bridge.same_path(canon_in, canon_owner);
                        if inside_owner || is_owner_self {
                            let mut allowed = true;
                            if inside_owner {
                                let rel = normalize_relative_repo_path(&relative_path(
                                    canon_owner,
                                    canon_in,
                                    is_windows,
                                ));
                                let rel_key = rel.as_ref().map(|r| {
                                    if is_windows {
                                        r.to_lowercase()
                                    } else {
                                        r.clone()
                                    }
                                });
                                if rel.is_none()
                                    || rel.as_ref().is_some_and(|r| {
                                        r.split('/').any(|s| s.eq_ignore_ascii_case(".git"))
                                    })
                                    || rel_key
                                        .as_ref()
                                        .is_some_and(|k| ignored_repo_keys.contains(k))
                                {
                                    allowed = false;
                                }
                            }
                            if allowed
                                && is_valid_explicit_project_repo(
                                    bridge,
                                    canon_in,
                                    canon_owner,
                                    &enclosing_roots_cell,
                                )
                                .await
                            {
                                resolved_repo = Some(canon_in.to_owned());
                                admitted_explicit.push(canon_in.to_owned());
                            }
                        }
                    }
                }
                ResolveRequestedResult::Empty => {}
            }

            let Some(repo) = resolved_repo else {
                return Err(WorktreeOpError::RepoNotInProject { path: raw.clone() });
            };
            if seen_requested.insert(path_key(&repo, is_windows)) {
                resolved_requested.push(repo);
            }
        }

        for repo in admitted_explicit {
            if seen_project.insert(path_key(&repo, is_windows)) {
                canonical_project_repos.push(repo);
            }
        }
        requested_canonical = Some(resolved_requested);
    }

    let probe_targets = requested_canonical
        .clone()
        .unwrap_or_else(|| canonical_project_repos.clone());
    let bridge_clone = bridge.clone();
    let probed = map_limit(probe_targets, TASK_FOLDER_CONCURRENCY, move |repo| {
        let b = bridge_clone.clone();
        async move {
            let valid = resolve_current_or_default_base(&b, &repo)
                .await
                .ok()
                .flatten()
                .is_some();
            Ok(valid.then_some(repo))
        }
    })
    .await?;
    let valid_repos: Vec<String> = probed.into_iter().flatten().collect();

    // Preserve the exact single-repository flow when the project has a single root repository.
    if canonical_project_repos.len() == 1
        && valid_repos.len() == 1
        && bridge.same_path(&owner_root, &valid_repos[0])
        && (bridge.same_path(&params.project_path, &valid_repos[0])
            || is_inside(&params.project_path, &valid_repos[0], is_windows))
        && requested_canonical
            .as_ref()
            .is_none_or(|req| req.len() == 1 && bridge.same_path(&req[0], &valid_repos[0]))
    {
        return create_single(bridge, &params).await;
    }

    create_task_folder(
        bridge,
        &params,
        &owner_root,
        &canonical_project_repos,
        &valid_repos,
        requested_canonical.as_deref(),
    )
    .await
}

async fn create_single(
    bridge: &HostBridge,
    params: &CreateParams,
) -> std::result::Result<WorktreeRecordData, WorktreeOpError> {
    let is_windows = bridge.is_windows();
    let project = &params.project_path;
    // Acquire the repository turn up front so back-to-back calls on the same repository execute
    // in arrival order without racing on setup queries before entering the queue.
    let _turn = in_turn_for_repos(bridge, std::slice::from_ref(project)).await?;

    let (canonical_project, canonical_repo_root, is_subdir) =
        bridge.resolve_repo_root(project).await;
    let repo_root = if is_subdir {
        canonical_repo_root.as_str()
    } else {
        project.as_str()
    };

    let resolved_base = match params.base.as_deref() {
        None => resolve_current_or_default_base(bridge, repo_root)
            .await?
            .ok_or_else(|| WorktreeOpError::RepoUnborn {
                path: project.clone(),
            })?,
        Some(raw_base) => resolve_explicit_base(bridge, repo_root, raw_base)
            .await?
            .ok_or_else(|| WorktreeOpError::BaseNotFound {
                base: raw_base.to_owned(),
            })?,
    };

    let wanted = &params.wanted_branch;
    let root = ensure_root_for(bridge, repo_root, params.root.as_deref()).await?;
    let taken = taken_names(bridge, repo_root).await?;
    let registered = bridge.registered_folders(repo_root).await;
    let mut lost = 0usize;

    for branch in branch_candidates(wanted, &params.random_suffixes) {
        check_branch(&branch)?;
        if taken.is_taken_git(&branch, bridge.platform)
            || bridge.taken_by_pull_request(&branch).await?
        {
            continue;
        }
        let folder = join_path(&root, &folder_name_for(&branch, is_windows), is_windows);
        if !inside_root(&root, &folder, is_windows) {
            return Err(WorktreeOpError::OutsideRoot);
        }
        if registered
            .iter()
            .any(|entry| bridge.same_path(entry, &folder))
        {
            continue;
        }
        if !claim_folder(&folder).await? {
            continue;
        }
        let pre_add = capture_worktree_pre_add_state(bridge, repo_root, &branch, &folder).await;
        let mut attempt = RollbackWorktreeTarget::from_pre_add(
            repo_root.to_owned(),
            folder.clone(),
            resolved_base.base_oid.clone(),
            pre_add,
            false,
        );
        attempt.dir_existed_before = false;
        let add_args = vec![
            "worktree".to_owned(),
            "add".to_owned(),
            "-b".to_owned(),
            branch.clone(),
            "--".to_owned(),
            folder.clone(),
            resolved_base.base_oid.clone(),
        ];

        let result = run_worktree_add(
            bridge,
            repo_root,
            &folder,
            &add_args,
            Some((&attempt, &branch)),
        )
        .await;
        match result {
            Ok(res) if res.ok() => {}
            Ok(res) => {
                rollback_attempted_worktree(bridge, &attempt, &branch, Some(&root)).await;
                let _ = tokio::fs::remove_dir(&folder).await;
                if is_branch_made_meanwhile(&res.stderr) && lost < MAX_LOST_NAMES {
                    lost += 1;
                    continue;
                }
                return Err(WorktreeOpError::git_error("git worktree add", res));
            }
            Err(err) => {
                rollback_attempted_worktree(bridge, &attempt, &branch, Some(&root)).await;
                let _ = tokio::fs::remove_dir(&folder).await;
                return Err(err);
            }
        }
        attempt.worktree_add_succeeded = true;

        let finalize: std::result::Result<WorktreeRecordData, WorktreeOpError> = async {
            bridge.check_cancelled()?;
            let canonical_folder = bridge.canonical(&folder).await?;
            attempt.path = canonical_folder.clone();
            match bridge.verify_dot_git(&canonical_folder).await {
                VerifyDotGitOutput::Ok { .. } => {}
                VerifyDotGitOutput::Err { reason, .. } => {
                    return Err(WorktreeOpError::RawGitError { message: reason });
                }
            }
            if is_subdir {
                let rel = relative_path(&canonical_repo_root, &canonical_project, is_windows);
                let mapped_cwd = resolve_path(&canonical_folder, &rel, is_windows);
                bridge.mkdir_all(&mapped_cwd).await?;
                let canonical_cwd = bridge.canonical(&mapped_cwd).await.unwrap_or(mapped_cwd);
                return Ok(WorktreeRecordData {
                    path: canonical_folder,
                    cwd: Some(canonical_cwd),
                    branch: branch.clone(),
                    base: resolved_base.base.clone(),
                    base_oid: resolved_base.base_oid.clone(),
                    repositories: None,
                    agent_copies: Vec::new(),
                });
            }
            Ok(WorktreeRecordData {
                path: canonical_folder,
                cwd: None,
                branch: branch.clone(),
                base: resolved_base.base.clone(),
                base_oid: resolved_base.base_oid.clone(),
                repositories: None,
                agent_copies: Vec::new(),
            })
        }
        .await;

        match finalize {
            Ok(record) => return Ok(record),
            Err(err) => {
                rollback_attempted_worktree(bridge, &attempt, &branch, Some(&root)).await;
                return Err(err);
            }
        }
    }

    Err(WorktreeOpError::NamesTaken {
        first: wanted.clone(),
        last: format!("{wanted}-{MAX_SUFFIX}"),
    })
}

async fn create_task_folder(
    bridge: &HostBridge,
    params: &CreateParams,
    owner_root: &str,
    all_project_repos: &[String],
    valid_repos: &[String],
    requested_canonical: Option<&[String]>,
) -> std::result::Result<WorktreeRecordData, WorktreeOpError> {
    let is_windows = bridge.is_windows();
    let selected = match select_worktree_repositories(
        valid_repos,
        requested_canonical,
        params.default_repositories.as_ref(),
        is_windows,
        WORKTREE_DEFAULT_REPO_LIMIT,
    ) {
        SelectRepositoriesResult::Ok(list) => list,
        SelectRepositoriesResult::TooMany => {
            return Err(WorktreeOpError::TooManyRepos {
                available: valid_repos.to_vec(),
                project_root: owner_root.to_owned(),
            });
        }
        SelectRepositoriesResult::Invalid(invalid_path) => {
            let is_known_unborn = all_project_repos
                .iter()
                .any(|repo| bridge.same_path(repo, &invalid_path));
            return Err(if is_known_unborn {
                WorktreeOpError::RepoUnborn { path: invalid_path }
            } else {
                WorktreeOpError::RepoNotInProject { path: invalid_path }
            });
        }
        SelectRepositoriesResult::Empty => return Err(WorktreeOpError::NoValidRepos),
    };

    let explicit_base = params.base.clone();
    if let Some(ref b) = explicit_base {
        check_base(b)?;
    }

    let b_clone = bridge.clone();
    let pref_clone = explicit_base.clone();
    let resolved_bases = map_limit(selected.clone(), TASK_FOLDER_CONCURRENCY, move |repo| {
        let b = b_clone.clone();
        let pref = pref_clone.clone();
        async move { resolve_repo_base(&b, &repo, pref.as_deref()).await }
    })
    .await?;

    if let Some(ref raw_base) = params.base
        && !resolved_bases.iter().any(|entry| entry.matched_preferred)
    {
        return Err(WorktreeOpError::BaseNotFound {
            base: raw_base.clone(),
        });
    }
    let base_by_key = Arc::new(
        resolved_bases
            .into_iter()
            .map(|entry| (path_key(&entry.repo, is_windows), entry))
            .collect::<HashMap<String, RepoBaseResolution>>(),
    );

    let wanted = &params.wanted_branch;
    let root = ensure_root_for(bridge, owner_root, params.root.as_deref()).await?;
    let project_name = folder_name(owner_root, is_windows);

    for lost in 0..=MAX_LOST_NAMES {
        let b_clone = bridge.clone();
        let taken_list = map_limit(selected.clone(), TASK_FOLDER_CONCURRENCY, move |repo| {
            let b = b_clone.clone();
            async move { taken_names(&b, &repo).await }
        })
        .await?;
        let b_clone = bridge.clone();
        let registered: Vec<String> =
            map_limit(selected.clone(), TASK_FOLDER_CONCURRENCY, move |repo| {
                let b = b_clone.clone();
                async move { Ok(b.registered_folders(&repo).await) }
            })
            .await?
            .into_iter()
            .flatten()
            .collect();

        let mut chosen: Option<(String, String)> = None;
        for branch in branch_candidates(wanted, &params.random_suffixes) {
            check_branch(&branch)?;
            let git_taken = taken_list
                .iter()
                .any(|t| t.is_taken_git(&branch, bridge.platform));
            if git_taken || bridge.taken_by_pull_request(&branch).await? {
                continue;
            }
            let candidate = join_path(
                &root,
                &task_folder_name_for(&project_name, &branch, is_windows),
                is_windows,
            );
            if !inside_root(&root, &candidate, is_windows) {
                return Err(WorktreeOpError::OutsideRoot);
            }
            if registered.iter().any(|entry| {
                bridge.same_path(entry, &candidate) || is_inside(entry, &candidate, is_windows)
            }) {
                continue;
            }
            bridge.check_cancelled()?;
            if !claim_folder(&candidate).await? {
                continue;
            }
            chosen = Some((branch, candidate));
            break;
        }

        let Some((chosen_branch, container)) = chosen else {
            return Err(WorktreeOpError::NamesTaken {
                first: wanted.clone(),
                last: format!("{wanted}-{MAX_SUFFIX}"),
            });
        };

        let canonical_container = bridge.canonical(&container).await?;
        let layout = compute_task_folder_layout(
            &canonical_container,
            owner_root,
            &params.project_path,
            &selected,
            bridge.platform,
        )
        .map_err(|message| WorktreeOpError::RawGitError { message })?;

        let all_layout_paths = Arc::new(
            layout
                .repositories
                .iter()
                .map(|entry| entry.path.clone())
                .collect::<Vec<String>>(),
        );
        let layers = group_by_nesting_layers(
            &layout.repositories,
            |entry| entry.path.as_str(),
            is_windows,
        );

        let created: Arc<Mutex<Vec<WorktreeRepositoryRecordData>>> =
            Arc::new(Mutex::new(Vec::new()));
        let attempted: Arc<Mutex<Vec<RollbackWorktreeTarget>>> = Arc::new(Mutex::new(Vec::new()));
        let first_error: Arc<Mutex<Option<WorktreeOpError>>> = Arc::new(Mutex::new(None));
        let made_meanwhile = Arc::new(AtomicBool::new(false));

        for layer in layers {
            if first_error.lock().ok().is_some_and(|g| g.is_some()) {
                break;
            }
            let semaphore = Arc::new(Semaphore::new(TASK_FOLDER_CONCURRENCY));
            let mut set = JoinSet::new();

            for entry in layer {
                let sem = Arc::clone(&semaphore);
                let b = bridge.clone();
                let chosen_branch = chosen_branch.clone();
                let base_map = Arc::clone(&base_by_key);
                let all_paths = Arc::clone(&all_layout_paths);
                let created_ref = Arc::clone(&created);
                let attempted_ref = Arc::clone(&attempted);
                let err_ref = Arc::clone(&first_error);
                let made_meanwhile_ref = Arc::clone(&made_meanwhile);

                set.spawn(async move {
                    let Ok(_permit) = sem.acquire_owned().await else {
                        return;
                    };
                    if err_ref.lock().ok().is_some_and(|g| g.is_some()) {
                        return;
                    }
                    let run_entry: std::result::Result<(), WorktreeOpError> = async {
                        let info = base_map
                            .get(&path_key(&entry.repo, is_windows))
                            .ok_or_else(|| WorktreeOpError::RawGitError {
                                message: "Missing resolved base for repository".to_owned(),
                            })?;
                        let parent_dir = dirname_for_platform(&entry.path, is_windows);
                        if !parent_dir.is_empty() {
                            b.mkdir_all(&parent_dir).await?;
                        }
                        let _turn =
                            in_turn_for_repos(&b, std::slice::from_ref(&entry.repo)).await?;
                        if err_ref.lock().ok().is_some_and(|g| g.is_some()) {
                            return Ok(());
                        }
                        let pre_add = capture_worktree_pre_add_state(
                            &b,
                            &entry.repo,
                            &chosen_branch,
                            &entry.path,
                        )
                        .await;
                        if err_ref.lock().ok().is_some_and(|g| g.is_some()) {
                            return Ok(());
                        }
                        let attempt_target = RollbackWorktreeTarget::from_pre_add(
                            entry.repo.clone(),
                            entry.path.clone(),
                            info.base_oid.clone(),
                            pre_add,
                            false,
                        );
                        let attempt_idx = {
                            let mut guard = attempted_ref
                                .lock()
                                .map_err(|_| WorktreeOpError::Cancelled)?;
                            let idx = guard.len();
                            guard.push(attempt_target.clone());
                            idx
                        };

                        let path_refs: Vec<&str> = all_paths.iter().map(String::as_str).collect();
                        let mut add_args: Vec<String> = Vec::new();
                        if has_nested_child(&entry.path, &path_refs, is_windows) {
                            add_args.push("-c".to_owned());
                            add_args.push("submodule.recurse=false".to_owned());
                        }
                        add_args.extend([
                            "worktree".to_owned(),
                            "add".to_owned(),
                            "-b".to_owned(),
                            chosen_branch.clone(),
                            "--".to_owned(),
                            entry.path.clone(),
                            info.base_oid.clone(),
                        ]);

                        let res = run_worktree_add(
                            &b,
                            &entry.repo,
                            &entry.path,
                            &add_args,
                            Some((&attempt_target, &chosen_branch)),
                        )
                        .await?;
                        if !res.ok() {
                            if is_branch_made_meanwhile(&res.stderr) {
                                made_meanwhile_ref.store(true, Ordering::SeqCst);
                            }
                            return Err(WorktreeOpError::git_error("git worktree add", res));
                        }
                        if let Ok(mut guard) = attempted_ref.lock()
                            && let Some(slot) = guard.get_mut(attempt_idx)
                        {
                            slot.worktree_add_succeeded = true;
                        }
                        let canonical_entry_path = b.canonical(&entry.path).await?;
                        if let Ok(mut guard) = attempted_ref.lock()
                            && let Some(slot) = guard.get_mut(attempt_idx)
                        {
                            slot.path = canonical_entry_path.clone();
                        }
                        match b.verify_dot_git(&canonical_entry_path).await {
                            VerifyDotGitOutput::Ok { .. } => {}
                            VerifyDotGitOutput::Err { reason, .. } => {
                                return Err(WorktreeOpError::RawGitError { message: reason });
                            }
                        }
                        if let Ok(mut guard) = created_ref.lock() {
                            guard.push(WorktreeRepositoryRecordData {
                                repo: entry.repo.clone(),
                                path: canonical_entry_path,
                                base: info.base.clone(),
                                base_oid: info.base_oid.clone(),
                            });
                        }
                        Ok(())
                    }
                    .await;

                    if let Err(err) = run_entry
                        && let Ok(mut guard) = err_ref.lock()
                        && guard.is_none()
                    {
                        *guard = Some(err);
                    }
                });
            }
            while let Some(joined) = set.join_next().await {
                if joined.is_err()
                    && let Ok(mut first) = first_error.lock()
                    && first.is_none()
                {
                    *first = Some(WorktreeOpError::RawGitError {
                        message: "Worktree checkout task failed".to_owned(),
                    });
                }
            }
        }

        let finalize: std::result::Result<WorktreeRecordData, WorktreeOpError> = async {
            if let Some(err) = first_error.lock().ok().and_then(|mut g| g.take()) {
                return Err(err);
            }

            bridge.check_cancelled()?;
            let created_list = created
                .lock()
                .map_err(|_| WorktreeOpError::Cancelled)?
                .clone();
            let created_by_key: HashMap<String, WorktreeRepositoryRecordData> = created_list
                .into_iter()
                .map(|item| (path_key(&item.repo, is_windows), item))
                .collect();
            let mut ordered_repos = Vec::with_capacity(selected.len());
            for repo in &selected {
                let item = created_by_key
                    .get(&path_key(repo, is_windows))
                    .cloned()
                    .ok_or_else(|| WorktreeOpError::RawGitError {
                        message: "Missing created repository record".to_owned(),
                    })?;
                ordered_repos.push(item);
            }

            let owner_is_repo = all_project_repos.iter().any(|repo| {
                bridge.same_path(owner_root, repo) || is_inside(owner_root, repo, is_windows)
            });
            let mut agent_copies = Vec::new();
            if !owner_is_repo {
                let share_req = SharePlainEntriesInput {
                    source_dir: owner_root.to_owned(),
                    target_dir: layout.project_root.clone(),
                    repository_roots: all_project_repos.to_vec(),
                    platform: bridge.platform.as_str().to_owned(),
                    share_mode: None,
                    agent_dir_copy_limits: None,
                };
                let share_out = tokio::task::spawn_blocking(move || {
                    task_folder::share_plain_entries(&share_req, is_windows)
                })
                .await
                .map_err(|_| WorktreeOpError::RawGitError {
                    message: "Plain entry sharing worker failed".to_owned(),
                })?
                .map_err(|message| WorktreeOpError::RawGitError { message })?;
                bridge.push_warnings(share_out.warnings);
                agent_copies = share_out.agent_copies;
            }

            bridge.mkdir_all(&layout.cwd).await?;
            let canonical_cwd = bridge.canonical(&layout.cwd).await?;

            let primary = ordered_repos
                .iter()
                .find(|item| {
                    bridge.same_path(&params.project_path, &item.repo)
                        || is_inside(&params.project_path, &item.repo, is_windows)
                })
                .or_else(|| {
                    explicit_base.as_ref().and_then(|_| {
                        ordered_repos.iter().find(|item| {
                            base_by_key
                                .get(&path_key(&item.repo, is_windows))
                                .is_some_and(|info| info.matched_preferred)
                        })
                    })
                })
                .unwrap_or(&ordered_repos[0]);

            let cwd =
                (!bridge.same_path(&canonical_cwd, &canonical_container)).then_some(canonical_cwd);
            bridge.check_cancelled()?;
            Ok(WorktreeRecordData {
                path: canonical_container.clone(),
                cwd,
                branch: chosen_branch.clone(),
                base: primary.base.clone(),
                base_oid: primary.base_oid.clone(),
                repositories: Some(ordered_repos),
                agent_copies,
            })
        }
        .await;

        match finalize {
            Ok(record) => return Ok(record),
            Err(err) => {
                let attempted_list = attempted.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let rollback_repos: Vec<String> =
                    attempted_list.iter().map(|e| e.repo.clone()).collect();
                let (cleanup, _guard) = bridge.for_rollback();
                let _rollback_turn = in_turn_for_repos(&cleanup, &rollback_repos).await.ok();
                rollback_task_folder(
                    bridge,
                    &canonical_container,
                    &chosen_branch,
                    &attempted_list,
                    true,
                )
                .await;
                if made_meanwhile.load(Ordering::SeqCst) && lost < MAX_LOST_NAMES {
                    continue;
                }
                return Err(err);
            }
        }
    }

    Err(WorktreeOpError::NamesTaken {
        first: wanted.clone(),
        last: format!("{wanted}-{MAX_SUFFIX}"),
    })
}

// ---------------------------------------------------------------------------
// renameBranch
// ---------------------------------------------------------------------------

async fn rename_branch(
    bridge: &HostBridge,
    project_path: &str,
    record: &WorktreeRecordData,
    current: &str,
    wanted: &str,
) -> std::result::Result<Option<String>, WorktreeOpError> {
    check_branch(current)?;
    check_branch(wanted)?;
    if fold_ref(wanted, bridge.platform) == fold_ref(current, bridge.platform) {
        return Ok(None);
    }

    if let Some(repos) = record.repositories.as_deref()
        && !repos.is_empty()
    {
        return rename_task_folder_branch(bridge, repos, current, wanted).await;
    }

    if bridge.branch_head(project_path, current).await?.as_deref() != Some(record.base_oid.as_str())
    {
        return Ok(None);
    }
    let listed = bridge.list_worktrees(project_path).await?;
    let checked_out = listed.iter().any(|entry| {
        entry.branch.as_deref() == Some(current) && bridge.same_path(&entry.path, &record.path)
    });
    if !checked_out || has_upstream(bridge, project_path, current).await? {
        return Ok(None);
    }
    let taken = taken_names(bridge, project_path).await?;
    if taken.on_remote(current, bridge.platform) || bridge.taken_by_pull_request(current).await? {
        return Ok(None);
    }

    for n in 1..=MAX_SUFFIX {
        let branch = if n == 1 {
            wanted.to_owned()
        } else {
            format!("{wanted}-{n}")
        };
        check_branch(&branch)?;
        if fold_ref(&branch, bridge.platform) == fold_ref(current, bridge.platform) {
            return Ok(None);
        }
        if taken.is_taken_git(&branch, bridge.platform)
            || bridge.taken_by_pull_request(&branch).await?
        {
            continue;
        }
        let result = bridge
            .git_default(project_path, &["branch", "-m", "--", current, &branch])
            .await?;
        if !result.ok() {
            return Err(WorktreeOpError::git_error("git branch -m", result));
        }
        return Ok(Some(branch));
    }
    Ok(None)
}

async fn rename_task_folder_branch(
    bridge: &HostBridge,
    repositories: &[WorktreeRepositoryRecordData],
    current: &str,
    wanted: &str,
) -> std::result::Result<Option<String>, WorktreeOpError> {
    if bridge.taken_by_pull_request(current).await? {
        return Ok(None);
    }
    let mut taken_list = Vec::with_capacity(repositories.len());
    for entry in repositories {
        if bridge.branch_head(&entry.repo, current).await?.as_deref()
            != Some(entry.base_oid.as_str())
        {
            return Ok(None);
        }
        let listed = bridge.list_worktrees(&entry.repo).await?;
        let checked_out = listed.iter().any(|wt| {
            wt.branch.as_deref() == Some(current) && bridge.same_path(&wt.path, &entry.path)
        });
        if !checked_out || has_upstream(bridge, &entry.repo, current).await? {
            return Ok(None);
        }
        let taken = taken_names(bridge, &entry.repo).await?;
        if taken.on_remote(current, bridge.platform) {
            return Ok(None);
        }
        taken_list.push(taken);
    }

    for n in 1..=MAX_SUFFIX {
        let branch = if n == 1 {
            wanted.to_owned()
        } else {
            format!("{wanted}-{n}")
        };
        check_branch(&branch)?;
        if fold_ref(&branch, bridge.platform) == fold_ref(current, bridge.platform) {
            return Ok(None);
        }
        let git_taken = taken_list
            .iter()
            .any(|t| t.is_taken_git(&branch, bridge.platform));
        if git_taken || bridge.taken_by_pull_request(&branch).await? {
            continue;
        }

        let mut renamed: Vec<&WorktreeRepositoryRecordData> = Vec::new();
        for entry in repositories {
            let result = bridge
                .git_default(&entry.repo, &["branch", "-m", "--", current, &branch])
                .await;
            let error = match result {
                Ok(result) if result.ok() => {
                    renamed.push(entry);
                    continue;
                }
                Ok(result) => WorktreeOpError::git_error("git branch -m", result),
                Err(err) => err,
            };
            let (cleanup, _guard) = bridge.for_rollback();
            for prev in renamed.into_iter().rev() {
                let restored = cleanup
                    .git_default(&prev.repo, &["branch", "-m", "--", &branch, current])
                    .await;
                if !restored.is_ok_and(|result| result.ok()) {
                    bridge.push_warnings(vec![format!(
                        "Could not restore the original worktree branch for {}",
                        prev.repo
                    )]);
                }
            }
            return Err(error);
        }
        return Ok(Some(branch));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// inspect
// ---------------------------------------------------------------------------

async fn count_entries(
    bridge: &HostBridge,
    worktree: &str,
    managed_child_paths: Vec<String>,
) -> std::result::Result<usize, WorktreeOpError> {
    let result = bridge
        .git_default(
            worktree,
            &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        )
        .await?;
    if !result.ok() {
        return Err(WorktreeOpError::git_error("git status", result));
    }
    let stdout = result.stdout;
    let is_windows = bridge.is_windows();
    tokio::task::spawn_blocking(move || {
        verify::count_status_entries(&stdout, &managed_child_paths, is_windows)
    })
    .await
    .map_err(|_| WorktreeOpError::RawGitError {
        message: "Status entry counter worker failed".to_owned(),
    })
}

async fn merges_to_nothing(
    bridge: &HostBridge,
    cwd: &str,
    target: &str,
    head: &str,
) -> std::result::Result<Option<bool>, WorktreeOpError> {
    // Needs git 2.38, and an older git cannot tell; exit code 1 is a conflict, so not merged.
    let merged = bridge
        .git_default(cwd, &["merge-tree", "--write-tree", target, head])
        .await?;
    if merged.failure.is_none() && merged.code == Some(1) {
        return Ok(Some(false));
    }
    if !merged.ok() {
        return Ok(None);
    }
    let tree_arg = format!("{target}^{{tree}}");
    let tree = bridge
        .git_default(cwd, &["rev-parse", "--verify", "--quiet", &tree_arg])
        .await?;
    if !tree.ok() {
        return Ok(None);
    }
    Ok(Some(
        merged.stdout.split('\n').next().unwrap_or("").trim() == tree.stdout.trim(),
    ))
}

async fn cherry_picked_into(
    bridge: &HostBridge,
    cwd: &str,
    target: &str,
    head: &str,
) -> std::result::Result<Option<bool>, WorktreeOpError> {
    let range = format!("{target}..{head}");
    let merges = bridge
        .git_default(cwd, &["rev-list", "--merges", "--max-count=1", &range])
        .await?;
    if !merges.ok() {
        return Ok(None);
    }
    if !merges.stdout.trim().is_empty() {
        return Ok(Some(false));
    }
    let result = bridge.git_default(cwd, &["cherry", target, head]).await?;
    if !result.ok() {
        return Ok(None);
    }
    let lines: Vec<&str> = result
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    Ok(Some(
        !lines.is_empty() && lines.iter().all(|line| line.starts_with('-')),
    ))
}

async fn merged_into(
    bridge: &HostBridge,
    merge_cache: Option<&Arc<MergeCheckCache>>,
    repo_path: &str,
    head: &str,
    targets: &[String],
) -> std::result::Result<bool, WorktreeOpError> {
    for target in targets {
        if is_ancestor(bridge, repo_path, head, target).await? {
            return Ok(true);
        }
    }
    // Seconds each in a large repository, so only when no target has the branch's own commits.
    for target in targets {
        if remembered_merge_check(
            bridge,
            merge_cache,
            "merge-tree",
            repo_path,
            target,
            head,
            || merges_to_nothing(bridge, repo_path, target, head),
        )
        .await?
        {
            return Ok(true);
        }
        if remembered_merge_check(
            bridge,
            merge_cache,
            "cherry",
            repo_path,
            target,
            head,
            || cherry_picked_into(bridge, repo_path, target, head),
        )
        .await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn unsaved_commits(
    bridge: &HostBridge,
    merge_cache: Option<&Arc<MergeCheckCache>>,
    repo_path: &str,
    oid: &str,
    branch: Option<&str>,
    known: &[String],
) -> std::result::Result<Option<UnsavedCommits>, WorktreeOpError> {
    let mut excluded: Vec<_> = known.iter().map(String::as_str).collect();
    let count = bridge.revision_count(repo_path, oid, &excluded).await?;
    if count == 0 {
        return Ok(None);
    }
    // Work moved to another branch may have been merged somewhere else than the recorded base.
    let (r_dev, r_develop, r_main, r_master) = tokio::join!(
        bridge.resolve_commit(repo_path, "refs/remotes/origin/dev"),
        bridge.resolve_commit(repo_path, "refs/remotes/origin/develop"),
        bridge.resolve_commit(repo_path, "refs/remotes/origin/main"),
        bridge.resolve_commit(repo_path, "refs/remotes/origin/master"),
    );
    let mut seen = HashSet::new();
    let mut targets = Vec::new();
    for target in known.iter().cloned().chain(
        [r_dev?, r_develop?, r_main?, r_master?]
            .into_iter()
            .flatten(),
    ) {
        if seen.insert(target.clone()) {
            targets.push(target);
        }
    }
    if merged_into(bridge, merge_cache, repo_path, oid, &targets).await? {
        return Ok(None);
    }
    let branch = match branch {
        Some(branch) => Some(branch.to_owned()),
        None => {
            // Exclude every local branch to distinguish truly loose commits.
            excluded.push("--branches");
            let loose = bridge.revision_count(repo_path, oid, &excluded).await?;
            if loose != 0 {
                return Ok(Some(UnsavedCommits {
                    branch: None,
                    count: loose,
                    commits: bridge.list_commits(repo_path, oid, &excluded).await?,
                }));
            }
            excluded.pop();
            let found = bridge
                .checked_git(
                    repo_path,
                    "git for-each-ref",
                    &[
                        "for-each-ref",
                        "--count=1",
                        "--format=%(refname:short)",
                        "--contains",
                        oid,
                        "refs/heads",
                    ],
                )
                .await?;
            (!found.trim().is_empty()).then(|| found.trim().to_owned())
        }
    };
    Ok(Some(UnsavedCommits {
        branch,
        count,
        commits: bridge.list_commits(repo_path, oid, &excluded).await?,
    }))
}

// Older Git reports missing @{upstream} with the same exit code as a broken
// repository. Query the branch directly and match its full name, not its prefix.
async fn upstream_commit(
    bridge: &HostBridge,
    repo: &str,
    base: &str,
) -> std::result::Result<Option<String>, WorktreeOpError> {
    let reference = if base == "HEAD" {
        let result = bridge
            .git_default(repo, &["symbolic-ref", "--quiet", "HEAD"])
            .await?;
        if result.failure.is_none() && result.code == Some(1) {
            return Ok(None);
        }
        if !result.ok() {
            return Err(WorktreeOpError::git_error("git symbolic-ref", result));
        }
        result.stdout.trim().to_owned()
    } else {
        format!("refs/heads/{base}")
    };
    if !reference.starts_with("refs/heads/") {
        return Ok(None);
    }
    let out = bridge
        .checked_git(
            repo,
            "git for-each-ref",
            &[
                "for-each-ref",
                "--format=%(refname)%00%(upstream)",
                &reference,
            ],
        )
        .await?;
    for line in out.lines() {
        if let Some((name, upstream)) = line.split_once('\0')
            && name == reference
            && !upstream.is_empty()
        {
            return bridge.resolve_commit(repo, upstream).await;
        }
    }
    Ok(None)
}

async fn merge_targets(
    bridge: &HostBridge,
    repo_path: &str,
    base_ref_name: &str,
) -> std::result::Result<Vec<String>, WorktreeOpError> {
    let remote_origin_ref = (!base_ref_name.starts_with("refs/")
        && !base_ref_name.starts_with("origin/")
        && base_ref_name != "HEAD")
        .then(|| format!("refs/remotes/origin/{base_ref_name}"));

    let (r1, r2, r3, r4) = tokio::join!(
        bridge.resolve_commit(repo_path, base_ref_name),
        upstream_commit(bridge, repo_path, base_ref_name),
        async {
            match remote_origin_ref.as_deref() {
                Some(r) => bridge.resolve_commit(repo_path, r).await,
                None => Ok(None),
            }
        },
        bridge.resolve_commit(repo_path, "refs/remotes/origin/HEAD"),
    );

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for oid in [r1?, r2?, r3?, r4?].into_iter().flatten() {
        if seen.insert(oid.clone()) {
            out.push(oid);
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
async fn inspect_one(
    bridge: &HostBridge,
    merge_cache: Option<&Arc<MergeCheckCache>>,
    repo_path: &str,
    worktree_path: &str,
    branch: &str,
    base_ref_name: &str,
    base_oid: &str,
    container_root: Option<&str>,
    managed_child_paths: Vec<String>,
) -> std::result::Result<WorktreeInspectionData, WorktreeOpError> {
    let folder_there = bridge.is_directory(worktree_path).await;
    if !bridge.is_directory(repo_path).await {
        if !folder_there {
            return Ok(WorktreeInspectionData {
                exists: false,
                branch_exists: false,
                head: None,
                uncommitted: 0,
                unpushed: 0,
                merged: false,
                unreachable: Some(true),
                ..Default::default()
            });
        }
        return Err(WorktreeOpError::RawGitError {
            message: format!("Repository directory does not exist: {repo_path}"),
        });
    }

    let own = bridge.entry_of(repo_path, worktree_path).await?;
    let there = folder_there && own.is_some();
    let leftover_there = folder_there
        && !there
        && bridge
            .is_safe_leftover_dir(repo_path, worktree_path, container_root)
            .await;
    let exists_on_disk = there || leftover_there;
    let unlisted = (folder_there && !there).then_some(true);
    let head = bridge.branch_head(repo_path, branch).await?;
    let uncommitted = if there {
        count_entries(bridge, worktree_path, managed_child_paths).await?
    } else {
        0
    };
    let targets = merge_targets(bridge, repo_path, base_ref_name).await?;
    let base = if head.is_some() {
        Some(base_oid.to_owned())
    } else {
        bridge.resolve_commit(repo_path, base_oid).await?
    };
    let mut known = Vec::new();
    for oid in base.into_iter().chain(targets.iter().cloned()) {
        if !known.contains(&oid) {
            known.push(oid);
        }
    }
    let mut unpushed = 0;
    let mut merged = false;
    let mut commits = Vec::new();
    if let Some(head_oid) = head.as_deref() {
        let excluded: Vec<_> = known.iter().map(String::as_str).collect();
        unpushed = bridge
            .revision_count(repo_path, head_oid, &excluded)
            .await?;
        merged = is_ancestor(bridge, repo_path, head_oid, base_oid).await?
            || merged_into(bridge, merge_cache, repo_path, head_oid, &targets).await?;
        if unpushed > 0 && !merged {
            commits = bridge.list_commits(repo_path, head_oid, &excluded).await?;
        }
        known.push(head_oid.to_owned());
    }
    let checkout = own.as_ref().and_then(|entry| entry.head.clone());
    let unsaved = if let Some(oid) = checkout.as_deref()
        && checkout != head
    {
        let branch = own.as_ref().and_then(|entry| entry.branch.as_deref());
        unsaved_commits(bridge, merge_cache, repo_path, oid, branch, &known).await?
    } else {
        None
    };
    let parent = dirname_for_platform(container_root.unwrap_or(worktree_path), bridge.is_windows());
    Ok(WorktreeInspectionData {
        exists: exists_on_disk,
        branch_exists: head.is_some(),
        head,
        uncommitted,
        unpushed,
        merged,
        unsaved_head: (unsaved.is_some() || (there && checkout.is_none())).then_some(true),
        unlisted,
        checkout,
        commits,
        unsaved,
        unreachable: (!folder_there && !bridge.is_directory(&parent).await).then_some(true),
        repositories: None,
    })
}

async fn inspect_worktree(
    bridge: &HostBridge,
    merge_cache: Option<&Arc<MergeCheckCache>>,
    project_path: &str,
    record: &WorktreeRecordData,
) -> std::result::Result<WorktreeInspectionData, WorktreeOpError> {
    let Some(repos) = record.repositories.as_deref() else {
        return inspect_one(
            bridge,
            merge_cache,
            project_path,
            &record.path,
            &record.branch,
            &record.base,
            &record.base_oid,
            None,
            Vec::new(),
        )
        .await;
    };
    if repos.is_empty() {
        return inspect_one(
            bridge,
            merge_cache,
            project_path,
            &record.path,
            &record.branch,
            &record.base,
            &record.base_oid,
            None,
            Vec::new(),
        )
        .await;
    }

    let is_windows = bridge.is_windows();
    let container_there = bridge.is_directory(&record.path).await;
    let all_paths: Vec<String> = repos.iter().map(|r| r.path.clone()).collect();
    let all_paths = Arc::new(all_paths);
    let branch = record.branch.clone();
    let container_path = record.path.clone();
    let b_clone = bridge.clone();
    let cache_clone = merge_cache.cloned();

    let repo_states = map_limit(repos.to_vec(), TASK_FOLDER_CONCURRENCY, move |entry| {
        let b = b_clone.clone();
        let cache = cache_clone.clone();
        let all_paths = Arc::clone(&all_paths);
        let branch = branch.clone();
        let container_path = container_path.clone();
        async move {
            let path_refs: Vec<&str> = all_paths.iter().map(String::as_str).collect();
            let managed = nested_child_rel_paths(&entry.path, &path_refs, is_windows);
            let state = inspect_one(
                &b,
                cache.as_ref(),
                &entry.repo,
                &entry.path,
                &branch,
                &entry.base,
                &entry.base_oid,
                Some(&container_path),
                managed,
            )
            .await?;
            Ok(WorktreeRepositoryInspectionData {
                repo: entry.repo,
                path: entry.path,
                state,
            })
        }
    })
    .await?;

    let mut extra_files = 0usize;
    if container_there {
        let canonical_container = bridge
            .canonical(&record.path)
            .await
            .unwrap_or_else(|_| record.path.clone());
        let canonical_project_path = bridge
            .canonical(project_path)
            .await
            .unwrap_or_else(|_| project_path.to_owned());
        let mut canonical_repo_paths = Vec::with_capacity(repos.len());
        for entry in repos {
            let canon = bridge
                .canonical(&entry.path)
                .await
                .unwrap_or_else(|_| entry.path.clone());
            canonical_repo_paths.push(canon);
        }
        let dot_git = join_path(&canonical_project_path, ".git", is_windows);
        let owner_is_repo = repos.iter().any(|entry| {
            bridge.same_path(&canonical_project_path, &entry.repo)
                || is_inside(&canonical_project_path, &entry.repo, is_windows)
        }) || bridge.path_exists(&dot_git).await.unwrap_or(false);

        let shared_root = if owner_is_repo {
            None
        } else {
            let existing_cwd = match record.cwd.as_deref() {
                Some(cwd) => bridge
                    .canonical(cwd)
                    .await
                    .unwrap_or_else(|_| cwd.to_owned()),
                None => canonical_container.clone(),
            };
            let mappings: Vec<RepoPathMapping> = repos
                .iter()
                .map(|e| RepoPathMapping {
                    repo: e.repo.clone(),
                    path: e.path.clone(),
                })
                .collect();
            let target_dir = infer_task_folder_project_root(
                &canonical_container,
                &canonical_project_path,
                &canonical_project_path,
                &existing_cwd,
                &mappings,
                bridge.platform,
            );
            Some(SharedRootInput {
                source_dir: canonical_project_path,
                target_dir,
            })
        };

        let count_req = CountExtraFilesInput {
            container_root: canonical_container,
            repository_paths: canonical_repo_paths,
            platform: bridge.platform.as_str().to_owned(),
            shared_root,
            agent_copies: record.agent_copies.clone(),
            share_mode: None,
        };
        extra_files = tokio::task::spawn_blocking(move || {
            task_folder::count_container_extra_files(&count_req, is_windows)
        })
        .await
        .map_err(|_| WorktreeOpError::RawGitError {
            message: "Extra file counter worker failed".to_owned(),
        })?
        .map_err(|message| WorktreeOpError::RawGitError { message })?;
    }

    let exists_on_disk = container_there || repo_states.iter().any(|r| r.exists);
    let branch_exists = repo_states.iter().any(|r| r.branch_exists);
    let head = repo_states.iter().find_map(|r| r.head.clone());
    let uncommitted = repo_states.iter().map(|r| r.uncommitted).sum::<usize>() + extra_files;
    let unpushed = repo_states.iter().map(|r| r.unpushed).sum::<usize>();
    let with_branch: Vec<&WorktreeRepositoryInspectionData> =
        repo_states.iter().filter(|r| r.branch_exists).collect();
    let merged = !with_branch.is_empty() && with_branch.iter().all(|r| r.merged);

    let unsaved_head = repo_states
        .iter()
        .any(|r| r.unsaved_head == Some(true))
        .then_some(true);
    let unlisted = repo_states
        .iter()
        .any(|r| r.unlisted == Some(true))
        .then_some(true);

    Ok(WorktreeInspectionData {
        exists: exists_on_disk,
        branch_exists,
        head,
        uncommitted,
        unpushed,
        merged,
        unsaved_head,
        unlisted,
        unreachable: repo_states
            .iter()
            .any(|r| r.unreachable == Some(true))
            .then_some(true),
        repositories: Some(repo_states),
        ..Default::default()
    })
}

// ---------------------------------------------------------------------------
// remove
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BranchRemovalMode {
    Keep,
    Delete,
    Discard,
}

impl BranchRemovalMode {
    fn parse(raw: &str) -> std::result::Result<Self, WorktreeOpError> {
        match raw {
            "keep" => Ok(Self::Keep),
            "delete" => Ok(Self::Delete),
            "discard" => Ok(Self::Discard),
            _ => Err(WorktreeOpError::RawGitError {
                message: format!("Invalid branch removal mode: {raw}"),
            }),
        }
    }
}

async fn delete_branch_safely(
    bridge: &HostBridge,
    repo_path: &str,
    branch: &str,
    head: Option<&str>,
    merged: bool,
    discard: bool,
) -> std::result::Result<bool, WorktreeOpError> {
    let Some(head_oid) = head else {
        return Ok(true);
    };
    let deleted = bridge
        .git_default(repo_path, &["branch", "-d", "--", branch])
        .await?;
    if deleted.ok() {
        return Ok(true);
    }
    if !merged && !discard {
        return Ok(false);
    }
    let listed = bridge.list_worktrees(repo_path).await?;
    if listed
        .iter()
        .any(|entry| entry.branch.as_deref() == Some(branch))
    {
        return Ok(false);
    }
    let ref_name = format!("refs/heads/{branch}");
    let ref_res = bridge
        .git_default(repo_path, &["update-ref", "-d", &ref_name, head_oid])
        .await?;
    if !ref_res.ok() {
        return Err(WorktreeOpError::BranchDeleteFailed {
            branch: branch.to_owned(),
            result: Box::new(ref_res),
        });
    }
    Ok(true)
}

async fn is_gitlink_in_repo(bridge: &HostBridge, parent_repo_path: &str, child_path: &str) -> bool {
    let is_windows = bridge.is_windows();
    let rel = relative_path(parent_repo_path, child_path, is_windows)
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned();
    if rel.is_empty() || rel.starts_with("..") || is_node_absolute(&rel, is_windows) {
        return false;
    }
    bridge
        .git_default(parent_repo_path, &["ls-files", "--stage", "--", &rel])
        .await
        .ok()
        .is_some_and(|r| r.ok() && r.stdout.starts_with("160000 "))
}

// Mirror held-work.ts under the same repository turn as deletion.
fn worktree_held(state: &WorktreeInspectionData, finish_leftover: bool) -> bool {
    if state.uncommitted > 0
        || state.unreachable == Some(true)
        || (state.unlisted == Some(true) && !finish_leftover)
        || state.unsaved_head == Some(true)
    {
        return true;
    }
    if let Some(repos) = &state.repositories
        && !repos.is_empty()
    {
        return repos.iter().any(|repo| repo.unpushed > 0 && !repo.merged);
    }
    state.unpushed > 0 && !state.merged
}

fn is_worktree_unsettled(state: &WorktreeInspectionData, finish_leftover: bool) -> bool {
    worktree_held(state, finish_leftover)
        || !state.branch_exists
        || !state.merged
        || state.repositories.as_deref().is_some_and(|repos| {
            repos
                .iter()
                .any(|entry| entry.exists && !entry.branch_exists)
        })
}

fn same_inspection(state: &WorktreeInspectionData, expected: &WorktreeInspectionData) -> bool {
    state.exists == expected.exists
        && state.head == expected.head
        && state.uncommitted == expected.uncommitted
        && state.unpushed == expected.unpushed
        && state.unsaved_head.unwrap_or(false) == expected.unsaved_head.unwrap_or(false)
        && (state.checkout == expected.checkout
            || (expected.checkout.is_none() && !expected.unsaved_head.unwrap_or(false)))
        && (state.merged || !expected.merged)
}

async fn keep_before_removal(
    bridge: &HostBridge,
    repo: &str,
    target: &str,
    branch: &str,
    state: &WorktreeInspectionData,
    mode: BranchRemovalMode,
) -> std::result::Result<Vec<SavedCommits>, WorktreeOpError> {
    if !bridge.is_directory(repo).await {
        return Ok(Vec::new());
    }
    let own = bridge.entry_of(repo, target).await?;
    if own.as_ref().and_then(|entry| entry.head.as_ref()) != state.checkout.as_ref() {
        return Err(WorktreeOpError::ChangedSinceInspected);
    }
    let mut leaving = Vec::new();
    if let Some(oid) = state.head.as_deref()
        && (mode == BranchRemovalMode::Discard
            || (mode == BranchRemovalMode::Delete && state.merged))
    {
        leaving.push(LeavingCommit {
            oid,
            branch,
            goes: true,
            tell: !state.merged,
        });
    }
    if let Some(oid) = state.checkout.as_deref() {
        let branch = own
            .as_ref()
            .and_then(|entry| entry.branch.as_deref())
            .unwrap_or(branch);
        leaving.push(LeavingCommit {
            oid,
            branch,
            goes: false,
            tell: state.unsaved_head == Some(true),
        });
    }
    let saved = bridge.keep_commits(repo, &leaving).await?;
    if bridge.sweep_saved(repo).await.is_err() {
        bridge.push_warnings(vec![format!(
            "Could not expire saved worktree commits in {repo}"
        )]);
    }
    Ok(saved)
}

async fn checked_registration(
    bridge: &HostBridge,
    repo: &str,
    target: &str,
    state: &WorktreeInspectionData,
) -> std::result::Result<bool, WorktreeOpError> {
    let own = bridge.entry_of(repo, target).await?;
    if own.as_ref().and_then(|entry| entry.head.as_ref()) != state.checkout.as_ref() {
        return Err(WorktreeOpError::ChangedSinceInspected);
    }
    if let Some(own) = own {
        if bridge.same_path(&own.path, &bridge.canonical_or_resolved(repo).await) {
            return Err(WorktreeOpError::NotOfProject);
        }
        return Ok(true);
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
async fn remove_worktree(
    bridge: &HostBridge,
    merge_cache: Option<&Arc<MergeCheckCache>>,
    project_path: &str,
    record: &WorktreeRecordData,
    branch_mode: BranchRemovalMode,
    expected: &WorktreeInspectionData,
    confirmed: bool,
    only_settled: bool,
    finish_leftover: bool,
) -> std::result::Result<RemoveWorktreeOutput, WorktreeOpError> {
    let turn_repos: Vec<String> = match record.repositories.as_deref() {
        Some(repos) if !repos.is_empty() => repos.iter().map(|e| e.repo.clone()).collect(),
        _ => vec![project_path.to_owned()],
    };
    let _turn = in_turn_for_repos(bridge, &turn_repos).await?;

    let state = inspect_worktree(bridge, merge_cache, project_path, record).await?;
    if state.unsaved_head == Some(true) && expected.unsaved_head != Some(true) {
        return Err(WorktreeOpError::UnsavedCommits);
    }
    if !same_inspection(&state, expected)
        || (only_settled && is_worktree_unsettled(&state, finish_leftover))
        || (!confirmed && worktree_held(&state, finish_leftover))
    {
        return Err(WorktreeOpError::ChangedSinceInspected);
    }
    if let Some(expected_repos) = expected.repositories.as_deref() {
        let before: HashMap<_, _> = expected_repos
            .iter()
            .map(|entry| (path_key(&entry.path, bridge.is_windows()), entry))
            .collect();
        let current = state.repositories.as_deref().unwrap_or_default();
        if current.len() != before.len()
            || current.iter().any(|entry| {
                before
                    .get(&path_key(&entry.path, bridge.is_windows()))
                    .is_none_or(|expected| !same_inspection(entry, expected))
            })
        {
            return Err(WorktreeOpError::ChangedSinceInspected);
        }
    }
    if bridge.has_still_wanted && !bridge.still_wanted().await? {
        return Err(WorktreeOpError::ChangedSinceInspected);
    }

    if let Some(repos) = record.repositories.as_deref()
        && !repos.is_empty()
    {
        return remove_task_folder(bridge, record, repos, &state, branch_mode).await;
    }

    let saved = keep_before_removal(
        bridge,
        project_path,
        &record.path,
        &record.branch,
        &state,
        branch_mode,
    )
    .await?;
    if state.exists {
        if checked_registration(bridge, project_path, &record.path, &state).await? {
            remove_registered_worktree_with_retry(
                bridge,
                project_path,
                &record.path,
                state.uncommitted > 0,
                None,
            )
            .await?;
        } else if bridge
            .is_safe_leftover_dir(project_path, &record.path, None)
            .await
        {
            bridge.prune_repo(project_path, Some(&record.path)).await?;
            remove_container_safely_with_retry(bridge, &record.path).await?;
        } else {
            return Err(WorktreeOpError::NotOfProject);
        }
    } else if bridge.is_directory(project_path).await {
        bridge.prune_repo(project_path, Some(&record.path)).await?;
    }

    if branch_mode == BranchRemovalMode::Keep {
        return Ok(RemoveWorktreeOutput {
            branch_deleted: false,
            kept: None,
            saved,
        });
    }
    let branch_deleted = delete_branch_safely(
        bridge,
        project_path,
        &record.branch,
        state.head.as_deref(),
        state.merged,
        branch_mode == BranchRemovalMode::Discard,
    )
    .await?;
    Ok(RemoveWorktreeOutput {
        branch_deleted,
        kept: None,
        saved,
    })
}

async fn remove_task_folder(
    bridge: &HostBridge,
    record: &WorktreeRecordData,
    repositories: &[WorktreeRepositoryRecordData],
    state: &WorktreeInspectionData,
    branch_mode: BranchRemovalMode,
) -> std::result::Result<RemoveWorktreeOutput, WorktreeOpError> {
    let is_windows = bridge.is_windows();
    let current_by_key: HashMap<String, &WorktreeRepositoryInspectionData> = state
        .repositories
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|entry| (path_key(&entry.path, is_windows), entry))
        .collect();

    let ordered = sort_deepest_first(repositories, |entry| entry.path.as_str(), is_windows);
    let mut kept: Vec<KeptRepositoryData> = Vec::new();
    let mut branches_to_delete: Vec<(String, Option<String>, bool)> = Vec::new();
    let mut all_branches_deleted = branch_mode != BranchRemovalMode::Keep;
    let mut going = Vec::new();
    let mut saved = Vec::new();

    for entry in &ordered {
        let repo_state = current_by_key
            .get(&path_key(&entry.path, is_windows))
            .copied();
        if let Some(rs) = repo_state
            && rs.uncommitted > 0
        {
            kept.push(KeptRepositoryData {
                repo: entry.repo.clone(),
                path: entry.path.clone(),
                kind: "uncommitted",
                repo_name: folder_name(&entry.repo, is_windows),
                count: Some(rs.uncommitted),
            });
            all_branches_deleted = false;
            continue;
        }
        if kept
            .iter()
            .any(|item| is_inside(&item.path, &entry.path, is_windows))
        {
            kept.push(KeptRepositoryData {
                repo: entry.repo.clone(),
                path: entry.path.clone(),
                kind: "nested",
                repo_name: folder_name(&entry.repo, is_windows),
                count: None,
            });
            all_branches_deleted = false;
            continue;
        }

        let repo_state = repo_state.ok_or(WorktreeOpError::ChangedSinceInspected)?;
        going.push((entry, repo_state));
    }

    // Protect every affected repository before removing the first one.
    for (entry, repo_state) in &going {
        saved.extend(
            keep_before_removal(
                bridge,
                &entry.repo,
                &entry.path,
                &record.branch,
                repo_state,
                branch_mode,
            )
            .await?,
        );
    }
    for (entry, repo_state) in going {
        if repo_state.exists {
            if checked_registration(bridge, &entry.repo, &entry.path, repo_state).await? {
                remove_registered_worktree_with_retry(
                    bridge,
                    &entry.repo,
                    &entry.path,
                    false,
                    Some(&record.path),
                )
                .await?;
            } else if bridge
                .is_safe_leftover_dir(&entry.repo, &entry.path, Some(&record.path))
                .await
            {
                bridge.prune_repo(&entry.repo, Some(&entry.path)).await?;
                remove_container_safely_with_retry(bridge, &entry.path).await?;
            } else {
                return Err(WorktreeOpError::NotOfProject);
            }

            let enclosing_parent = ordered.iter().find(|other| {
                !bridge.same_path(&other.path, &entry.path)
                    && is_inside(&entry.path, &other.path, is_windows)
            });
            if let Some(parent) = enclosing_parent
                && bridge.is_directory(&parent.path).await
                && is_gitlink_in_repo(bridge, &parent.path, &entry.path).await
            {
                // Restore Git's empty submodule mountpoint so removing or keeping the enclosing
                // superproject does not report a deleted submodule (`D <submod>`).
                bridge.mkdir_all(&entry.path).await?;
            }
        } else if bridge.is_directory(&entry.repo).await {
            bridge.prune_repo(&entry.repo, Some(&entry.path)).await?;
        }

        if branch_mode != BranchRemovalMode::Keep {
            branches_to_delete.push((
                entry.repo.clone(),
                repo_state.head.clone(),
                repo_state.merged,
            ));
        }
    }

    // Remove the container safely BEFORE deleting local branches when all repos are removed,
    // preventing a container EBUSY failure from leaving branches deleted in a torn state.
    if kept.is_empty() {
        remove_container_safely_with_retry(bridge, &record.path).await?;
    }

    for (repo, head, merged) in branches_to_delete {
        let deleted = delete_branch_safely(
            bridge,
            &repo,
            &record.branch,
            head.as_deref(),
            merged,
            branch_mode == BranchRemovalMode::Discard,
        )
        .await?;
        if !deleted {
            all_branches_deleted = false;
        }
    }

    if kept.is_empty() {
        Ok(RemoveWorktreeOutput {
            branch_deleted: all_branches_deleted,
            kept: None,
            saved,
        })
    } else {
        Ok(RemoveWorktreeOutput {
            branch_deleted: false,
            kept: Some(kept),
            saved,
        })
    }
}

// ---------------------------------------------------------------------------
// addRepository
// ---------------------------------------------------------------------------

async fn add_repository(
    bridge: &HostBridge,
    _project_root: &str,
    session_cwd: &str,
    record: &WorktreeRecordData,
    repository_path: &str,
    requested_base: Option<&str>,
) -> std::result::Result<WorktreeRepositoryRecordData, WorktreeOpError> {
    let Some(repos) = record.repositories.as_deref() else {
        return Err(WorktreeOpError::NotTaskFolder);
    };
    if repos.is_empty() {
        return Err(WorktreeOpError::NotTaskFolder);
    }
    let is_windows = bridge.is_windows();
    check_branch(&record.branch)?;
    let branch = &record.branch;
    let repo = bridge.canonical(repository_path).await?;
    if let Some(existing) = repos
        .iter()
        .find(|item| bridge.same_path(&item.repo, &repo))
    {
        return Ok(existing.clone());
    }

    let (base, base_oid) = match requested_base {
        Some(raw) => {
            let explicit = resolve_explicit_base(bridge, &repo, raw)
                .await?
                .ok_or_else(|| WorktreeOpError::BaseNotFound {
                    base: raw.to_owned(),
                })?;
            (explicit.base, explicit.base_oid)
        }
        None => {
            let resolved = resolve_repo_base(bridge, &repo, Some(&record.base)).await?;
            (resolved.base, resolved.base_oid)
        }
    };

    let container_root = bridge
        .canonical(&record.path)
        .await
        .unwrap_or_else(|_| record.path.clone());
    let existing_mappings: Vec<RepoPathMapping> = repos
        .iter()
        .map(|entry| RepoPathMapping {
            repo: entry.repo.clone(),
            path: entry.path.clone(),
        })
        .collect();
    let existing_cwd = record.cwd.as_deref().unwrap_or(&container_root);
    let target_path = resolve_added_repository_path(
        &container_root,
        session_cwd,
        existing_cwd,
        &existing_mappings,
        &repo,
        bridge.platform,
    );
    if !inside_root(&container_root, &target_path, is_windows) {
        return Err(WorktreeOpError::OutsideRoot);
    }

    let _turn = in_turn_for_repos(bridge, std::slice::from_ref(&repo)).await?;

    let target_for_prep = target_path.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        verify::prepare_add_target(&target_for_prep, is_windows)
    })
    .await
    .map_err(|_| WorktreeOpError::RawGitError {
        message: "Prepare add target worker failed".to_owned(),
    })?;
    if prepared.status == "conflict" {
        return Err(WorktreeOpError::TargetExists { path: target_path });
    }
    if prepared.status == "error" {
        return Err(WorktreeOpError::Errno {
            code: prepared.error_code.unwrap_or_else(|| "EIO".to_owned()),
            message: prepared
                .error_message
                .unwrap_or_else(|| "Could not prepare target path".to_owned()),
        });
    }
    let had_empty_dir = prepared.status == "empty_dir";

    let pre_add = capture_worktree_pre_add_state(bridge, &repo, branch, &target_path).await;
    let mut attempt = RollbackWorktreeTarget::from_pre_add(
        repo.clone(),
        target_path.clone(),
        base_oid.clone(),
        pre_add,
        had_empty_dir,
    );

    let add_args = vec![
        "worktree".to_owned(),
        "add".to_owned(),
        "-b".to_owned(),
        branch.clone(),
        "--".to_owned(),
        target_path.clone(),
        base_oid.clone(),
    ];

    let result = run_worktree_add(
        bridge,
        &repo,
        &target_path,
        &add_args,
        Some((&attempt, branch)),
    )
    .await;
    if let Err(err) = check_checkout(result) {
        rollback_attempted_worktree(bridge, &attempt, branch, Some(&container_root)).await;
        return Err(err);
    }
    attempt.worktree_add_succeeded = true;

    let finalize: std::result::Result<WorktreeRepositoryRecordData, WorktreeOpError> = async {
        bridge.check_cancelled()?;
        let canonical_target = bridge.canonical(&target_path).await?;
        attempt.path = canonical_target.clone();
        match bridge.verify_dot_git(&canonical_target).await {
            VerifyDotGitOutput::Ok { .. } => {}
            VerifyDotGitOutput::Err { reason, .. } => {
                return Err(WorktreeOpError::RawGitError { message: reason });
            }
        }
        Ok(WorktreeRepositoryRecordData {
            repo: repo.clone(),
            path: canonical_target,
            base: base.clone(),
            base_oid: base_oid.clone(),
        })
    }
    .await;

    match finalize {
        Ok(entry) => Ok(entry),
        Err(err) => {
            rollback_attempted_worktree(bridge, &attempt, branch, Some(&container_root)).await;
            Err(err)
        }
    }
}

// ---------------------------------------------------------------------------
// recreate & prune
// ---------------------------------------------------------------------------

enum RecreateTargetState {
    Intact,
    Ready { restore_empty_dir: bool },
}

async fn prepare_target_for_recreate(
    bridge: &HostBridge,
    repo: &str,
    target_path: &str,
    container_root: Option<&str>,
) -> std::result::Result<RecreateTargetState, WorktreeOpError> {
    bridge.check_cancelled()?;
    let listed = bridge.list_worktrees(repo).await?;
    let canonical = bridge.canonical_or_resolved(target_path).await;
    let registered = listed
        .iter()
        .position(|entry| bridge.same_path(&entry.path, &canonical));
    let exists = bridge.path_exists(target_path).await?;
    if exists
        && matches!(
            bridge.verify_dot_git(target_path).await,
            VerifyDotGitOutput::Ok { .. }
        )
    {
        if registered.is_some_and(|i| i > 0 && !listed[i].prunable) {
            return Ok(RecreateTargetState::Intact);
        }
        // This checkout belongs to a different repo or an unrecognized registration.
        return Err(WorktreeOpError::TargetExists {
            path: target_path.to_owned(),
        });
    }
    if listed.is_empty() || registered.is_some() {
        return Err(WorktreeOpError::TargetExists {
            path: target_path.to_owned(),
        });
    }
    if !exists {
        return Ok(RecreateTargetState::Ready {
            restore_empty_dir: false,
        });
    }

    // A superproject is checked out directly into the task folder. Git
    // accepts an existing empty directory, including that container itself.
    // Reusing it does not grant permission to delete a nonempty container.
    let mountpoint = target_path.to_owned();
    let empty = tokio::task::spawn_blocking(move || {
        let path = std::path::Path::new(&mountpoint);
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_dir() || crate::worktrees::is_symlink_or_junction(path, &metadata) {
            return Ok(false);
        }
        std::fs::read_dir(path)?
            .next()
            .transpose()
            .map(|entry| entry.is_none())
    })
    .await
    .map_err(|_| WorktreeOpError::RawGitError {
        message: "Worktree mount inspection failed".to_owned(),
    })?
    .map_err(|err| WorktreeOpError::errno_from_io(&err, "Could not inspect worktree directory"))?;

    if !empty {
        if !bridge
            .is_safe_leftover_dir(repo, target_path, container_root)
            .await
        {
            return Err(WorktreeOpError::TargetExists {
                path: target_path.to_owned(),
            });
        }
        bridge.check_cancelled()?;
        remove_container_safely_with_retry(bridge, target_path).await?;
    }
    Ok(RecreateTargetState::Ready {
        restore_empty_dir: empty,
    })
}

async fn recreate_worktree(
    bridge: &HostBridge,
    project_path: &str,
    record: &WorktreeRecordData,
    opt_project_root: Option<&str>,
    opt_project_repos: Option<&[String]>,
) -> std::result::Result<Vec<AgentDirCopy>, WorktreeOpError> {
    let is_windows = bridge.is_windows();
    check_branch(&record.branch)?;

    let multi_repo = record
        .repositories
        .as_deref()
        .filter(|repos| !repos.is_empty());
    let single = [WorktreeRepositoryRecordData {
        repo: project_path.to_owned(),
        path: record.path.clone(),
        base: record.base.clone(),
        base_oid: record.base_oid.clone(),
    }];
    let repos = multi_repo.unwrap_or(&single);
    let mut created_container = false;
    if multi_repo.is_some() && !bridge.path_exists(&record.path).await? {
        let parent = dirname_for_platform(&record.path, is_windows);
        bridge.mkdir_all(&parent).await?;
        tokio::fs::create_dir(&record.path).await.map_err(|err| {
            WorktreeOpError::errno_from_io(&err, "Could not recreate worktree container")
        })?;
        created_container = true;
    }
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let outcome = async {
        let all_paths: Arc<Vec<String>> = Arc::new(repos.iter().map(|e| e.path.clone()).collect());
        let layers = group_by_nesting_layers(repos, |entry| entry.path.as_str(), is_windows);
        for layer in layers {
            let b_clone = bridge.clone();
            let branch = record.branch.clone();
            let container_path = multi_repo.map(|_| record.path.clone());
            let all_paths_ref = Arc::clone(&all_paths);
            let layer_attempts = Arc::clone(&attempts);
            map_limit(layer, TASK_FOLDER_CONCURRENCY, move |entry| {
                let b = b_clone.clone();
                let branch = branch.clone();
                let container_path = container_path.clone();
                let all_paths = Arc::clone(&all_paths_ref);
                let attempts = Arc::clone(&layer_attempts);
                async move {
                    let _turn = in_turn_for_repos(&b, std::slice::from_ref(&entry.repo)).await?;
                    b.prune_repo(&entry.repo, Some(&entry.path)).await?;
                    let Some(oid) = b.branch_head(&entry.repo, &branch).await? else {
                        return Err(WorktreeOpError::BranchGone { branch });
                    };
                    let RecreateTargetState::Ready { restore_empty_dir } =
                        prepare_target_for_recreate(
                            &b,
                            &entry.repo,
                            &entry.path,
                            container_path.as_deref(),
                        )
                        .await?
                    else {
                        return Ok(());
                    };
                    let parent = dirname_for_platform(&entry.path, is_windows);
                    if !parent.is_empty() {
                        b.mkdir_all(&parent).await?;
                    }
                    let path_refs: Vec<&str> = all_paths.iter().map(String::as_str).collect();
                    let mut add_args: Vec<String> = Vec::new();
                    if has_nested_child(&entry.path, &path_refs, is_windows) {
                        add_args.extend(["-c".to_owned(), "submodule.recurse=false".to_owned()]);
                    }
                    add_args.extend([
                        "worktree".to_owned(),
                        "add".to_owned(),
                        "--".to_owned(),
                        entry.path.clone(),
                        branch,
                    ]);

                    // Record the attempt before launching Git. A failing post-checkout hook
                    // can leave a live registration even when the process exits nonzero.
                    attempts
                        .lock()
                        .map_err(|_| WorktreeOpError::Cancelled)?
                        .push(RollbackWorktreeTarget {
                            repo: entry.repo.clone(),
                            path: entry.path.clone(),
                            base_oid: oid,
                            branch_existed_before: true,
                            worktree_registered_before: false,
                            dir_existed_before: restore_empty_dir,
                            restore_empty_dir,
                            worktree_add_succeeded: false,
                        });
                    check_checkout(
                        run_worktree_add(&b, &entry.repo, &entry.path, &add_args, None).await,
                    )?;
                    match b.verify_dot_git(&entry.path).await {
                        VerifyDotGitOutput::Ok { .. } => Ok(()),
                        VerifyDotGitOutput::Err { reason, .. } => {
                            Err(WorktreeOpError::RawGitError { message: reason })
                        }
                    }
                }
            })
            .await?;
        }
        bridge.check_cancelled()?;
        let copies = if let Some(repos) = multi_repo {
            share_recreated_entries(
                bridge,
                project_path,
                record,
                repos,
                opt_project_root,
                opt_project_repos,
            )
            .await?
        } else {
            Vec::new()
        };
        if let Some(ref cwd) = record.cwd {
            bridge.mkdir_all(cwd).await?;
        }
        bridge.check_cancelled()?;
        Ok(copies)
    }
    .await;

    if outcome.is_err() {
        let attempted = attempts.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let rollback_repos: Vec<String> = attempted.iter().map(|e| e.repo.clone()).collect();
        let (cleanup, _guard) = bridge.for_rollback();
        let _rollback_turn = in_turn_for_repos(&cleanup, &rollback_repos).await.ok();
        if multi_repo.is_some() {
            rollback_task_folder(
                bridge,
                &record.path,
                &record.branch,
                &attempted,
                created_container,
            )
            .await;
        } else if let Some(target) = attempted.first() {
            rollback_attempted_worktree(bridge, target, &record.branch, None).await;
        }
    }
    outcome
}

async fn share_recreated_entries(
    bridge: &HostBridge,
    project_path: &str,
    record: &WorktreeRecordData,
    repos: &[WorktreeRepositoryRecordData],
    opt_project_root: Option<&str>,
    opt_project_repos: Option<&[String]>,
) -> std::result::Result<Vec<AgentDirCopy>, WorktreeOpError> {
    let is_windows = bridge.is_windows();
    let canonical_container = bridge
        .canonical(&record.path)
        .await
        .unwrap_or_else(|_| record.path.clone());
    let canonical_project_path = bridge
        .canonical(project_path)
        .await
        .unwrap_or_else(|_| project_path.to_owned());
    let raw_owner = opt_project_root.unwrap_or(project_path);
    let owner_root = bridge
        .canonical(raw_owner)
        .await
        .unwrap_or_else(|_| raw_owner.to_owned());

    let mut all_project_repos = Vec::new();
    let mut seen_repos = HashSet::new();
    for repo in opt_project_repos
        .unwrap_or(&[])
        .iter()
        .map(String::as_str)
        .chain(repos.iter().map(|entry| entry.repo.as_str()))
    {
        let candidate = if is_node_absolute(repo, is_windows) {
            repo.to_owned()
        } else {
            resolve_path(&owner_root, repo, is_windows)
        };
        let resolved = bridge.canonical(&candidate).await.unwrap_or(candidate);
        if seen_repos.insert(path_key(&resolved, is_windows)) {
            all_project_repos.push(resolved);
        }
    }

    let dot_git = join_path(&owner_root, ".git", is_windows);
    let owner_is_repo = all_project_repos.iter().any(|repo| {
        bridge.same_path(&owner_root, repo) || is_inside(&owner_root, repo, is_windows)
    }) || bridge.path_exists(&dot_git).await.unwrap_or(false);

    if !owner_is_repo {
        let existing_cwd = match record.cwd.as_deref() {
            Some(cwd) => bridge
                .canonical(cwd)
                .await
                .unwrap_or_else(|_| cwd.to_owned()),
            None => canonical_container.clone(),
        };
        let mappings: Vec<RepoPathMapping> = repos
            .iter()
            .map(|e| RepoPathMapping {
                repo: e.repo.clone(),
                path: e.path.clone(),
            })
            .collect();
        let target_project_root = infer_task_folder_project_root(
            &canonical_container,
            &owner_root,
            &canonical_project_path,
            &existing_cwd,
            &mappings,
            bridge.platform,
        );
        let share_req = SharePlainEntriesInput {
            source_dir: owner_root,
            target_dir: target_project_root,
            repository_roots: all_project_repos,
            platform: bridge.platform.as_str().to_owned(),
            share_mode: None,
            agent_dir_copy_limits: None,
        };
        let share_out = tokio::task::spawn_blocking(move || {
            task_folder::share_plain_entries(&share_req, is_windows)
        })
        .await
        .map_err(|_| WorktreeOpError::RawGitError {
            message: "Plain entry sharing worker failed".to_owned(),
        })?
        .map_err(|message| WorktreeOpError::RawGitError { message })?;
        bridge.push_warnings(share_out.warnings);
        return Ok(share_out.agent_copies);
    }
    Ok(Vec::new())
}

async fn prune_worktree(
    bridge: &HostBridge,
    project_path: &str,
    record: Option<&WorktreeRecordData>,
) -> std::result::Result<(), WorktreeOpError> {
    if let Some(record) = record
        && let Some(repos) = record.repositories.as_deref()
        && !repos.is_empty()
    {
        let b_clone = bridge.clone();
        let parent = dirname_for_platform(&record.path, bridge.is_windows());
        let gone = bridge
            .is_directory(&parent)
            .await
            .then(|| record.path.clone());
        map_limit(repos.to_vec(), TASK_FOLDER_CONCURRENCY, move |entry| {
            let b = b_clone.clone();
            let gone = gone.clone();
            async move {
                let _turn = in_turn_for_repos(&b, std::slice::from_ref(&entry.repo)).await?;
                b.prune_repo(&entry.repo, gone.as_deref()).await
            }
        })
        .await?;
        return Ok(());
    }
    let _turn = in_turn_for_repos(bridge, &[project_path.to_owned()]).await?;
    bridge.prune_repo(project_path, None).await
}

// ---------------------------------------------------------------------------
// resolveLinkedWorktree
// ---------------------------------------------------------------------------

async fn resolve_linked_worktree(bridge: &HostBridge, target_path: &str) -> LinkedWorktreeOutput {
    let is_windows = bridge.is_windows();
    let requested_path = bridge
        .canonical(target_path)
        .await
        .unwrap_or_else(|_| resolve_path(target_path, "", is_windows));

    let Ok(rev) = bridge
        .git_default(
            &requested_path,
            &[
                "rev-parse",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
            ],
        )
        .await
    else {
        return LinkedWorktreeOutput::NotLinkedWorktree;
    };

    if !rev.ok() {
        if let Some(pointer) = bridge.read_dot_git_pointer(&requested_path).await
            && is_worktree_gitdir_pointer(&pointer)
        {
            return LinkedWorktreeOutput::Invalid {
                reason: "The .git pointer refers to a missing or broken Git worktree.".to_owned(),
            };
        }
        if stderr_mentions_broken_worktree(&rev.stderr) {
            return LinkedWorktreeOutput::Invalid {
                reason: "The Git worktree metadata is missing or broken.".to_owned(),
            };
        }
        return LinkedWorktreeOutput::NotLinkedWorktree;
    }

    let lines: Vec<&str> = rev
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 3 {
        return LinkedWorktreeOutput::NotLinkedWorktree;
    }

    let resolved_top = resolve_git_path(&requested_path, lines[0], is_windows);
    let resolved_git = resolve_git_path(&requested_path, lines[1], is_windows);
    let resolved_common = resolve_git_path(&requested_path, lines[2], is_windows);
    let (toplevel, git_dir, common_dir) = tokio::join!(
        async {
            bridge
                .canonical(&resolved_top)
                .await
                .unwrap_or_else(|_| resolved_top.clone())
        },
        async {
            bridge
                .canonical(&resolved_git)
                .await
                .unwrap_or_else(|_| resolved_git.clone())
        },
        async {
            bridge
                .canonical(&resolved_common)
                .await
                .unwrap_or_else(|_| resolved_common.clone())
        },
    );

    if bridge.same_path(&git_dir, &common_dir) {
        return LinkedWorktreeOutput::NotLinkedWorktree;
    }
    if !is_inside(&git_dir, &common_dir, is_windows) {
        return LinkedWorktreeOutput::Invalid {
            reason: "The Git worktree metadata does not match its common repository directory."
                .to_owned(),
        };
    }

    let listed = match bridge.list_worktrees(&toplevel).await {
        Ok(list) => list,
        Err(err) => {
            return LinkedWorktreeOutput::Invalid {
                reason: match err {
                    WorktreeOpError::GitCommandFailed { label, result } => {
                        let detail = if !result.stderr.trim().is_empty() {
                            result.stderr.trim().to_owned()
                        } else {
                            result.message
                        };
                        format!("{label}: {detail}")
                    }
                    WorktreeOpError::RawGitError { message } => message,
                    _ => "Could not list worktrees".to_owned(),
                },
            };
        }
    };
    if listed.is_empty() {
        return LinkedWorktreeOutput::Invalid {
            reason: "Git did not report any registered worktrees for this repository.".to_owned(),
        };
    }
    let main_entry = &listed[0];
    let matched = listed
        .get(1..)
        .unwrap_or(&[])
        .iter()
        .find(|entry| bridge.same_path(&entry.path, &toplevel));
    let Some(matched) = matched else {
        if bridge.same_path(&main_entry.path, &toplevel) {
            return LinkedWorktreeOutput::NotLinkedWorktree;
        }
        return LinkedWorktreeOutput::Invalid {
            reason:
                "This folder is not registered as an active linked worktree in its main repository."
                    .to_owned(),
        };
    };
    if matched.prunable {
        return LinkedWorktreeOutput::Invalid {
            reason: "This linked worktree is marked prunable in Git metadata.".to_owned(),
        };
    }
    if !bridge.has_custom_read_dot_git_pointer {
        if let Err(reason) = super::verify::verify_mutual_worktree_links(
            &toplevel,
            &git_dir,
            &common_dir,
            is_windows,
        ) {
            return LinkedWorktreeOutput::Invalid { reason };
        }
        if !main_entry.bare {
            let main_matched =
                bridge
                    .list_worktrees(&main_entry.path)
                    .await
                    .ok()
                    .and_then(|list| {
                        list.into_iter()
                            .skip(1)
                            .find(|entry| bridge.same_path(&entry.path, &toplevel))
                    });
            if main_matched.is_none_or(|entry| entry.prunable) {
                return LinkedWorktreeOutput::Invalid {
                    reason: "This folder is not registered as an active linked worktree in its main repository."
                        .to_owned(),
                };
            }
        }
    }

    let branch = if matched.detached {
        None
    } else {
        matched.branch.clone()
    };
    let head_oid = match matched.head.clone() {
        Some(oid) => Some(oid),
        None => bridge
            .resolve_commit(&toplevel, "HEAD")
            .await
            .ok()
            .flatten(),
    };
    let default_resolved = if main_entry.bare {
        None
    } else {
        resolve_default_base(bridge, &main_entry.path)
            .await
            .ok()
            .flatten()
    };

    let (base, base_oid) = if let Some(def) = default_resolved {
        let mut out_oid = def.base_oid.clone();
        if let Some(ref h_oid) = head_oid
            && let Ok(mb) = bridge
                .git_default(&main_entry.path, &["merge-base", &def.base_oid, h_oid])
                .await
            && mb.ok()
        {
            let trimmed = mb.stdout.trim();
            if is_commit_oid(trimmed) {
                out_oid = trimmed.to_owned();
            }
        }
        (def.base, Some(out_oid))
    } else {
        (
            branch.clone().unwrap_or_else(|| "HEAD".to_owned()),
            head_oid.clone(),
        )
    };

    LinkedWorktreeOutput::LinkedWorktree {
        main_repo_path: main_entry.path.clone(),
        worktree_path: matched.path.clone(),
        requested_path,
        branch,
        head_oid,
        base,
        base_oid,
        bare_main: main_entry.bare,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command as StdCommand;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempWorkspace(PathBuf);

    impl TempWorkspace {
        fn new(label: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-wt-ops-{}-{}-{id}",
                std::process::id(),
                label
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let canon = fs::canonicalize(&dir).unwrap_or(dir);
            let path = if cfg!(windows) {
                PathBuf::from(crate::host_paths::strip_windows_prefix(
                    &canon.to_string_lossy(),
                ))
            } else {
                canon
            };
            Self(path)
        }
    }

    impl Drop for TempWorkspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_git_env() -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        env.insert("GIT_AUTHOR_NAME".into(), "t".into());
        env.insert("GIT_AUTHOR_EMAIL".into(), "t@t".into());
        env.insert("GIT_COMMITTER_NAME".into(), "t".into());
        env.insert("GIT_COMMITTER_EMAIL".into(), "t@t".into());
        env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
        env
    }

    fn git_sync(cwd: &Path, args: &[&str]) -> String {
        let mut cmd = StdCommand::new("git");
        cmd.args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(test_git_env());
        let output = cmd.output().expect("run git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn init_repo(dir: &Path, branch: &str) -> String {
        fs::create_dir_all(dir).unwrap();
        git_sync(dir, &["init", "-q", "-b", branch]);
        fs::write(dir.join("init.txt"), format!("init {}\n", dir.display())).unwrap();
        git_sync(dir, &["add", "init.txt"]);
        git_sync(dir, &["commit", "-q", "-m", "initial"]);
        let canon = fs::canonicalize(dir).unwrap();
        if cfg!(windows) {
            crate::host_paths::strip_windows_prefix(&canon.to_string_lossy())
        } else {
            canon.to_string_lossy().into_owned()
        }
    }

    fn host_platform_kind() -> PlatformKind {
        if cfg!(windows) {
            PlatformKind::Win32
        } else if cfg!(target_os = "macos") {
            PlatformKind::Darwin
        } else {
            PlatformKind::Linux
        }
    }

    fn native_bridge(home: &Path) -> (HostBridge, watch::Sender<bool>) {
        let platform = host_platform_kind();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let bridge = HostBridge::new(
            platform,
            home.to_string_lossy().into_owned(),
            vec![1, 1],
            vec![1, 1],
            GitExecutor::Native(Arc::new(NativeGitRunner::new(
                "git".to_owned(),
                test_git_env(),
                3,
                false,
            ))),
            Retention::new(None, None),
            false,
            false,
            false,
            false,
            None,
            Arc::new(Mutex::new(HashMap::new())),
            cancel_rx,
        );
        (bridge, cancel_tx)
    }

    #[tokio::test]
    async fn multi_repo_create_add_inspect_recreate_and_remove_end_to_end() {
        let tmp = TempWorkspace::new("e2e");
        let ws = tmp.0.join("ws");
        let home = tmp.0.join("home");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(ws.join("README.md"), "workspace readme\n").unwrap();

        let repo_a = init_repo(&ws.join("repo-a"), "main");
        let repo_b = init_repo(&ws.join("repo-b"), "master");
        let repo_c = init_repo(&ws.join("repo-c"), "develop");

        // Pre-create `kettu/demo` in repo_b so branch conflict retry advances both to `-2`.
        git_sync(Path::new(&repo_b), &["branch", "kettu/demo", "master"]);

        let (bridge, _cancel_tx) = native_bridge(&home);
        let ws_str = ws.to_string_lossy().into_owned();
        let record = create_worktree(
            &bridge,
            CreateParams {
                project_path: ws_str.clone(),
                project_root: Some(ws_str.clone()),
                root: None,
                base: Some("main".to_owned()),
                wanted_branch: "kettu/demo".to_owned(),
                random_suffixes: vec!["abcdef".to_owned()],
                repositories: None,
                project_repositories: Some(vec![repo_a.clone(), repo_b.clone()]),
                ignore_repositories: None,
                default_repositories: None,
            },
        )
        .await
        .expect("create multi-repo worktree");

        assert_eq!(record.branch, "kettu/demo-2");
        let repos = record.repositories.as_ref().expect("multi-repo records");
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].base, "main");
        assert_eq!(repos[1].base, "master");
        assert!(Path::new(&record.path).join("README.md").exists());

        // Add repo_c at runtime on the same branch.
        let added_c = add_repository(&bridge, &ws_str, &ws_str, &record, &repo_c, None)
            .await
            .expect("add repo_c");
        assert_eq!(added_c.base, "develop");
        assert_eq!(
            git_sync(Path::new(&added_c.path), &["branch", "--show-current"]).trim(),
            "kettu/demo-2"
        );

        let mut full_record = record.clone();
        full_record
            .repositories
            .as_mut()
            .unwrap()
            .push(added_c.clone());

        // Inspect clean, remove keeping branch, then recreate and verify intact.
        let inspected = inspect_worktree(&bridge, None, &ws_str, &full_record)
            .await
            .expect("inspect clean");
        assert!(inspected.exists);
        assert_eq!(inspected.uncommitted, 0);
        assert!(inspected.merged);

        let kept_branch = remove_worktree(
            &bridge,
            None,
            &ws_str,
            &full_record,
            BranchRemovalMode::Keep,
            &inspected,
            false,
            false,
            false,
        )
        .await
        .expect("remove keep branch");
        assert!(!kept_branch.branch_deleted);
        assert!(!Path::new(&full_record.path).exists());

        recreate_worktree(&bridge, &ws_str, &full_record, Some(&ws_str), None)
            .await
            .expect("recreate task folder");
        assert!(Path::new(&full_record.path).join("README.md").exists());
        assert!(Path::new(&added_c.path).join("init.txt").exists());

        // Final full removal deletes container and all branches.
        let final_state = inspect_worktree(&bridge, None, &ws_str, &full_record)
            .await
            .expect("final inspect");
        let removed = remove_worktree(
            &bridge,
            None,
            &ws_str,
            &full_record,
            BranchRemovalMode::Delete,
            &final_state,
            false,
            false,
            false,
        )
        .await
        .expect("final remove");
        assert!(removed.branch_deleted);
        assert!(!Path::new(&full_record.path).exists());
        assert!(
            git_sync(Path::new(&repo_a), &["branch", "--list", "kettu/demo-2"])
                .trim()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn rollback_after_cancellation_respects_locks_and_keeps_the_parent() {
        let tmp = TempWorkspace::new("locked-rollback");
        let repo = init_repo(&tmp.0.join("repo"), "main");
        let container = tmp.0.join("container");
        let target = container.join("child");
        fs::create_dir(&container).unwrap();
        let path = target.to_string_lossy().into_owned();
        let repo_path = Path::new(&repo);
        let oid = git_sync(repo_path, &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        git_sync(
            repo_path,
            &["worktree", "add", "-b", "demo", "--", &path, &oid],
        );
        git_sync(repo_path, &["worktree", "lock", &path]);
        fs::write(target.join("protected"), b"keep").unwrap();
        let (bridge, cancel_tx) = native_bridge(&tmp.0);
        cancel_tx.send_replace(true);
        let attempted = [RollbackWorktreeTarget {
            repo: repo.clone(),
            path: path.clone(),
            base_oid: oid,
            branch_existed_before: false,
            worktree_registered_before: false,
            dir_existed_before: false,
            worktree_add_succeeded: true,
            restore_empty_dir: false,
        }];
        let root = container.to_string_lossy();
        rollback_task_folder(&bridge, &root, "demo", &attempted, true).await;
        assert_eq!(fs::read(target.join("protected")).unwrap(), b"keep");
        assert!(
            git_sync(repo_path, &["worktree", "list", "--porcelain"]).contains("refs/heads/demo")
        );
        assert!(
            bridge
                .drain_warnings()
                .iter()
                .any(|w| w.contains("rollback incomplete"))
        );

        git_sync(repo_path, &["worktree", "unlock", &path]);
        fs::remove_file(target.join("protected")).unwrap();
        rollback_task_folder(&bridge, &root, "demo", &attempted, true).await;
        assert!(bridge.drain_warnings().is_empty());
        assert!(!container.exists());
        assert!(
            git_sync(repo_path, &["branch", "--list", "demo"])
                .trim()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn recreate_failure_keeps_old_worktree_and_branches_but_undoes_all_new_attempts() {
        let tmp = TempWorkspace::new("recreate-rollback");
        let ws = tmp.0.join("ws");
        let root = tmp.0.join("container");
        fs::create_dir(&root).unwrap();
        let mut repos = Vec::new();
        for name in ["existing", "added", "failed"] {
            let repo = init_repo(&ws.join(name), "main");
            let oid = git_sync(Path::new(&repo), &["rev-parse", "HEAD"])
                .trim()
                .to_owned();
            git_sync(Path::new(&repo), &["branch", "demo", &oid]);
            repos.push(WorktreeRepositoryRecordData {
                repo,
                path: root.join(name).to_string_lossy().into_owned(),
                base: "main".to_owned(),
                base_oid: oid,
            });
        }
        git_sync(
            Path::new(&repos[0].repo),
            &["worktree", "add", "--", &repos[0].path, "demo"],
        );
        let protected = root.join("existing").join("keep.txt");
        fs::write(&protected, "keep").unwrap();
        let hook = Path::new(&repos[2].repo).join(".git/hooks/post-checkout");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let record = WorktreeRecordData {
            path: root.to_string_lossy().into_owned(),
            cwd: None,
            branch: "demo".to_owned(),
            base: "main".to_owned(),
            base_oid: repos[0].base_oid.clone(),
            repositories: Some(repos.clone()),
            agent_copies: Vec::new(),
        };
        let (bridge, _guard) = native_bridge(&tmp.0);
        let project = ws.to_string_lossy();
        assert!(
            recreate_worktree(&bridge, &project, &record, None, None)
                .await
                .is_err()
        );
        assert!(bridge.drain_warnings().is_empty());
        assert_eq!(fs::read(&protected).unwrap(), b"keep");
        for entry in &repos[1..] {
            assert!(!Path::new(&entry.path).exists());
            assert_eq!(
                git_sync(Path::new(&entry.repo), &["rev-parse", "demo"]).trim(),
                entry.base_oid
            );
            assert!(
                !git_sync(Path::new(&entry.repo), &["worktree", "list", "--porcelain"])
                    .contains("refs/heads/demo")
            );
        }
        fs::remove_file(hook).unwrap();
        recreate_worktree(&bridge, &project, &record, None, None)
            .await
            .unwrap();
        for entry in repos {
            assert!(Path::new(&entry.path).join("init.txt").exists());
        }
        assert_eq!(fs::read(&protected).unwrap(), b"keep");
    }

    #[tokio::test]
    async fn add_repository_failure_preserves_existing_branch_and_empty_mountpoint() {
        let tmp = TempWorkspace::new("add-rollback");
        let ws = tmp.0.join("ws");
        let home = tmp.0.join("home");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&home).unwrap();

        let repo_a = init_repo(&ws.join("a"), "main");
        let repo_b = init_repo(&ws.join("b"), "main");
        let existing_oid_b = git_sync(Path::new(&repo_b), &["rev-parse", "HEAD"])
            .trim()
            .to_owned();

        let (bridge, _cancel_tx) = native_bridge(&home);
        let ws_str = ws.to_string_lossy().into_owned();
        let record = create_worktree(
            &bridge,
            CreateParams {
                project_path: ws_str.clone(),
                project_root: Some(ws_str.clone()),
                root: Some(tmp.0.join("wt-root").to_string_lossy().into_owned()),
                base: Some("main".to_owned()),
                wanted_branch: "kettu/safe-add".to_owned(),
                random_suffixes: vec!["abcdef".to_owned()],
                repositories: Some(vec![repo_a.clone()]),
                project_repositories: Some(vec![repo_a.clone(), repo_b.clone()]),
                ignore_repositories: None,
                default_repositories: None,
            },
        )
        .await
        .expect("create initial task folder");

        // Pre-create the branch in repo_b and an empty mountpoint at `<container>/b`.
        git_sync(
            Path::new(&repo_b),
            &["branch", "kettu/safe-add", &existing_oid_b],
        );
        let mountpoint = Path::new(&record.path).join("b");
        fs::create_dir_all(&mountpoint).unwrap();

        let err = add_repository(&bridge, &ws_str, &ws_str, &record, &repo_b, Some("main"))
            .await
            .expect_err("add must fail when branch already exists");
        assert!(matches!(err, WorktreeOpError::GitCommandFailed { .. }));

        // Pre-existing branch and empty mountpoint must both remain intact.
        assert_eq!(
            git_sync(
                Path::new(&repo_b),
                &["rev-parse", "--verify", "refs/heads/kettu/safe-add"]
            )
            .trim(),
            existing_oid_b
        );
        assert!(mountpoint.is_dir());
    }

    #[tokio::test]
    async fn inspect_reports_unsaved_head_and_unlisted_and_only_settled_blocks_removal() {
        let tmp = TempWorkspace::new("unsaved-unlisted");
        let repo = init_repo(&tmp.0.join("repo"), "main");
        let home = tmp.0.join("home");
        fs::create_dir_all(&home).unwrap();
        let (bridge, _cancel_tx) = native_bridge(&home);
        let cache = Arc::new(MergeCheckCache::new());

        let record = create_worktree(
            &bridge,
            CreateParams {
                project_path: repo.clone(),
                project_root: None,
                root: None,
                base: Some("main".to_owned()),
                wanted_branch: "kettu/check-head".to_owned(),
                random_suffixes: vec!["abcdef".to_owned()],
                repositories: None,
                project_repositories: None,
                ignore_repositories: None,
                default_repositories: None,
            },
        )
        .await
        .expect("create single worktree");

        // Detach HEAD onto a new unmerged commit inside the worktree while branch stays merged.
        git_sync(Path::new(&record.path), &["checkout", "-q", "--detach"]);
        fs::write(Path::new(&record.path).join("detached.txt"), "work\n").unwrap();
        git_sync(Path::new(&record.path), &["add", "detached.txt"]);
        git_sync(
            Path::new(&record.path),
            &["commit", "-q", "-m", "detached work"],
        );

        let inspected = inspect_worktree(&bridge, Some(&cache), &repo, &record)
            .await
            .expect("inspect detached unsaved head");
        assert!(inspected.merged);
        assert_eq!(inspected.unsaved_head, Some(true));
        assert_eq!(inspected.unlisted, None);

        // `only_settled` must refuse removing a worktree with an unsaved detached HEAD.
        let err = remove_worktree(
            &bridge,
            Some(&cache),
            &repo,
            &record,
            BranchRemovalMode::Delete,
            &inspected,
            false,
            true,
            false,
        )
        .await
        .expect_err("only_settled must reject unsaved head");
        assert!(matches!(err, WorktreeOpError::ChangedSinceInspected));

        // Reattach to the branch and unregister manually to test `unlisted`.
        git_sync(Path::new(&record.path), &["checkout", "-q", &record.branch]);
        let wt_meta = Path::new(&repo).join(".git").join("worktrees");
        fs::remove_dir_all(&wt_meta).unwrap();
        let unlisted_state = inspect_worktree(&bridge, Some(&cache), &repo, &record)
            .await
            .expect("inspect unlisted dir");
        assert_eq!(unlisted_state.unlisted, Some(true));
        assert!(is_worktree_unsettled(&unlisted_state, false));
        assert!(!is_worktree_unsettled(&unlisted_state, true));
    }
}
