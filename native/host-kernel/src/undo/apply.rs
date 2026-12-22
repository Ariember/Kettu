//! Safe filesystem execution, per-file TOCTOU revalidation, atomic and hardlink-safe
//! in-place writes, conditional reverse rollback, and N-API bindings for turn undo.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use napi::bindgen_prelude::{AsyncTask, Env, Error, Result, Task, ToNapiValue, TypeName};
use napi_derive::napi;
use serde::{Deserialize, Serialize};

use crate::file_io::platform::{
    EntryKind, fstat_file, is_gone_io, is_taken_io, lstat_path, preserve_file_mode_fd,
    read_bytes_at, stat_path,
};
use crate::file_io::read::open_resolved_file;
use crate::file_io::write::{
    close_file, open_exclusive_file, replace_atomic, should_write_in_place, write_in_place,
};
use crate::file_io::{
    FileIoError, FileIoResult, PlatformKind, canonicalize_strip, name_of, to_napi_error,
    within_paths,
};
use crate::host_paths::{join_path, path_key};

use super::TurnUndoAction;
use super::plan::{
    CollectOpsRequest, InternalPlan, PlanRequest, PlannedWrite, TargetCheck, TurnEntryInput,
    TurnUndoFileDigest, TurnUndoPreview, build_plan_sync, collect_turn_file_ops_sync,
    diff_file_digests, has_git_segment_below_root, parse_max_bytes, read_disk_snapshot,
    resolve_safe_target, same_file_digest,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUndoAppliedRoot {
    pub root_path: String,
    pub root_name: String,
    pub file_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum TurnUndoResult {
    #[serde(rename_all = "camelCase")]
    Applied {
        reverted_files: Vec<String>,
        deleted_files: Vec<String>,
        restored_files: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roots: Option<Vec<TurnUndoAppliedRoot>>,
    },
    #[serde(rename_all = "camelCase")]
    Stale {
        changed_paths: Vec<String>,
        preview: TurnUndoPreview,
    },
    #[serde(rename_all = "camelCase")]
    Conflict { preview: TurnUndoPreview },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyRequest {
    pub work_root: String,
    #[serde(default)]
    pub additional_roots: Vec<String>,
    pub entries: Vec<TurnEntryInput>,
    pub expected_digests: Vec<TurnUndoFileDigest>,
    pub platform: String,
    #[serde(default)]
    pub already_undone: bool,
    #[serde(default)]
    pub max_bytes: Option<f64>,
}

impl ApplyRequest {
    fn plan_request(&self) -> PlanRequest {
        PlanRequest {
            work_root: self.work_root.clone(),
            additional_roots: self.additional_roots.clone(),
            entries: self.entries.clone(),
            platform: self.platform.clone(),
            already_undone: self.already_undone,
            max_bytes: self.max_bytes,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUndoApplyStep {
    pub index: usize,
    pub relative: String,
}

/// Filesystem write seam shared by production apply/rollback and Rust fault-injection tests.
pub(crate) trait UndoWriteBackend {
    fn replace_file(
        &mut self,
        target_path: &str,
        bytes: &[u8],
        mode: u32,
        nlink: Option<u64>,
        platform: PlatformKind,
        max_backup_bytes: u64,
    ) -> FileIoResult<()>;

    fn create_file_exclusive(
        &mut self,
        target_path: &str,
        bytes: &[u8],
        platform: PlatformKind,
        mode: Option<u32>,
    ) -> FileIoResult<()>;

    fn unlink_file(&mut self, target_path: &str) -> io::Result<()>;
}

pub(crate) struct RealUndoWriteBackend;

impl UndoWriteBackend for RealUndoWriteBackend {
    fn replace_file(
        &mut self,
        target_path: &str,
        bytes: &[u8],
        mode: u32,
        nlink: Option<u64>,
        platform: PlatformKind,
        max_backup_bytes: u64,
    ) -> FileIoResult<()> {
        if should_write_in_place(nlink) {
            write_in_place(Path::new(target_path), bytes, max_backup_bytes)?;
        } else {
            replace_atomic(target_path, bytes, mode, max_backup_bytes, platform)?;
        }
        Ok(())
    }

    fn create_file_exclusive(
        &mut self,
        target_path: &str,
        bytes: &[u8],
        platform: PlatformKind,
        mode: Option<u32>,
    ) -> FileIoResult<()> {
        create_file_exclusive_real(target_path, bytes, platform, mode)
    }

    fn unlink_file(&mut self, target_path: &str) -> io::Result<()> {
        fs::remove_file(Path::new(target_path))
    }
}

fn create_file_exclusive_real(
    target_path: &str,
    bytes: &[u8],
    platform: PlatformKind,
    mode: Option<u32>,
) -> FileIoResult<()> {
    let file_mode = mode
        .map(|m| m & 0o7777)
        .filter(|&m| m != 0)
        .unwrap_or(0o666);
    let path = Path::new(target_path);
    let mut handle =
        open_exclusive_file(path, file_mode).map_err(|err| FileIoError::from_os("open", &err))?;

    let write_res = (|| -> FileIoResult<()> {
        handle
            .write_all(bytes)
            .map_err(|err| FileIoError::from_os("write", &err))?;
        if let Some(raw_mode) = mode {
            preserve_file_mode_fd(&handle, raw_mode, platform.is_windows())
                .map_err(|err| FileIoError::from_os("fchmod", &err))?;
        }
        handle
            .sync_all()
            .map_err(|err| FileIoError::from_os("fsync", &err))?;
        Ok(())
    })();

    let created_id = fstat_file(&handle).ok().and_then(|meta| meta.file_id);
    let closed = close_file(handle).map_err(|err| FileIoError::from_os("close", &err));
    if let Err(err) = write_res.and(closed) {
        if created_id.is_some() && lstat_path(path).is_ok_and(|meta| meta.file_id == created_id) {
            let _ = fs::remove_file(path);
        }
        return Err(err);
    }
    Ok(())
}

fn remove_dirs_reverse(dirs: &[String]) {
    for dir in dirs.iter().rev() {
        let _ = fs::remove_dir(Path::new(dir));
    }
}

fn ensure_safe_parent_dirs(
    real_root: &str,
    relative: &str,
    platform: PlatformKind,
) -> FileIoResult<(String, Vec<String>)> {
    let is_windows = platform.is_windows();
    let segments: Vec<&str> = relative.split('/').collect();
    let dir_segments = if segments.len() > 1 {
        &segments[..segments.len() - 1]
    } else {
        &[]
    };

    let mut current = real_root.to_owned();
    let mut created_dirs: Vec<String> = Vec::new();

    for &segment in dir_segments {
        let next = join_path(&current, segment, is_windows);
        let created = match fs::create_dir(Path::new(&next)) {
            Ok(()) => true,
            Err(err) if is_taken_io(&err) => false,
            Err(err) => {
                remove_dirs_reverse(&created_dirs);
                return Err(FileIoError::from_os("mkdir", &err));
            }
        };

        let real_next = match canonicalize_strip(&next, platform) {
            Ok(real) => real,
            Err(err) => {
                if created {
                    let _ = fs::remove_dir(Path::new(&next));
                }
                remove_dirs_reverse(&created_dirs);
                return Err(FileIoError::from_os("realpath", &err));
            }
        };

        if !within_paths(real_root, &real_next, platform)
            || has_git_segment_below_root(real_root, &real_next, platform)
        {
            if created {
                let _ = fs::remove_dir(Path::new(&next));
            }
            remove_dirs_reverse(&created_dirs);
            return Err(FileIoError::internal(format!(
                "Target directory escapes workspace: {relative}"
            )));
        }

        let seg_stat = match stat_path(Path::new(&real_next)) {
            Ok(info) => info,
            Err(err) => {
                if created {
                    let _ = fs::remove_dir(Path::new(&next));
                }
                remove_dirs_reverse(&created_dirs);
                return Err(FileIoError::from_os("stat", &err));
            }
        };
        if seg_stat.kind != EntryKind::Directory {
            if created {
                let _ = fs::remove_dir(Path::new(&next));
            }
            remove_dirs_reverse(&created_dirs);
            return Err(FileIoError::internal(format!(
                "Parent path is not a directory: {relative}"
            )));
        }

        if created {
            created_dirs.push(real_next.clone());
        }
        current = real_next;
    }

    Ok((current, created_dirs))
}

struct CurrentDigest {
    digest: TurnUndoFileDigest,
    mode: Option<u32>,
    nlink: Option<u64>,
}

fn read_current_digest(
    target_path: &str,
    exists: bool,
    info: Option<crate::file_io::platform::EntryMetadata>,
    digest_path: &str,
    root_path: Option<&str>,
    max_bytes: u64,
) -> FileIoResult<CurrentDigest> {
    match read_disk_snapshot(target_path, exists, info, digest_path, root_path, max_bytes) {
        Ok(snapshot) => Ok(CurrentDigest {
            digest: snapshot.digest,
            mode: snapshot.mode,
            nlink: snapshot.nlink,
        }),
        Err(err) if matches!(err.os_code(), Some("ENOENT" | "ENOTDIR")) => Ok(CurrentDigest {
            digest: TurnUndoFileDigest {
                path: digest_path.to_owned(),
                root_path: root_path.map(str::to_owned),
                exists: false,
                sha256: None,
                size: None,
            },
            mode: None,
            nlink: None,
        }),
        Err(err) => Err(err),
    }
}

fn file_matches_bytes(target_path: &str, expected: &[u8]) -> FileIoResult<bool> {
    let path = Path::new(target_path);
    let file = match open_resolved_file(path, false) {
        Ok(file) => file,
        Err(err) if is_gone_io(&err) => return Ok(false),
        Err(err) => return Err(FileIoError::from_os("open", &err)),
    };
    let fmeta = fstat_file(&file).map_err(|err| FileIoError::from_os("fstat", &err))?;
    if fmeta.kind != EntryKind::File || fmeta.size != expected.len() as u64 {
        return Ok(false);
    }
    let bytes = read_bytes_at(&file, 0, expected.len().saturating_add(1))
        .map_err(|err| FileIoError::from_os("read", &err))?;
    Ok(bytes.as_slice() == expected)
}

struct RollbackRecord {
    write_index: usize,
    created_dirs: Vec<String>,
    final_path: String,
    mode: Option<u32>,
    nlink: Option<u64>,
}

fn rollback_record(
    record: &RollbackRecord,
    plan: &PlannedWrite,
    platform: PlatformKind,
    max_backup_bytes: u64,
    backend: &mut dyn UndoWriteBackend,
) -> FileIoResult<()> {
    // Parent directories can also be replaced between a write and a later
    // failure. Never follow a newly redirected path while rolling back.
    let TargetCheck::Ok {
        target_path,
        exists,
        ..
    } = resolve_safe_target(&plan.real_root, &plan.root_relative, platform)?
    else {
        return Err(FileIoError::internal(
            "Undo rollback target is no longer safe",
        ));
    };
    if path_key(&target_path, platform.is_windows())
        != path_key(&record.final_path, platform.is_windows())
    {
        return Err(FileIoError::internal("Undo rollback target changed"));
    }
    match plan.action {
        TurnUndoAction::Revert => {
            if let Some(original) = plan.original_bytes.as_deref()
                && exists
                && file_matches_bytes(
                    &target_path,
                    plan.write_bytes.as_deref().unwrap_or_default(),
                )?
            {
                backend.replace_file(
                    &target_path,
                    original,
                    record.mode.or(plan.original_mode).unwrap_or(0o666),
                    record.nlink.or(plan.original_nlink),
                    platform,
                    max_backup_bytes,
                )?;
            }
        }
        TurnUndoAction::Delete => {
            if !exists
                && let Some(original) = plan.original_bytes.as_deref()
                && let Err(err) = backend.create_file_exclusive(
                    &target_path,
                    original,
                    platform,
                    plan.original_mode,
                )
                && err.os_code() != Some("EEXIST")
            {
                return Err(err);
            }
        }
        TurnUndoAction::Restore => {
            if exists
                && file_matches_bytes(
                    &target_path,
                    plan.write_bytes.as_deref().unwrap_or_default(),
                )?
            {
                match backend.unlink_file(&target_path) {
                    Ok(()) => (),
                    Err(err) if is_gone_io(&err) => (),
                    Err(err) => return Err(FileIoError::from_os("unlink", &err)),
                }
            }
            // Only empty directories created by this attempt can be removed.
            remove_dirs_reverse(&record.created_dirs);
        }
    }
    Ok(())
}

fn rollback_applied(
    records: &[RollbackRecord],
    writes: &[PlannedWrite],
    platform: PlatformKind,
    max_backup_bytes: u64,
    backend: &mut dyn UndoWriteBackend,
) -> FileIoResult<()> {
    let mut first_failure = None;
    for record in records.iter().rev() {
        if let Err(err) = rollback_record(
            record,
            &writes[record.write_index],
            platform,
            max_backup_bytes,
            backend,
        ) {
            first_failure.get_or_insert(err);
        }
    }
    match first_failure {
        None => Ok(()),
        Some(err) => Err(FileIoError::internal(format!(
            "Undo rollback incomplete ({})",
            err.format_message()
        ))),
    }
}

pub(crate) struct ApplySessionState {
    plan_req: PlanRequest,
    expected_digests: Vec<TurnUndoFileDigest>,
    platform: PlatformKind,
    max_bytes: u64,
    plan: InternalPlan,
    applied: Vec<RollbackRecord>,
    reverted_files: Vec<String>,
    deleted_files: Vec<String>,
    restored_files: Vec<String>,
    applied_roots: Vec<TurnUndoAppliedRoot>,
    applied_root_indices: HashMap<String, usize>,
}

pub(crate) enum OpenApplyOutcome {
    Immediate(TurnUndoResult),
    Ready(Box<ApplySessionState>),
}

impl ApplySessionState {
    pub(crate) fn open(req: ApplyRequest) -> FileIoResult<OpenApplyOutcome> {
        let platform = PlatformKind::parse(&req.platform)?;
        let max_bytes = parse_max_bytes(req.max_bytes)?;
        let plan_req = req.plan_request();
        let plan = build_plan_sync(&plan_req)?;

        // 1. Check whether any file on disk changed since the preview was generated.
        let changed_paths = diff_file_digests(&req.expected_digests, &plan.preview.file_digests);
        if !changed_paths.is_empty() {
            return Ok(OpenApplyOutcome::Immediate(TurnUndoResult::Stale {
                changed_paths,
                preview: plan.preview,
            }));
        }

        // 2. Refuse to write anything if any file has a conflict, is unsupported, or already undone.
        if !plan.preview.can_apply || !plan.preview.conflicts.is_empty() {
            return Ok(OpenApplyOutcome::Immediate(TurnUndoResult::Conflict {
                preview: plan.preview,
            }));
        }

        Ok(OpenApplyOutcome::Ready(Box::new(Self {
            plan_req,
            expected_digests: req.expected_digests,
            platform,
            max_bytes,
            plan,
            applied: Vec::new(),
            reverted_files: Vec::new(),
            deleted_files: Vec::new(),
            restored_files: Vec::new(),
            applied_roots: Vec::new(),
            applied_root_indices: HashMap::new(),
        })))
    }

    pub(crate) fn steps(&self) -> Vec<TurnUndoApplyStep> {
        self.plan
            .writes
            .iter()
            .enumerate()
            .filter(|(_, write)| !write.noop)
            .map(|(index, write)| TurnUndoApplyStep {
                index,
                relative: write.relative.clone(),
            })
            .collect()
    }

    fn count_applied_root(&mut self, write_index: usize) {
        if !self.plan.multi_root {
            return;
        }
        let write = &self.plan.writes[write_index];
        let (Some(root_path), Some(root_name)) =
            (write.root_path.as_deref(), write.root_name.as_deref())
        else {
            return;
        };
        let key = path_key(root_path, self.platform.is_windows());
        let idx = if let Some(&idx) = self.applied_root_indices.get(&key) {
            idx
        } else {
            let idx = self.applied_roots.len();
            self.applied_root_indices.insert(key, idx);
            self.applied_roots.push(TurnUndoAppliedRoot {
                root_path: root_path.to_owned(),
                root_name: root_name.to_owned(),
                file_count: 0,
            });
            idx
        };
        self.applied_roots[idx].file_count += 1;
    }

    pub(crate) fn rollback_with(&mut self, backend: &mut dyn UndoWriteBackend) -> FileIoResult<()> {
        let result = rollback_applied(
            &self.applied,
            &self.plan.writes,
            self.platform,
            self.max_bytes,
            backend,
        );
        self.applied.clear();
        result
    }

    fn fail_and_rollback(
        &mut self,
        backend: &mut dyn UndoWriteBackend,
        primary: FileIoError,
    ) -> FileIoError {
        match self.rollback_with(backend) {
            Ok(()) => primary,
            Err(secondary) => FileIoError::internal(format!(
                "{}. {}",
                primary.format_message(),
                secondary.format_message()
            )),
        }
    }

    fn recover_mid_undo_change(
        &mut self,
        changed_relative: &str,
        backend: &mut dyn UndoWriteBackend,
    ) -> FileIoResult<TurnUndoResult> {
        self.rollback_with(backend)?;
        let refreshed = build_plan_sync(&self.plan_req)?;
        let refreshed_changed =
            diff_file_digests(&self.expected_digests, &refreshed.preview.file_digests);
        let changed_paths = if refreshed_changed.is_empty() {
            vec![changed_relative.to_owned()]
        } else {
            refreshed_changed
        };
        Ok(TurnUndoResult::Stale {
            changed_paths,
            preview: refreshed.preview,
        })
    }

    /// Applies one planned write index with per-file TOCTOU digest revalidation.
    /// Rolls back earlier applied files automatically if a stale change or I/O error occurs.
    pub(crate) fn apply_step_with(
        &mut self,
        index: usize,
        backend: &mut dyn UndoWriteBackend,
    ) -> FileIoResult<Option<TurnUndoResult>> {
        let Some(write) = self.plan.writes.get(index) else {
            return Err(self.fail_and_rollback(
                backend,
                FileIoError::internal("Invalid turn undo write step index"),
            ));
        };
        if write.noop {
            return Ok(None);
        }

        let relative = write.relative.clone();
        let root_relative = write.root_relative.clone();
        let real_root = write.real_root.clone();
        let root_path_opt = self
            .plan
            .multi_root
            .then(|| write.root_path.clone())
            .flatten();
        let action = write.action;
        let original_digest = write.original_digest.clone();
        let original_mode = write.original_mode;
        let original_nlink = write.original_nlink;
        let write_bytes = write.write_bytes.clone();

        let step_result = (|| -> FileIoResult<Option<String>> {
            let recheck = resolve_safe_target(&real_root, &root_relative, self.platform)?;
            let (target_path, target_exists, target_info) = match recheck {
                TargetCheck::Ok {
                    target_path,
                    exists,
                    info,
                } => (target_path, exists, info),
                TargetCheck::Blocked { reason } => {
                    return Err(FileIoError::internal(format!(
                        "Unsafe undo target ({}): {relative}",
                        reason.as_str()
                    )));
                }
            };

            let current = read_current_digest(
                &target_path,
                target_exists,
                target_info,
                &relative,
                root_path_opt.as_deref(),
                self.max_bytes,
            )?;
            if !same_file_digest(&original_digest, &current.digest) {
                return Ok(Some(relative.clone()));
            }

            match action {
                TurnUndoAction::Delete => {
                    match backend.unlink_file(&target_path) {
                        Ok(()) => {}
                        Err(err) if is_gone_io(&err) => return Ok(Some(relative.clone())),
                        Err(err) => return Err(FileIoError::from_os("unlink", &err)),
                    }
                    self.applied.push(RollbackRecord {
                        write_index: index,
                        created_dirs: Vec::new(),
                        final_path: target_path,
                        mode: None,
                        nlink: None,
                    });
                    self.deleted_files.push(relative.clone());
                    self.count_applied_root(index);
                }
                TurnUndoAction::Restore => {
                    let (parent_dir, created_dirs) =
                        ensure_safe_parent_dirs(&real_root, &root_relative, self.platform)?;
                    let final_path = join_path(
                        &parent_dir,
                        name_of(&root_relative),
                        self.platform.is_windows(),
                    );
                    let payload = write_bytes.as_deref().unwrap_or(&[]);
                    match backend.create_file_exclusive(&final_path, payload, self.platform, None) {
                        Ok(()) => {}
                        Err(err) if err.os_code() == Some("EEXIST") => {
                            remove_dirs_reverse(&created_dirs);
                            return Ok(Some(relative.clone()));
                        }
                        Err(err) => {
                            remove_dirs_reverse(&created_dirs);
                            return Err(err);
                        }
                    }
                    self.applied.push(RollbackRecord {
                        write_index: index,
                        created_dirs,
                        final_path,
                        mode: None,
                        nlink: None,
                    });
                    self.restored_files.push(relative.clone());
                    self.count_applied_root(index);
                }
                TurnUndoAction::Revert => {
                    let mode = current
                        .mode
                        .or_else(|| target_info.map(|m| m.mode))
                        .or(original_mode)
                        .unwrap_or(0o666);
                    let nlink = current
                        .nlink
                        .or_else(|| target_info.and_then(|m| m.nlink))
                        .or(original_nlink);
                    let payload = write_bytes.as_deref().unwrap_or(&[]);
                    backend.replace_file(
                        &target_path,
                        payload,
                        mode,
                        nlink,
                        self.platform,
                        self.max_bytes,
                    )?;
                    self.applied.push(RollbackRecord {
                        write_index: index,
                        created_dirs: Vec::new(),
                        final_path: target_path,
                        mode: Some(mode),
                        nlink,
                    });
                    self.reverted_files.push(relative.clone());
                    self.count_applied_root(index);
                }
            }
            Ok(None)
        })();

        match step_result {
            Ok(None) => Ok(None),
            Ok(Some(changed_rel)) => {
                let stale = self.recover_mid_undo_change(&changed_rel, backend)?;
                Ok(Some(stale))
            }
            Err(err) => Err(self.fail_and_rollback(backend, err)),
        }
    }

    pub(crate) fn finish(self) -> TurnUndoResult {
        let roots =
            (self.plan.multi_root && !self.applied_roots.is_empty()).then_some(self.applied_roots);
        TurnUndoResult::Applied {
            reverted_files: self.reverted_files,
            deleted_files: self.deleted_files,
            restored_files: self.restored_files,
            roots,
        }
    }
}

pub(crate) type BeforeWriteHook<'a> = &'a mut dyn FnMut(&str, usize) -> FileIoResult<()>;

pub(crate) fn apply_turn_undo_with(
    req: ApplyRequest,
    backend: &mut dyn UndoWriteBackend,
    mut before_write: Option<BeforeWriteHook<'_>>,
) -> FileIoResult<TurnUndoResult> {
    let mut state = match ApplySessionState::open(req)? {
        OpenApplyOutcome::Immediate(result) => return Ok(result),
        OpenApplyOutcome::Ready(state) => state,
    };

    let steps = state.steps();
    for step in steps {
        if let Some(hook) = before_write.as_deref_mut()
            && let Err(err) = hook(&step.relative, step.index)
        {
            return Err(state.fail_and_rollback(backend, err));
        }
        if let Some(stale) = state.apply_step_with(step.index, backend)? {
            return Ok(stale);
        }
    }

    Ok(state.finish())
}

pub(crate) fn apply_turn_undo_sync(req: ApplyRequest) -> FileIoResult<TurnUndoResult> {
    let mut backend = RealUndoWriteBackend;
    apply_turn_undo_with(req, &mut backend, None)
}

// ---------------------------------------------------------------------------
// AsyncTask & direct N-API exports
// ---------------------------------------------------------------------------

type UndoOperation<T> = Box<dyn FnOnce() -> FileIoResult<T> + Send>;

pub struct UndoTask<T: Send + 'static> {
    work: Option<UndoOperation<T>>,
}

impl<T: Send + ToNapiValue + TypeName + 'static> UndoTask<T> {
    fn run<F>(work: F) -> AsyncTask<Self>
    where
        F: FnOnce() -> FileIoResult<T> + Send + 'static,
    {
        AsyncTask::new(Self {
            work: Some(Box::new(work)),
        })
    }
}

impl<T: Send + ToNapiValue + TypeName + 'static> Task for UndoTask<T> {
    type Output = FileIoResult<T>;
    type JsValue = T;

    fn compute(&mut self) -> Result<Self::Output> {
        let Some(work) = self.work.take() else {
            return Ok(Err(FileIoError::internal("turn undo task executed twice")));
        };
        Ok(work())
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        output.map_err(|err| to_napi_error(&env, err))
    }
}

fn parse_json<T: for<'de> Deserialize<'de>>(raw: &str, label: &str) -> FileIoResult<T> {
    serde_json::from_str(raw).map_err(|_| FileIoError::internal(format!("Invalid {label} input")))
}

fn encode_json<T: Serialize>(value: &T, label: &str) -> FileIoResult<String> {
    serde_json::to_string(value)
        .map_err(|_| FileIoError::internal(format!("Could not encode {label} result")))
}

#[napi]
pub struct NativeTurnUndoSession {
    inner: Arc<Mutex<Option<ApplySessionState>>>,
    immediate_json: Option<String>,
    steps_json: String,
}

#[napi]
impl NativeTurnUndoSession {
    #[napi]
    pub fn immediate_result(&self) -> Option<String> {
        self.immediate_json.clone()
    }

    #[napi]
    pub fn steps(&self) -> String {
        self.steps_json.clone()
    }

    #[napi]
    pub fn apply_step(&self, index: u32) -> AsyncTask<UndoTask<Option<String>>> {
        let inner = Arc::clone(&self.inner);
        UndoTask::run(move || {
            let mut guard = inner
                .lock()
                .map_err(|_| FileIoError::internal("Turn undo session lock poisoned"))?;
            let Some(state) = guard.as_mut() else {
                return Err(FileIoError::internal("Turn undo session is already closed"));
            };
            let mut backend = RealUndoWriteBackend;
            match state.apply_step_with(index as usize, &mut backend) {
                Ok(None) => Ok(None),
                Ok(Some(stale)) => {
                    *guard = None;
                    Ok(Some(encode_json(&stale, "turn undo apply")?))
                }
                Err(err) => {
                    *guard = None;
                    Err(err)
                }
            }
        })
    }

    #[napi]
    pub fn rollback(&self) -> AsyncTask<UndoTask<()>> {
        let inner = Arc::clone(&self.inner);
        UndoTask::run(move || {
            let mut guard = inner
                .lock()
                .map_err(|_| FileIoError::internal("Turn undo session lock poisoned"))?;
            if let Some(mut state) = guard.take() {
                let mut backend = RealUndoWriteBackend;
                state.rollback_with(&mut backend)?;
            }
            Ok(())
        })
    }

    #[napi]
    pub fn finish(&self) -> AsyncTask<UndoTask<String>> {
        let inner = Arc::clone(&self.inner);
        UndoTask::run(move || {
            let mut guard = inner
                .lock()
                .map_err(|_| FileIoError::internal("Turn undo session lock poisoned"))?;
            let Some(state) = guard.take() else {
                return Err(FileIoError::internal("Turn undo session is already closed"));
            };
            encode_json(&state.finish(), "turn undo apply")
        })
    }
}

pub struct UndoOpenApplyTask {
    input_json: String,
}

impl Task for UndoOpenApplyTask {
    type Output = FileIoResult<NativeTurnUndoSession>;
    type JsValue = NativeTurnUndoSession;

    fn compute(&mut self) -> Result<Self::Output> {
        let work = || -> FileIoResult<NativeTurnUndoSession> {
            let req: ApplyRequest = parse_json(&self.input_json, "turn undo apply")?;
            match ApplySessionState::open(req)? {
                OpenApplyOutcome::Immediate(result) => Ok(NativeTurnUndoSession {
                    inner: Arc::new(Mutex::new(None)),
                    immediate_json: Some(encode_json(&result, "turn undo apply")?),
                    steps_json: "[]".to_owned(),
                }),
                OpenApplyOutcome::Ready(state) => {
                    let steps_json = encode_json(&state.steps(), "turn undo steps")?;
                    Ok(NativeTurnUndoSession {
                        inner: Arc::new(Mutex::new(Some(*state))),
                        immediate_json: None,
                        steps_json,
                    })
                }
            }
        };
        Ok(work())
    }

    fn resolve(&mut self, env: Env, output: Self::Output) -> Result<Self::JsValue> {
        output.map_err(|err| to_napi_error(&env, err))
    }
}

#[napi]
pub fn turn_undo_collect_ops(input_json: String) -> Result<String> {
    let req: CollectOpsRequest = parse_json(&input_json, "turn undo collect")
        .map_err(|err| Error::from_reason(err.format_message()))?;
    let collected =
        collect_turn_file_ops_sync(&req).map_err(|err| Error::from_reason(err.format_message()))?;
    encode_json(&collected, "turn undo collect")
        .map_err(|err| Error::from_reason(err.format_message()))
}

#[napi]
pub fn turn_undo_diff_digests(expected_json: String, actual_json: String) -> Result<Vec<String>> {
    let expected: Vec<TurnUndoFileDigest> = parse_json(&expected_json, "turn undo digests")
        .map_err(|err| Error::from_reason(err.format_message()))?;
    let actual: Vec<TurnUndoFileDigest> = parse_json(&actual_json, "turn undo digests")
        .map_err(|err| Error::from_reason(err.format_message()))?;
    Ok(diff_file_digests(&expected, &actual))
}

#[napi]
pub fn turn_undo_preview(input_json: String) -> AsyncTask<UndoTask<String>> {
    UndoTask::run(move || {
        let req: PlanRequest = parse_json(&input_json, "turn undo preview")?;
        let plan = build_plan_sync(&req)?;
        encode_json(&plan.preview, "turn undo preview")
    })
}

#[napi]
pub fn turn_undo_apply(input_json: String) -> AsyncTask<UndoTask<String>> {
    UndoTask::run(move || {
        let req: ApplyRequest = parse_json(&input_json, "turn undo apply")?;
        let result = apply_turn_undo_sync(req)?;
        encode_json(&result, "turn undo apply")
    })
}

#[napi]
pub fn turn_undo_open_apply(input_json: String) -> AsyncTask<UndoOpenApplyTask> {
    AsyncTask::new(UndoOpenApplyTask { input_json })
}

#[cfg(test)]
mod tests {
    use super::super::TurnUndoReason;
    use super::super::plan::{TurnDiffInput, TurnUndoFileStatus};
    use super::*;
    use crate::file_io::platform::write_once_at;
    use crate::file_io::write::{InPlaceFileOps, write_in_place_with};
    use std::fs::{File, OpenOptions};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestWorkspace {
        base: PathBuf,
        root: PathBuf,
    }

    impl TestWorkspace {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let raw = std::env::temp_dir().join(format!(
                "kettu-undo-test-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&raw).unwrap();
            let base =
                PathBuf::from(canonicalize_strip(raw.to_str().unwrap(), host_platform()).unwrap());
            let root = base.join("ws");
            fs::create_dir_all(&root).unwrap();
            Self { base, root }
        }

        fn root_str(&self) -> &str {
            self.root.to_str().unwrap()
        }

        fn join(&self, name: &str) -> PathBuf {
            self.root.join(name)
        }
    }

    impl Drop for TestWorkspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    fn host_platform() -> PlatformKind {
        if cfg!(windows) {
            PlatformKind::Win32
        } else if cfg!(target_os = "macos") {
            PlatformKind::Darwin
        } else {
            PlatformKind::Linux
        }
    }

    fn host_platform_str() -> String {
        match host_platform() {
            PlatformKind::Win32 => "win32".to_owned(),
            PlatformKind::Darwin => "darwin".to_owned(),
            PlatformKind::Linux => "linux".to_owned(),
        }
    }

    fn edit_entry(path: &Path, old_text: &str, new_text: &str) -> TurnEntryInput {
        TurnEntryInput {
            tool_kind: "edit".to_owned(),
            raw_input: None,
            diffs: vec![TurnDiffInput {
                path: path.to_string_lossy().into_owned(),
                old_text: Some(old_text.to_owned()),
                new_text: new_text.to_owned(),
                old_start: None,
                new_start: None,
                at_start: None,
                at_end: None,
                hunks: None,
            }],
            location_paths: Vec::new(),
        }
    }

    fn create_entry(path: &Path, new_text: &str) -> TurnEntryInput {
        TurnEntryInput {
            tool_kind: "edit".to_owned(),
            raw_input: None,
            diffs: vec![TurnDiffInput {
                path: path.to_string_lossy().into_owned(),
                old_text: None,
                new_text: new_text.to_owned(),
                old_start: None,
                new_start: None,
                at_start: None,
                at_end: None,
                hunks: None,
            }],
            location_paths: Vec::new(),
        }
    }

    fn delete_entry(path: &Path, old_text: &str) -> TurnEntryInput {
        TurnEntryInput {
            tool_kind: "delete".to_owned(),
            raw_input: None,
            diffs: vec![TurnDiffInput {
                path: path.to_string_lossy().into_owned(),
                old_text: Some(old_text.to_owned()),
                new_text: String::new(),
                old_start: None,
                new_start: None,
                at_start: None,
                at_end: None,
                hunks: None,
            }],
            location_paths: Vec::new(),
        }
    }

    fn os_errno(code: &str) -> io::Error {
        #[cfg(unix)]
        {
            let raw = match code {
                "ENOSPC" => libc::ENOSPC,
                "EACCES" => libc::EACCES,
                "EPERM" => libc::EPERM,
                _ => libc::EIO,
            };
            io::Error::from_raw_os_error(raw)
        }
        #[cfg(windows)]
        {
            let raw = match code {
                "ENOSPC" => 112,
                "EACCES" => 5,
                "EPERM" => 1314,
                _ => 1117,
            };
            io::Error::from_raw_os_error(raw)
        }
        #[cfg(not(any(unix, windows)))]
        {
            io::Error::other(code)
        }
    }

    type WriteFn = Box<dyn FnMut(&str, usize, u64, &[u8], &File) -> io::Result<usize>>;
    type TruncateFn = Box<dyn FnMut(&str, u64, &File) -> io::Result<()>>;
    type SyncFn = Box<dyn FnMut(&str, usize, &File) -> io::Result<()>>;
    type StatFn = Box<dyn FnMut(&str, usize, &File) -> io::Result<u64>>;
    type OpenFn = Box<dyn FnMut(&str)>;

    struct FaultInPlaceBackend {
        chunk_limit: Option<usize>,
        events: Vec<String>,
        chunks_written: Vec<usize>,
        read_bytes_total: usize,
        write_calls: usize,
        stat_calls: usize,
        sync_calls: usize,
        on_open: OpenFn,
        on_write: WriteFn,
        on_truncate: TruncateFn,
        on_sync: SyncFn,
        on_stat: StatFn,
    }

    impl FaultInPlaceBackend {
        fn new() -> Self {
            Self {
                chunk_limit: None,
                events: Vec::new(),
                chunks_written: Vec::new(),
                read_bytes_total: 0,
                write_calls: 0,
                stat_calls: 0,
                sync_calls: 0,
                on_open: Box::new(|_| {}),
                on_write: Box::new(|_, _, offset, data, file| write_once_at(file, data, offset)),
                on_truncate: Box::new(|_, len, file| file.set_len(len)),
                on_sync: Box::new(|_, _, file| file.sync_all()),
                on_stat: Box::new(|_, _, file| Ok(file.metadata()?.len())),
            }
        }
    }

    struct BoundFaultHandle<'a> {
        target: &'a str,
        file: &'a File,
        backend: &'a mut FaultInPlaceBackend,
    }

    impl InPlaceFileOps for BoundFaultHandle<'_> {
        fn file_len(&mut self) -> io::Result<u64> {
            self.backend.stat_calls += 1;
            (self.backend.on_stat)(self.target, self.backend.stat_calls, self.file)
        }

        fn read_at(&mut self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let bytes = read_bytes_at(self.file, offset, len)?;
            self.backend.read_bytes_total += bytes.len();
            Ok(bytes)
        }

        fn write_once(&mut self, offset: u64, data: &[u8]) -> io::Result<usize> {
            self.backend.write_calls += 1;
            let slice = match self.backend.chunk_limit {
                Some(cap) => &data[..data.len().min(cap)],
                None => data,
            };
            let n = (self.backend.on_write)(
                self.target,
                self.backend.write_calls,
                offset,
                slice,
                self.file,
            )?;
            self.backend.chunks_written.push(n);
            self.backend.events.push(format!("write:{n}@{offset}"));
            Ok(n)
        }

        fn truncate(&mut self, len: u64) -> io::Result<()> {
            self.backend.events.push(format!("truncate:{len}"));
            (self.backend.on_truncate)(self.target, len, self.file)
        }

        fn sync_all(&mut self) -> io::Result<()> {
            self.backend.sync_calls += 1;
            self.backend.events.push("sync".to_owned());
            (self.backend.on_sync)(self.target, self.backend.sync_calls, self.file)
        }
    }

    impl UndoWriteBackend for FaultInPlaceBackend {
        fn replace_file(
            &mut self,
            target_path: &str,
            bytes: &[u8],
            mode: u32,
            nlink: Option<u64>,
            platform: PlatformKind,
            max_backup_bytes: u64,
        ) -> FileIoResult<()> {
            if should_write_in_place(nlink) {
                (self.on_open)(target_path);
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(target_path)
                    .map_err(|err| FileIoError::from_os("open", &err))?;
                let meta = fstat_file(&file).map_err(|err| FileIoError::from_os("fstat", &err))?;
                if meta.kind != EntryKind::File {
                    return Err(FileIoError::internal("not regular file"));
                }
                let mut handle = BoundFaultHandle {
                    target: target_path,
                    file: &file,
                    backend: self,
                };
                write_in_place_with(&mut handle, bytes, max_backup_bytes)?;
                Ok(())
            } else {
                replace_atomic(target_path, bytes, mode, max_backup_bytes, platform)?;
                Ok(())
            }
        }

        fn create_file_exclusive(
            &mut self,
            target_path: &str,
            bytes: &[u8],
            platform: PlatformKind,
            mode: Option<u32>,
        ) -> FileIoResult<()> {
            create_file_exclusive_real(target_path, bytes, platform, mode)
        }

        fn unlink_file(&mut self, target_path: &str) -> io::Result<()> {
            fs::remove_file(Path::new(target_path))
        }
    }

    fn plan_for(
        ws: &TestWorkspace,
        entries: Vec<TurnEntryInput>,
        max_bytes: Option<f64>,
    ) -> InternalPlan {
        build_plan_sync(&PlanRequest {
            work_root: ws.root_str().to_owned(),
            additional_roots: Vec::new(),
            entries,
            platform: host_platform_str(),
            already_undone: false,
            max_bytes,
        })
        .unwrap()
    }

    fn apply_req(
        ws: &TestWorkspace,
        entries: Vec<TurnEntryInput>,
        digests: Vec<TurnUndoFileDigest>,
        max_bytes: Option<f64>,
    ) -> ApplyRequest {
        ApplyRequest {
            work_root: ws.root_str().to_owned(),
            additional_roots: Vec::new(),
            entries,
            expected_digests: digests,
            platform: host_platform_str(),
            already_undone: false,
            max_bytes,
        }
    }

    #[test]
    fn in_place_chunked_writes_resize_and_empty_preserve_hardlink_inode() {
        let ws = TestWorkspace::new("inplace-chunked");
        let path_a = ws.join("a.ts");
        let path_b = ws.join("b.ts");
        fs::write(&path_a, "old").unwrap();
        fs::hard_link(&path_a, &path_b).unwrap();

        let before_a = stat_path(&path_a).unwrap();
        let before_b = stat_path(&path_b).unwrap();
        assert_eq!(before_a.file_id, before_b.file_id);
        assert_eq!(before_a.nlink, Some(2));

        // 1. Growing 3+3+2 short writes without pre-truncating.
        let entries = vec![edit_entry(&path_a, "abcdefgh", "old")];
        let preview = plan_for(&ws, entries.clone(), None).preview;
        assert!(preview.can_apply);

        let mut backend = FaultInPlaceBackend::new();
        backend.chunk_limit = Some(3);
        let result = apply_turn_undo_with(
            apply_req(&ws, entries, preview.file_digests, None),
            &mut backend,
            None,
        )
        .unwrap();
        assert_eq!(
            result,
            TurnUndoResult::Applied {
                reverted_files: vec!["a.ts".to_owned()],
                deleted_files: Vec::new(),
                restored_files: Vec::new(),
                roots: None,
            }
        );
        assert_eq!(backend.chunks_written, vec![3, 3, 2]);
        assert_eq!(
            backend.events,
            vec!["write:3@0", "write:3@3", "write:2@6", "truncate:8", "sync"]
        );
        assert_eq!(fs::read_to_string(&path_a).unwrap(), "abcdefgh");
        assert_eq!(fs::read_to_string(&path_b).unwrap(), "abcdefgh");
        assert_eq!(stat_path(&path_a).unwrap().file_id, before_a.file_id);
        assert_eq!(stat_path(&path_a).unwrap().nlink, Some(2));

        // 2. Long -> short (1-byte chunks).
        let shrink_entries = vec![edit_entry(&path_a, "xy\n", "abcdefgh")];
        let shrink_preview = plan_for(&ws, shrink_entries.clone(), None).preview;
        let mut shrink_backend = FaultInPlaceBackend::new();
        shrink_backend.chunk_limit = Some(1);
        let shrink_res = apply_turn_undo_with(
            apply_req(&ws, shrink_entries, shrink_preview.file_digests, None),
            &mut shrink_backend,
            None,
        )
        .unwrap();
        assert!(matches!(shrink_res, TurnUndoResult::Applied { .. }));
        assert_eq!(shrink_backend.chunks_written, vec![1, 1, 1]);
        assert_eq!(fs::read_to_string(&path_a).unwrap(), "xy\n");
        assert_eq!(fs::read_to_string(&path_b).unwrap(), "xy\n");
        assert_eq!(stat_path(&path_a).unwrap().file_id, before_a.file_id);

        // 3. Non-empty -> empty.
        let empty_entries = vec![edit_entry(&path_a, "", "xy\n")];
        let empty_preview = plan_for(&ws, empty_entries.clone(), None).preview;
        let mut empty_backend = FaultInPlaceBackend::new();
        let empty_res = apply_turn_undo_with(
            apply_req(&ws, empty_entries, empty_preview.file_digests, None),
            &mut empty_backend,
            None,
        )
        .unwrap();
        assert!(matches!(empty_res, TurnUndoResult::Applied { .. }));
        assert_eq!(empty_backend.events, vec!["truncate:0", "sync"]);
        assert_eq!(fs::read_to_string(&path_a).unwrap(), "");
        assert_eq!(fs::read_to_string(&path_b).unwrap(), "");
        assert_eq!(stat_path(&path_a).unwrap().file_id, before_a.file_id);

        // 4. Empty -> non-empty (4-byte chunks).
        let grow_entries = vec![edit_entry(&path_a, "restored-body\n", "")];
        let grow_preview = plan_for(&ws, grow_entries.clone(), None).preview;
        let mut grow_backend = FaultInPlaceBackend::new();
        grow_backend.chunk_limit = Some(4);
        let grow_res = apply_turn_undo_with(
            apply_req(&ws, grow_entries, grow_preview.file_digests, None),
            &mut grow_backend,
            None,
        )
        .unwrap();
        assert!(matches!(grow_res, TurnUndoResult::Applied { .. }));
        assert_eq!(grow_backend.chunks_written, vec![4, 4, 4, 2]);
        assert_eq!(fs::read_to_string(&path_a).unwrap(), "restored-body\n");
        assert_eq!(fs::read_to_string(&path_b).unwrap(), "restored-body\n");
        assert_eq!(stat_path(&path_a).unwrap().file_id, before_a.file_id);
    }

    #[test]
    fn in_place_faults_rollback_both_failing_and_earlier_hardlinked_files_without_masking_error() {
        let ws = TestWorkspace::new("inplace-multi-fault");
        let first_a = ws.join("first-a.ts");
        let first_b = ws.join("first-b.ts");
        let second_a = ws.join("second-a.ts");
        let second_b = ws.join("second-b.ts");
        fs::write(&first_a, "first-after\n").unwrap();
        fs::hard_link(&first_a, &first_b).unwrap();
        fs::write(&second_a, "second-after-original\n").unwrap();
        fs::hard_link(&second_a, &second_b).unwrap();

        let first_id = stat_path(&first_a).unwrap().file_id;
        let second_id = stat_path(&second_a).unwrap().file_id;

        let entries = vec![
            edit_entry(&first_a, "first-before\n", "first-after\n"),
            edit_entry(&second_a, "second-before\n", "second-after-original\n"),
        ];
        let preview = plan_for(&ws, entries.clone(), None).preview;
        assert!(preview.can_apply);

        let mut second_calls = 0usize;
        let mut backend = FaultInPlaceBackend::new();
        backend.chunk_limit = Some(3);
        backend.on_write = Box::new(move |target, _call, offset, data, file| {
            if target.ends_with("second-a.ts") {
                second_calls += 1;
                if second_calls == 2 {
                    return Err(os_errno("ENOSPC"));
                }
            }
            write_once_at(file, data, offset)
        });

        let err = apply_turn_undo_with(
            apply_req(&ws, entries.clone(), preview.file_digests.clone(), None),
            &mut backend,
            None,
        )
        .unwrap_err();
        assert_eq!(err.os_code(), Some("ENOSPC"));
        assert_eq!(fs::read_to_string(&first_a).unwrap(), "first-after\n");
        assert_eq!(fs::read_to_string(&first_b).unwrap(), "first-after\n");
        assert_eq!(
            fs::read_to_string(&second_a).unwrap(),
            "second-after-original\n"
        );
        assert_eq!(
            fs::read_to_string(&second_b).unwrap(),
            "second-after-original\n"
        );
        assert_eq!(stat_path(&first_a).unwrap().file_id, first_id);
        assert_eq!(stat_path(&second_a).unwrap().file_id, second_id);

        // Retry succeeds once the transient fault clears.
        let retried =
            apply_turn_undo_sync(apply_req(&ws, entries, preview.file_digests, None)).unwrap();
        assert!(matches!(retried, TurnUndoResult::Applied { .. }));
        assert_eq!(fs::read_to_string(&first_b).unwrap(), "first-before\n");
        assert_eq!(fs::read_to_string(&second_b).unwrap(), "second-before\n");

        // Persistent rollback EIO must not mask the original ENOSPC save error.
        let reverse_entries = vec![edit_entry(&second_a, "next-version\n", "second-before\n")];
        let reverse_preview = plan_for(&ws, reverse_entries.clone(), None).preview;
        let mut fail_backend = FaultInPlaceBackend::new();
        fail_backend.chunk_limit = Some(3);
        fail_backend.on_write = Box::new(|_target, call, offset, data, file| {
            if call == 1 {
                return write_once_at(file, data, offset);
            }
            if call == 2 {
                return Err(os_errno("ENOSPC"));
            }
            Err(os_errno("EIO"))
        });
        let err = apply_turn_undo_with(
            apply_req(&ws, reverse_entries, reverse_preview.file_digests, None),
            &mut fail_backend,
            None,
        )
        .unwrap_err();
        assert_eq!(err.os_code(), Some("ENOSPC"));
    }

    #[test]
    fn in_place_zero_progress_sync_truncate_size_mismatch_and_bounded_backup_rollback() {
        let ws = TestWorkspace::new("inplace-edge-faults");

        // 1. Zero-progress and out-of-range bytesWritten.
        let zero_a = ws.join("zero-a.ts");
        let zero_b = ws.join("zero-b.ts");
        fs::write(&zero_a, "original-data").unwrap();
        fs::hard_link(&zero_a, &zero_b).unwrap();
        let zero_entries = vec![edit_entry(&zero_a, "abcdefgh", "original-data")];
        let zero_preview = plan_for(&ws, zero_entries.clone(), None).preview;

        let mut zero_backend = FaultInPlaceBackend::new();
        zero_backend.chunk_limit = Some(3);
        zero_backend.on_write = Box::new(|_, call, offset, data, file| {
            if call == 2 {
                return Ok(0);
            }
            write_once_at(file, data, offset)
        });
        let err = apply_turn_undo_with(
            apply_req(
                &ws,
                zero_entries.clone(),
                zero_preview.file_digests.clone(),
                None,
            ),
            &mut zero_backend,
            None,
        )
        .unwrap_err();
        assert!(err.format_message().to_lowercase().contains("no progress"));
        assert_eq!(fs::read_to_string(&zero_b).unwrap(), "original-data");

        let mut oob_backend = FaultInPlaceBackend::new();
        oob_backend.chunk_limit = Some(3);
        oob_backend.on_write = Box::new(|_, call, offset, data, file| {
            if call == 2 {
                return Ok(data.len() + 10);
            }
            write_once_at(file, data, offset)
        });
        let err = apply_turn_undo_with(
            apply_req(&ws, zero_entries, zero_preview.file_digests, None),
            &mut oob_backend,
            None,
        )
        .unwrap_err();
        assert!(err.format_message().contains("Invalid bytesWritten"));
        assert_eq!(fs::read_to_string(&zero_b).unwrap(), "original-data");

        // 2. Sync failure after truncate on shorter overwrite restores full original.
        let short_a = ws.join("short-a.ts");
        let short_b = ws.join("short-b.ts");
        fs::write(&short_a, "abcdefgh").unwrap();
        fs::hard_link(&short_a, &short_b).unwrap();
        let short_entries = vec![edit_entry(&short_a, "xy", "abcdefgh")];
        let short_preview = plan_for(&ws, short_entries.clone(), None).preview;
        let mut sync_backend = FaultInPlaceBackend::new();
        sync_backend.on_sync = Box::new(|_, call, file| {
            if call == 1 {
                return Err(os_errno("EIO"));
            }
            file.sync_all()
        });
        let err = apply_turn_undo_with(
            apply_req(&ws, short_entries, short_preview.file_digests, None),
            &mut sync_backend,
            None,
        )
        .unwrap_err();
        assert_eq!(err.os_code(), Some("EIO"));
        assert_eq!(fs::read_to_string(&short_b).unwrap(), "abcdefgh");

        // 3. Truncate failure restores original content.
        let trunc_a = ws.join("trunc-a.ts");
        let trunc_b = ws.join("trunc-b.ts");
        fs::write(&trunc_a, "abcdefgh").unwrap();
        fs::hard_link(&trunc_a, &trunc_b).unwrap();
        let trunc_entries = vec![edit_entry(&trunc_a, "xy", "abcdefgh")];
        let trunc_preview = plan_for(&ws, trunc_entries.clone(), None).preview;
        let mut trunc_backend = FaultInPlaceBackend::new();
        trunc_backend.on_truncate = Box::new(|_, _, _| Err(os_errno("EIO")));
        let err = apply_turn_undo_with(
            apply_req(&ws, trunc_entries, trunc_preview.file_digests, None),
            &mut trunc_backend,
            None,
        )
        .unwrap_err();
        assert_eq!(err.os_code(), Some("EIO"));
        assert_eq!(fs::read_to_string(&trunc_b).unwrap(), "abcdefgh");

        // 4. Post-sync size mismatch rolls back original.
        let mis_a = ws.join("mis-a.ts");
        let mis_b = ws.join("mis-b.ts");
        fs::write(&mis_a, "original").unwrap();
        fs::hard_link(&mis_a, &mis_b).unwrap();
        let mis_entries = vec![edit_entry(&mis_a, "abcdefgh", "original")];
        let mis_preview = plan_for(&ws, mis_entries.clone(), None).preview;
        let mut mis_backend = FaultInPlaceBackend::new();
        mis_backend.on_stat = Box::new(|_, call, file| {
            if call == 2 {
                return Ok(3);
            }
            Ok(file.metadata()?.len())
        });
        let err = apply_turn_undo_with(
            apply_req(&ws, mis_entries, mis_preview.file_digests, None),
            &mut mis_backend,
            None,
        )
        .unwrap_err();
        assert!(
            err.format_message()
                .to_lowercase()
                .contains("size mismatch")
        );
        assert_eq!(fs::read_to_string(&mis_b).unwrap(), "original");

        // 5. Bounded backup when target grows past max_bytes right before in-place open.
        let big_a = ws.join("big-a.ts");
        let big_b = ws.join("big-b.ts");
        fs::write(&big_a, "after-turn").unwrap();
        fs::hard_link(&big_a, &big_b).unwrap();
        let big_entries = vec![edit_entry(&big_a, "old", "after-turn")];
        let big_preview = plan_for(&ws, big_entries.clone(), Some(16.0)).preview;
        assert!(big_preview.can_apply);

        let oversized = "0123456789abcdefghijklmnopqrstuvwxyzABCD";
        let big_path_clone = big_a.clone();
        let mut big_backend = FaultInPlaceBackend::new();
        big_backend.chunk_limit = Some(1);
        big_backend.on_open = Box::new(move |_| {
            fs::write(&big_path_clone, oversized).unwrap();
        });
        big_backend.on_write = Box::new(|_, call, offset, data, file| {
            if call == 2 {
                return Err(os_errno("EIO"));
            }
            write_once_at(file, data, offset)
        });
        let err = apply_turn_undo_with(
            apply_req(&ws, big_entries, big_preview.file_digests, Some(16.0)),
            &mut big_backend,
            None,
        )
        .unwrap_err();
        assert_eq!(err.os_code(), Some("EIO"));
        // Only the 3-byte overwritten prefix was buffered, never the 40-byte file.
        assert_eq!(big_backend.read_bytes_total, 3);
        assert_eq!(fs::read_to_string(&big_a).unwrap(), oversized);
        assert_eq!(fs::read_to_string(&big_b).unwrap(), oversized);
    }

    #[test]
    fn binary_invalid_utf8_too_large_directory_in_way_and_missing_workspace_are_handled() {
        let ws = TestWorkspace::new("snapshot-guards");
        let bin = ws.join("bin.dat");
        let invalid_utf8 = ws.join("bad.txt");
        let big = ws.join("big.txt");
        let dir_in_way = ws.join("folder");
        fs::write(&bin, [0x61, 0x00, 0x62]).unwrap();
        fs::write(&invalid_utf8, [0x61, 0xff, 0x62]).unwrap();
        fs::write(&big, "0123456789abcdef0123").unwrap();
        fs::create_dir(&dir_in_way).unwrap();

        let entries = vec![
            edit_entry(&bin, "a", "b"),
            edit_entry(&invalid_utf8, "a", "b"),
            edit_entry(&big, "a", "b"),
            edit_entry(&dir_in_way, "a", "b"),
        ];
        let preview = plan_for(&ws, entries, Some(16.0)).preview;
        assert!(!preview.can_apply);
        let summary: Vec<(&str, TurnUndoFileStatus, Option<TurnUndoReason>)> = preview
            .affected_files
            .iter()
            .map(|f| (f.path.as_str(), f.status, f.reason))
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "bin.dat",
                    TurnUndoFileStatus::Unsupported,
                    Some(TurnUndoReason::BinaryOrUnreadable)
                ),
                (
                    "bad.txt",
                    TurnUndoFileStatus::Unsupported,
                    Some(TurnUndoReason::BinaryOrUnreadable)
                ),
                (
                    "big.txt",
                    TurnUndoFileStatus::Unsupported,
                    Some(TurnUndoReason::TooLarge)
                ),
                (
                    "folder",
                    TurnUndoFileStatus::Conflict,
                    Some(TurnUndoReason::DirectoryInWay)
                ),
            ]
        );
        // Binary/unreadable retains sha256; too_large has null sha256 and exact size.
        assert!(preview.file_digests[0].sha256.is_some());
        assert_eq!(preview.file_digests[2].sha256, None);
        assert_eq!(preview.file_digests[2].size, Some(20));

        // Missing work_root surfaces ENOENT so host maps it to notFound.
        let missing = ws.base.join("does-not-exist");
        let err = build_plan_sync(&PlanRequest {
            work_root: missing.to_string_lossy().into_owned(),
            additional_roots: Vec::new(),
            entries: Vec::new(),
            platform: host_platform_str(),
            already_undone: false,
            max_bytes: None,
        })
        .unwrap_err();
        assert_eq!(err.os_code(), Some("ENOENT"));
    }

    #[test]
    fn rollback_continues_after_a_replaced_target_and_reports_both_errors() {
        let ws = TestWorkspace::new("rollback-failure");
        let mut entries = Vec::new();
        for name in ["a", "b", "c"] {
            let path = ws.join(name);
            fs::write(&path, "after").unwrap();
            entries.push(edit_entry(&path, "before", "after"));
        }
        let plan = plan_for(&ws, entries.clone(), None);
        let mut hook = |relative: &str, _index: usize| -> FileIoResult<()> {
            if relative == "c" {
                fs::remove_file(ws.join("b")).unwrap();
                fs::create_dir(ws.join("b")).unwrap();
                return Err(FileIoError::internal("injected failure"));
            }
            Ok(())
        };
        let err = apply_turn_undo_with(
            apply_req(&ws, entries, plan.preview.file_digests, None),
            &mut RealUndoWriteBackend,
            Some(&mut hook),
        )
        .unwrap_err();
        assert!(err.format_message().contains("injected failure"));
        assert!(err.format_message().contains("Undo rollback incomplete"));
        assert!(ws.join("b").is_dir());
        assert_eq!(fs::read(ws.join("a")).unwrap(), b"after");
        assert_eq!(fs::read(ws.join("c")).unwrap(), b"after");
    }

    #[test]
    fn restore_cleanup_conditional_rollback_and_crlf_preservation() {
        let ws = TestWorkspace::new("restore-and-rollback");
        let crlf_file = ws.join("win.ts");
        let restored = ws.join("nested/deep/restored.ts");
        let created = ws.join("created.ts");
        let third = ws.join("third.ts");

        fs::write(&crlf_file, "a = 1\r\nb = 2\r\n").unwrap();
        fs::write(&created, "temp-created\n").unwrap();
        fs::write(&third, "third-after\n").unwrap();

        let entries = vec![
            edit_entry(&crlf_file, "b = 1", "b = 2"),
            delete_entry(&restored, "restored-body\n"),
            create_entry(&created, "temp-created\n"),
            edit_entry(&third, "third-before\n", "third-after\n"),
        ];
        let preview = plan_for(&ws, entries.clone(), None).preview;
        assert!(preview.can_apply);

        // Mutate third.ts right before it is written, and externally modify crlf_file after it was reverted.
        let crlf_clone = crlf_file.clone();
        let third_clone = third.clone();
        let mut backend = RealUndoWriteBackend;
        let mut hook = |relative: &str, _index: usize| -> FileIoResult<()> {
            if relative == "third.ts" {
                fs::write(&crlf_clone, "external-override\r\n").unwrap();
                fs::write(&third_clone, "concurrent-third\n").unwrap();
            }
            Ok(())
        };
        let stale = apply_turn_undo_with(
            apply_req(&ws, entries, preview.file_digests, None),
            &mut backend,
            Some(&mut hook),
        )
        .unwrap();
        match stale {
            TurnUndoResult::Stale { changed_paths, .. } => {
                assert_eq!(changed_paths, vec!["third.ts", "win.ts"]);
            }
            other => panic!("expected stale, got {other:?}"),
        }
        // External override on win.ts is preserved; restored file & created nested dirs are cleaned up;
        // deleted created.ts is restored.
        assert_eq!(
            fs::read_to_string(&crlf_file).unwrap(),
            "external-override\r\n"
        );
        assert!(!restored.exists());
        assert!(!ws.join("nested").exists());
        assert_eq!(fs::read_to_string(&created).unwrap(), "temp-created\n");
        assert_eq!(fs::read_to_string(&third).unwrap(), "concurrent-third\n");
    }

    #[test]
    fn internal_dir_symlink_is_allowed_while_escaping_broken_and_file_symlinks_are_blocked() {
        let ws = TestWorkspace::new("symlinks");
        let outside = ws.base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let outside_file = outside.join("secret.txt");
        fs::write(&outside_file, "secret-after\n").unwrap();

        let real_sub = ws.join("real-sub");
        fs::create_dir_all(&real_sub).unwrap();
        let inner_file = real_sub.join("inside.ts");
        fs::write(&inner_file, "const v = 2\n").unwrap();

        let internal_link = ws.join("alias-sub");
        let escape_link = ws.join("escape-sub");
        let broken_link = ws.join("broken-sub");
        let file_link = ws.join("file-link.ts");

        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&real_sub, &internal_link).is_ok()
            && std::os::unix::fs::symlink(&outside, &escape_link).is_ok()
            && std::os::unix::fs::symlink(ws.join("nonexistent-target"), &broken_link).is_ok()
            && std::os::unix::fs::symlink(&outside_file, &file_link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&real_sub, &internal_link).is_ok()
            && std::os::windows::fs::symlink_dir(&outside, &escape_link).is_ok()
            && std::os::windows::fs::symlink_dir(ws.join("nonexistent-target"), &broken_link)
                .is_ok()
            && std::os::windows::fs::symlink_file(&outside_file, &file_link).is_ok();
        #[cfg(not(any(unix, windows)))]
        let linked = false;

        if !linked {
            return;
        }

        // Internal directory symlink within the workspace can be safely undone.
        let ok_entries = vec![edit_entry(
            &internal_link.join("inside.ts"),
            "const v = 1",
            "const v = 2",
        )];
        let ok_preview = plan_for(&ws, ok_entries.clone(), None).preview;
        assert!(ok_preview.can_apply);
        let ok_applied =
            apply_turn_undo_sync(apply_req(&ws, ok_entries, ok_preview.file_digests, None))
                .unwrap();
        assert!(matches!(ok_applied, TurnUndoResult::Applied { .. }));
        assert_eq!(fs::read_to_string(&inner_file).unwrap(), "const v = 1\n");

        // Escaping directory symlink, broken intermediate symlink, and file symlink are blocked.
        let bad_entries = vec![
            edit_entry(
                &escape_link.join("secret.txt"),
                "secret-before",
                "secret-after",
            ),
            edit_entry(&broken_link.join("missing.ts"), "a", "b"),
            edit_entry(&file_link, "secret-before", "secret-after"),
        ];
        let bad_preview = plan_for(&ws, bad_entries, None).preview;
        assert!(!bad_preview.can_apply);
        let reasons: Vec<(&str, TurnUndoReason)> = bad_preview
            .conflicts
            .iter()
            .map(|c| (c.path.as_str(), c.reason))
            .collect();
        assert_eq!(
            reasons,
            vec![
                ("escape-sub/secret.txt", TurnUndoReason::OutsideWorkspace),
                ("broken-sub/missing.ts", TurnUndoReason::SymlinkNotAllowed),
                ("file-link.ts", TurnUndoReason::SymlinkNotAllowed),
            ]
        );
    }

    #[test]
    fn cross_root_apply_and_mid_write_rollback_preserve_attribution_and_atomicity() {
        let ws = TestWorkspace::new("cross-root");
        let extra = ws.base.join("extra-repo");
        fs::create_dir_all(&extra).unwrap();
        let first = ws.join("first.ts");
        let second = extra.join("second.ts");
        fs::write(&first, "first-after\n").unwrap();
        fs::write(&second, "second-after\n").unwrap();

        let entries = vec![
            edit_entry(&first, "first-before", "first-after"),
            edit_entry(&second, "second-before", "second-after"),
        ];
        let plan_req = PlanRequest {
            work_root: ws.root_str().to_owned(),
            additional_roots: vec![extra.to_string_lossy().into_owned()],
            entries: entries.clone(),
            platform: host_platform_str(),
            already_undone: false,
            max_bytes: None,
        };
        let preview = build_plan_sync(&plan_req).unwrap().preview;
        assert!(preview.can_apply);
        assert_eq!(preview.roots.as_ref().map(Vec::len), Some(2));

        // Simulate failure on the second root and verify first root rolls back.
        let mut backend = RealUndoWriteBackend;
        let mut hook = |_rel: &str, idx: usize| -> FileIoResult<()> {
            if idx == 1 {
                return Err(FileIoError::internal("Simulated cross-root failure"));
            }
            Ok(())
        };
        let req = ApplyRequest {
            work_root: ws.root_str().to_owned(),
            additional_roots: vec![extra.to_string_lossy().into_owned()],
            entries,
            expected_digests: preview.file_digests.clone(),
            platform: host_platform_str(),
            already_undone: false,
            max_bytes: None,
        };
        let err = apply_turn_undo_with(req.clone(), &mut backend, Some(&mut hook)).unwrap_err();
        assert!(
            err.format_message()
                .contains("Simulated cross-root failure")
        );
        assert_eq!(fs::read_to_string(&first).unwrap(), "first-after\n");
        assert_eq!(fs::read_to_string(&second).unwrap(), "second-after\n");

        // Applying without fault updates both roots and reports per-root counts.
        let applied = apply_turn_undo_sync(req).unwrap();
        match applied {
            TurnUndoResult::Applied {
                reverted_files,
                roots,
                ..
            } => {
                assert_eq!(reverted_files.len(), 2);
                assert_eq!(roots.as_ref().map(Vec::len), Some(2));
            }
            other => panic!("expected applied, got {other:?}"),
        }
        assert_eq!(fs::read_to_string(&first).unwrap(), "first-before\n");
        assert_eq!(fs::read_to_string(&second).unwrap(), "second-before\n");
    }
}
