//! Native desktop `worktrees` service mirroring `native/desktop/preview/live-worktrees.ts`.
//!
//! Takes over read-only session worktree inspection (`inspect`) and setup log reads
//! (`setupLog`) directly against persisted profile state and hardened read-only Git
//! commands without starting Node.js. Validates envelopes, session bindings, snapshot
//! versions, target drift, path boundaries, and log redaction before every operation.
//! Mutating operations that require live host coordination (`retrySetup`, `skipSetup`,
//! `remove`, and new `addRepository` checkouts) return `Err("needs_host")` before any
//! side effect.

mod git_inspect;
mod paths;
mod resume;
mod sanitize;
mod state;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::Path;

use serde_json::{Map, Value, json};

use git_inspect::WorktreeInspection;
use paths::{
    HOST_IS_WINDOWS, base_ref_problem, canonicalize_clean, display_repo_name, has_control_char,
    has_parent_dir_segment, is_absolute_for_platform, is_clean_local_absolute_path,
    is_existing_dir, relative_repo_location, same_path, utf16_len,
};
use sanitize::{safe_oid, sanitize_label, sanitize_worktree_text};
use state::{BotWorkVisibility, ProfileState, SessionOrigin, SessionRecord, StoredWorktree};

const MAX_BRANCH_CHARS: usize = 240;
const MAX_PATH_DISPLAY_CHARS: usize = 320;
const MAX_FAILURE_MESSAGE_CHARS: usize = 2_000;
const MAX_FAILURE_MESSAGE_LINES: usize = 24;
const MAX_SETUP_LOG_CHARS: usize = 16_000;
const MAX_SETUP_LOG_LINES: usize = 300;
const MAX_SETUP_LOG_OFFSET: u32 = 100_000_000;
const MAX_REPOSITORY_PATH_U16: usize = 4_096;
const MAX_REPOSITORIES: usize = 24;
const MAX_OTHER_TITLES: usize = 20;

const INSPECT_KEYS: &[&str] = &["action"];
const SETUP_LOG_KEYS: &[&str] = &["action", "version", "from"];
const SETUP_ACTION_KEYS: &[&str] = &["action", "version", "confirmed"];
const REMOVE_KEYS: &[&str] = &["action", "version", "branch", "stopOthers"];
const ADD_REPO_KEYS: &[&str] = &["action", "version", "repoHandle", "repositoryPath", "base"];

const INTERRUPTED_EN: &str =
    "The worktree's preparation was interrupted. Run it again or go on without it.";
const INTERRUPTED_ZH: &str = "工作树的准备被中断了。可以重新运行，或者跳过直接继续。";

#[derive(Debug, Clone)]
struct AddableRepoTarget {
    handle: String,
    name: String,
    location: Option<String>,
}

#[derive(Debug, Clone)]
struct BoundView {
    session_id: String,
    project_path: String,
    version: u32,
    branch: String,
    path: String,
    base: String,
    base_oid: Option<String>,
    state: &'static str,
    others: Vec<String>,
    inspection: WorktreeInspection,
    addable_repos: HashMap<String, String>,
    #[allow(dead_code)]
    restored: bool,
}

#[derive(Debug)]
enum RepoTargetInput {
    Handle(String),
    Path(String),
}

#[derive(Debug)]
enum ParsedRequest {
    Inspect,
    SetupLog {
        version: u32,
        from: Option<u32>,
    },
    RetrySetup {
        version: u32,
    },
    SkipSetup {
        version: u32,
    },
    Remove {
        version: u32,
        stop_others: bool,
    },
    AddRepository {
        version: u32,
        target: RepoTargetInput,
        base: Option<String>,
    },
}

/// Stateful per-row desktop `worktrees` service handler.
#[derive(Default)]
pub struct Worktrees {
    views: HashMap<usize, BoundView>,
    next_version: u32,
    #[cfg(test)]
    test_logs: HashMap<String, (String, u32)>,
}

impl Worktrees {
    /// Drops any inspected view bound to GPUI row `id`.
    pub fn detach(&mut self, id: usize) {
        self.views.remove(&id);
    }

    /// Clears all cached row views while preserving the monotonic version counter.
    pub fn clear_views(&mut self) {
        self.views.clear();
    }

    /// Exports bounded confirmation metadata and opaque addable-repository handles for
    /// cold->hot handoff to Node.js `WorktreesService`. Preserves `nextVersion` even when
    /// no row currently holds a bound view so versions are never reused.
    pub fn resume(&self) -> Option<Value> {
        resume::export_resume(&self.views, self.next_version)
    }

    /// Restores bounded state exported by Node.js `WorktreesService::sleepWorktrees` (or an
    /// earlier Rust `Worktrees::resume`). Atomic on error: invalid payloads leave `self`
    /// untouched. Restored views are lazily verified on next use.
    pub fn restore(&mut self, value: Value) -> Result<(), &'static str> {
        let parsed = resume::parse_resume(&value)?;
        self.next_version = self.next_version.max(parsed.next_version.saturating_sub(1));
        self.views = parsed.views;
        Ok(())
    }

    /// Handles a `"worktrees"` desktop service request for GPUI row `id` and its
    /// authoritative bound `session` id.
    pub fn service(
        &mut self,
        profile: &Path,
        id: usize,
        session: Option<&str>,
        data: &Value,
    ) -> Result<Value, &'static str> {
        let req = parse_request(data)?;
        let session_id = session
            .filter(|s| !s.is_empty())
            .ok_or("session_not_started")?;

        let profile_state = state::load_profile_state(profile, HOST_IS_WINDOWS)?;
        let record = profile_state
            .find_session(session_id)
            .filter(|r| !profile_state.is_archived(r))
            .ok_or("session_closed")?;

        match req {
            ParsedRequest::Inspect => self.inspect_loaded(id, session_id, &profile_state, record),
            ParsedRequest::SetupLog { version, from } => {
                self.setup_log(id, session_id, version, from, record)
            }
            ParsedRequest::RetrySetup { version } => {
                self.validate_setup_action(id, session_id, version, false, record)
            }
            ParsedRequest::SkipSetup { version } => {
                self.validate_setup_action(id, session_id, version, true, record)
            }
            ParsedRequest::Remove {
                version,
                stop_others,
            } => self.validate_remove(id, session_id, version, stop_others, &profile_state, record),
            ParsedRequest::AddRepository {
                version,
                target,
                base,
            } => self.validate_add_repository(
                id,
                session_id,
                version,
                target,
                base.as_deref(),
                &profile_state,
                record,
            ),
        }
    }

    #[cfg(test)]
    fn set_test_setup_log(&mut self, worktree_path: &str, log: String, written: u32) {
        self.test_logs.insert(
            paths::path_key(worktree_path, HOST_IS_WINDOWS),
            (log, written),
        );
    }

    fn allocate_version(&mut self) -> u32 {
        self.next_version = if self.next_version < u32::MAX - 1 {
            self.next_version + 1
        } else {
            u32::MAX - 1
        };
        self.next_version
    }

    fn require_view<'a>(
        &mut self,
        id: usize,
        session_id: &str,
        version: u32,
        record: &'a SessionRecord,
    ) -> Result<(BoundView, &'a StoredWorktree), &'static str> {
        let Some(view) = self.views.get(&id).cloned() else {
            return Err("conflict");
        };
        if view.session_id != session_id || view.version != version {
            if view.session_id != session_id {
                self.views.remove(&id);
            }
            return Err("conflict");
        }
        let Some(wt) = record.worktree.as_ref().filter(|w| !w.is_unreadable()) else {
            self.views.remove(&id);
            return Err("conflict");
        };
        let same_project = record.project_path == view.project_path
            || (is_absolute_for_platform(&record.project_path, HOST_IS_WINDOWS)
                && is_absolute_for_platform(&view.project_path, HOST_IS_WINDOWS)
                && same_path(&record.project_path, &view.project_path, HOST_IS_WINDOWS));
        if !same_project
            || wt.path != view.path
            || wt.branch != view.branch
            || wt.base != view.base
            || safe_oid(Some(&wt.base_oid)) != view.base_oid
            || !worktree_repos_match(wt, &view.inspection)
        {
            self.views.remove(&id);
            return Err("conflict");
        }
        Ok((view, wt))
    }

    fn inspect_loaded(
        &mut self,
        id: usize,
        session_id: &str,
        profile_state: &ProfileState,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let Some(wt) = record.worktree.as_ref().filter(|w| !w.is_unreadable()) else {
            self.views.remove(&id);
            return Ok(json!({ "kind": "none" }));
        };

        let inspection = git_inspect::inspect_worktree(&record.project_path, wt, HOST_IS_WINDOWS)?;
        let other_records =
            profile_state.other_worktree_sessions(record, &wt.path, HOST_IS_WINDOWS);
        let mut others: Vec<String> = other_records.iter().map(|r| r.id.clone()).collect();
        others.sort();
        others.dedup();
        let other_titles: Vec<String> = other_records
            .iter()
            .take(MAX_OTHER_TITLES)
            .map(|other| {
                let label = sanitize_label(other.effective_title(), 120);
                if !label.is_empty() && label != other.id {
                    label
                } else {
                    "Session".to_owned()
                }
            })
            .collect();

        let (addable_list, addable_map) = resolve_addable_repositories(profile_state, record, wt)?;
        let wt_state = wt.effective_state();

        let failure = if wt_state == "setup-failed" {
            let msg = if profile_state.zh_locale {
                INTERRUPTED_ZH
            } else {
                INTERRUPTED_EN
            };
            let (text, truncated) = sanitize_worktree_text(
                msg,
                MAX_FAILURE_MESSAGE_CHARS,
                MAX_FAILURE_MESSAGE_LINES,
                true,
            );
            Some(json!({
                "stage": "setup",
                "exitCode": Value::Null,
                "message": text.trim_end(),
                "truncated": truncated,
            }))
        } else {
            None
        };

        let total_repos = inspection.repositories.len();
        let repositories: Vec<Value> = inspection
            .repositories
            .iter()
            .take(MAX_REPOSITORIES)
            .map(|entry| {
                json!({
                    "name": display_repo_name(&entry.repo),
                    "exists": entry.exists,
                    "branchExists": entry.branch_exists,
                    "head": safe_oid(entry.head.as_deref()),
                    "uncommitted": entry.uncommitted,
                    "unpushed": entry.unpushed,
                    "merged": entry.merged,
                })
            })
            .collect();
        let repositories_omitted = total_repos.saturating_sub(repositories.len());

        let addable_wire: Vec<Value> = addable_list
            .iter()
            .map(|entry| {
                json!({
                    "handle": entry.handle,
                    "name": entry.name,
                    "location": entry.location,
                })
            })
            .collect();

        let removal_choice = compute_removal_choice(
            inspection.branch_exists,
            inspection.uncommitted,
            inspection.unpushed,
            inspection.merged,
            inspection.unsaved_head,
            inspection.unlisted,
        );

        let snapshot = json!({
            "branch": sanitize_label(&wt.branch, MAX_BRANCH_CHARS),
            "base": sanitize_label(&wt.base, MAX_BRANCH_CHARS),
            "baseOid": safe_oid(Some(&wt.base_oid)),
            "pathDisplay": sanitize_label(&wt.path, MAX_PATH_DISPLAY_CHARS),
            "state": wt_state,
            "exists": inspection.exists,
            "branchExists": inspection.branch_exists,
            "head": safe_oid(inspection.head.as_deref()),
            "uncommitted": inspection.uncommitted,
            "unpushed": inspection.unpushed,
            "merged": inspection.merged,
            "unsavedHead": inspection.unsaved_head,
            "unlisted": inspection.unlisted,
            "otherSessions": others.len(),
            "otherSessionTitles": other_titles,
            "canRetrySetup": wt_state == "setup-failed" && inspection.exists,
            "canSkipSetup": matches!(wt_state, "setup" | "setup-failed") && inspection.exists,
            "canViewSetupLog": matches!(wt_state, "setup" | "setup-failed" | "ready"),
            "canRemove": can_remove_state(wt_state),
            "removalChoice": removal_choice,
            "failure": failure,
            "repositories": repositories,
            "repositoriesOmitted": repositories_omitted,
            "addableRepositories": addable_wire,
            "keptCount": 0,
        });

        let version = self.allocate_version();
        self.views.insert(
            id,
            BoundView {
                session_id: session_id.to_owned(),
                project_path: record.project_path.clone(),
                version,
                branch: wt.branch.clone(),
                path: wt.path.clone(),
                base: wt.base.clone(),
                base_oid: safe_oid(Some(&wt.base_oid)),
                state: wt_state,
                others,
                inspection,
                addable_repos: addable_map,
                restored: false,
            },
        );

        Ok(json!({
            "kind": "worktree",
            "version": version,
            "worktree": snapshot,
        }))
    }

    fn setup_log(
        &mut self,
        id: usize,
        session_id: &str,
        version: u32,
        from: Option<u32>,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let (view, wt) = self.require_view(id, session_id, version, record)?;
        if !matches!(view.state, "setup" | "setup-failed" | "ready") {
            return Err("conflict");
        }
        let current_state = wt.effective_state();
        if current_state != view.state {
            self.views.remove(&id);
            return Err("conflict");
        }
        if view.state == "setup" {
            return Err("needs_host");
        }

        let (raw_log, total_written) = self.stored_setup_log(&wt.path);
        let log_u16_len = utf16_len(raw_log) as u32;
        let end = total_written.max(log_u16_len);
        let buf_start = end.saturating_sub(log_u16_len);

        let (slice_text, start) = match from {
            Some(offset) if offset >= buf_start && offset <= end => {
                let skip_u16 = (offset - buf_start) as usize;
                (slice_from_u16(raw_log, skip_u16), offset)
            }
            _ => (raw_log, buf_start),
        };
        let reset = from.is_none() || from != Some(start);
        let (clean, truncated) =
            sanitize_worktree_text(slice_text, MAX_SETUP_LOG_CHARS, MAX_SETUP_LOG_LINES, true);

        Ok(json!({
            "version": view.version,
            "log": clean,
            "start": start,
            "end": end,
            "reset": reset,
            "truncated": truncated,
        }))
    }

    fn stored_setup_log(&self, worktree_path: &str) -> (&str, u32) {
        #[cfg(test)]
        {
            if let Some((text, written)) = self
                .test_logs
                .get(&paths::path_key(worktree_path, HOST_IS_WINDOWS))
            {
                return (text.as_str(), *written);
            }
        }
        let _ = worktree_path;
        ("", 0)
    }

    fn validate_setup_action(
        &mut self,
        id: usize,
        session_id: &str,
        version: u32,
        is_skip: bool,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let (view, wt) = self.require_view(id, session_id, version, record)?;
        let current_state = wt.effective_state();
        let allowed = if is_skip {
            matches!(current_state, "setup" | "setup-failed")
        } else {
            current_state == "setup-failed"
        };
        if current_state != view.state || !allowed {
            self.views.remove(&id);
            return Err("conflict");
        }
        let exists =
            git_inspect::worktree_exists_on_disk(&record.project_path, wt, HOST_IS_WINDOWS)?;
        if !exists {
            self.views.remove(&id);
            return Err("conflict");
        }
        check_user_writable_and_managed(record)?;
        // Starting or cancelling background setup and broadcasting session summaries requires the host.
        Err("needs_host")
    }

    fn validate_remove(
        &mut self,
        id: usize,
        session_id: &str,
        version: u32,
        stop_others: bool,
        profile_state: &ProfileState,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let (view, wt) = self.require_view(id, session_id, version, record)?;
        if !can_remove_state(view.state) {
            self.views.remove(&id);
            return Err("conflict");
        }
        if !view.others.is_empty() && !stop_others {
            return Err("invalid_request");
        }
        let current_state = wt.effective_state();
        if wt.removed.is_some() || !can_remove_state(current_state) || current_state != view.state {
            self.views.remove(&id);
            return Err("conflict");
        }
        check_user_writable_and_managed(record)?;
        let mut current_others: Vec<String> = profile_state
            .other_worktree_sessions(record, &wt.path, HOST_IS_WINDOWS)
            .into_iter()
            .map(|r| r.id.clone())
            .collect();
        current_others.sort();
        current_others.dedup();
        if current_others != view.others {
            self.views.remove(&id);
            return Err("conflict");
        }
        // Removal requires closing live terminals/sessions, git cleanup, and session persistence in the host.
        Err("needs_host")
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_add_repository(
        &mut self,
        id: usize,
        session_id: &str,
        version: u32,
        target: RepoTargetInput,
        base: Option<&str>,
        profile_state: &ProfileState,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let (view, wt) = self.require_view(id, session_id, version, record)?;
        if wt.removed.is_some() || wt.effective_state() != view.state {
            self.views.remove(&id);
            return Err("conflict");
        }
        if let Some(b) = base
            && base_ref_problem(b).is_some()
        {
            return Err("invalid_request");
        }

        let target_repo_path = match target {
            RepoTargetInput::Handle(handle) => {
                let stored_path = view.addable_repos.get(&handle).ok_or("conflict")?;
                if !is_existing_dir(stored_path) {
                    self.views.remove(&id);
                    return Err("conflict");
                }
                let Some(project) = find_owner_project(profile_state, record) else {
                    self.views.remove(&id);
                    return Err("conflict");
                };
                let repos = state::discover_project_repositories(project, HOST_IS_WINDOWS);
                let canon_stored = canonicalize_clean(stored_path, HOST_IS_WINDOWS);
                let matched = repos.into_iter().find(|repo| {
                    same_path(&repo.path, stored_path, HOST_IS_WINDOWS)
                        || canon_stored.as_deref().is_some_and(|cs| {
                            canonicalize_clean(&repo.path, HOST_IS_WINDOWS)
                                .is_some_and(|cp| same_path(&cp, cs, HOST_IS_WINDOWS))
                        })
                });
                let Some(found) = matched else {
                    self.views.remove(&id);
                    return Err("conflict");
                };
                found.path
            }
            RepoTargetInput::Path(raw_path) => {
                if raw_path.starts_with("kettu-host:") {
                    return Err("needs_host");
                }
                if !is_clean_local_absolute_path(&raw_path, HOST_IS_WINDOWS)
                    || has_parent_dir_segment(&raw_path)
                {
                    return Err("invalid_request");
                }
                let project =
                    find_owner_project(profile_state, record).ok_or("operation_restricted")?;
                let repos = state::discover_project_repositories(project, HOST_IS_WINDOWS);
                let canon_raw = canonicalize_clean(&raw_path, HOST_IS_WINDOWS);
                let allowed = repos.into_iter().find(|repo| {
                    same_path(&repo.path, &raw_path, HOST_IS_WINDOWS)
                        || canon_raw.as_deref().is_some_and(|cr| {
                            canonicalize_clean(&repo.path, HOST_IS_WINDOWS)
                                .is_some_and(|cp| same_path(&cp, cr, HOST_IS_WINDOWS))
                        })
                });
                let Some(found) = allowed else {
                    return Err("operation_restricted");
                };
                found.path
            }
        };

        check_user_writable_and_managed(record)?;
        if wt.repositories.is_empty() {
            return Err("invalid_request");
        }

        let canon_target = canonicalize_clean(&target_repo_path, HOST_IS_WINDOWS)
            .unwrap_or_else(|| target_repo_path.clone());
        let already_present = wt.repositories.iter().any(|entry| {
            same_path(&entry.repo, &target_repo_path, HOST_IS_WINDOWS)
                || canonicalize_clean(&entry.repo, HOST_IS_WINDOWS)
                    .is_some_and(|ce| same_path(&ce, &canon_target, HOST_IS_WINDOWS))
        });
        if already_present {
            // Avoid duplicate execution: refresh the authoritative snapshot instead.
            return self.inspect_loaded(id, session_id, profile_state, record);
        }

        // Checking out a new repository worktree, copying local files, and updating sharing sessions requires the host.
        Err("needs_host")
    }
}

fn check_user_writable_and_managed(record: &SessionRecord) -> Result<(), &'static str> {
    if record.is_external_worktree() {
        return Err("operation_restricted");
    }
    if record.origin == SessionOrigin::BotWork {
        match record.bot_visibility {
            Some(BotWorkVisibility::Project) => {}
            Some(BotWorkVisibility::BotPrivate) => return Err("operation_restricted"),
            Some(BotWorkVisibility::Default) | None => return Err("needs_host"),
        }
    }
    Ok(())
}

fn find_owner_project<'a>(
    profile_state: &'a ProfileState,
    record: &SessionRecord,
) -> Option<&'a state::ProjectRecord> {
    profile_state
        .find_project(&record.project_path, HOST_IS_WINDOWS)
        .or_else(|| {
            record
                .project_owner
                .as_deref()
                .and_then(|owner| profile_state.find_project(owner, HOST_IS_WINDOWS))
        })
}

fn worktree_repos_match(wt: &StoredWorktree, inspection: &WorktreeInspection) -> bool {
    if wt.repositories.len() != inspection.repositories.len() {
        return false;
    }
    if wt.repositories.is_empty() {
        return true;
    }
    wt.repositories.iter().all(|stored| {
        inspection.repositories.iter().any(|insp| {
            let same_wt_path = stored.path == insp.path
                || (is_absolute_for_platform(&stored.path, HOST_IS_WINDOWS)
                    && is_absolute_for_platform(&insp.path, HOST_IS_WINDOWS)
                    && same_path(&stored.path, &insp.path, HOST_IS_WINDOWS));
            let same_repo = stored.repo == insp.repo
                || (is_absolute_for_platform(&stored.repo, HOST_IS_WINDOWS)
                    && is_absolute_for_platform(&insp.repo, HOST_IS_WINDOWS)
                    && same_path(&stored.repo, &insp.repo, HOST_IS_WINDOWS));
            same_wt_path && same_repo
        })
    })
}

fn resolve_addable_repositories(
    profile_state: &ProfileState,
    record: &SessionRecord,
    wt: &StoredWorktree,
) -> Result<(Vec<AddableRepoTarget>, HashMap<String, String>), &'static str> {
    let mut list = Vec::new();
    let mut map = HashMap::new();
    if wt.repositories.is_empty() {
        return Ok((list, map));
    }
    let Some(project) = find_owner_project(profile_state, record) else {
        return Ok((list, map));
    };

    let discovered = state::discover_project_repositories(project, HOST_IS_WINDOWS);
    for repo in discovered {
        if list.len() >= MAX_REPOSITORIES {
            break;
        }
        if !is_absolute_for_platform(&repo.path, HOST_IS_WINDOWS) {
            continue;
        }
        let canon_repo = canonicalize_clean(&repo.path, HOST_IS_WINDOWS);
        let already_in_wt = wt.repositories.iter().any(|entry| {
            same_path(&entry.repo, &repo.path, HOST_IS_WINDOWS)
                || canon_repo.as_deref().is_some_and(|cr| {
                    canonicalize_clean(&entry.repo, HOST_IS_WINDOWS)
                        .is_some_and(|ce| same_path(&ce, cr, HOST_IS_WINDOWS))
                })
        });
        if already_in_wt {
            continue;
        }
        let handle = mint_repo_handle()?;
        let name = sanitize_label(&repo.name, 120);
        let name = if name.is_empty() {
            display_repo_name(&repo.path)
        } else {
            name
        };
        let location = relative_repo_location(&project.path, &repo.path, HOST_IS_WINDOWS);
        let target = AddableRepoTarget {
            handle: handle.clone(),
            name,
            location,
        };
        list.push(target);
        map.insert(handle, repo.path);
    }

    Ok((list, map))
}

fn mint_repo_handle() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "request_failed")?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn can_remove_state(state: &str) -> bool {
    matches!(state, "ready" | "setup-failed" | "missing")
}

fn compute_removal_choice(
    branch_exists: bool,
    uncommitted: usize,
    unpushed: usize,
    merged: bool,
    unsaved_head: bool,
    unlisted: bool,
) -> &'static str {
    let clean = uncommitted == 0 && (unpushed == 0 || merged) && !unsaved_head && !unlisted;
    if !clean {
        return "atStake";
    }
    if merged && branch_exists {
        "branch"
    } else {
        "worktree"
    }
}

fn slice_from_u16(text: &str, skip_u16: usize) -> &str {
    if skip_u16 == 0 {
        return text;
    }
    let mut acc = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if acc >= skip_u16 {
            return &text[byte_idx..];
        }
        acc += ch.len_utf16();
    }
    ""
}

// ---------------------------------------------------------------------------
// Request envelope validation (exact parity with `live-worktrees.ts`)
// ---------------------------------------------------------------------------

fn assert_keys(raw: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in raw.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn parse_u32(value: &Value) -> Option<u32> {
    let num = value.as_number()?;
    if let Some(u) = num.as_u64() {
        return u32::try_from(u).ok();
    }
    if let Some(i) = num.as_i64() {
        return u32::try_from(i).ok();
    }
    let f = num.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= u32::MAX as f64 {
        Some(f as u32)
    } else {
        None
    }
}

fn parse_version(raw: &Map<String, Value>) -> Result<u32, &'static str> {
    let v = raw
        .get("version")
        .and_then(parse_u32)
        .ok_or("invalid_request")?;
    if v == 0 {
        return Err("invalid_request");
    }
    Ok(v)
}

fn parse_optional_branch_name(raw: &Map<String, Value>) -> Result<Option<String>, &'static str> {
    let Some(val) = raw.get("base") else {
        return Ok(None);
    };
    let s = val.as_str().ok_or("invalid_request")?;
    let trimmed = s.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > MAX_BRANCH_CHARS || has_control_char(trimmed) {
        return Err("invalid_request");
    }
    Ok(Some(trimmed.to_owned()))
}

fn is_valid_repo_handle(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn parse_request(data: &Value) -> Result<ParsedRequest, &'static str> {
    let raw = data.as_object().ok_or("invalid_request")?;
    let action = raw
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "inspect" => {
            assert_keys(raw, INSPECT_KEYS)?;
            Ok(ParsedRequest::Inspect)
        }
        "setupLog" => {
            assert_keys(raw, SETUP_LOG_KEYS)?;
            let version = parse_version(raw)?;
            let from = match raw.get("from") {
                None => None,
                Some(val) => {
                    let offset = parse_u32(val).ok_or("invalid_request")?;
                    if offset > MAX_SETUP_LOG_OFFSET {
                        return Err("invalid_request");
                    }
                    Some(offset)
                }
            };
            Ok(ParsedRequest::SetupLog { version, from })
        }
        "retrySetup" | "skipSetup" => {
            assert_keys(raw, SETUP_ACTION_KEYS)?;
            let version = parse_version(raw)?;
            if let Some(val) = raw.get("confirmed") {
                let confirmed = val.as_bool().ok_or("invalid_request")?;
                if !confirmed {
                    return Err("invalid_request");
                }
            }
            if action == "retrySetup" {
                Ok(ParsedRequest::RetrySetup { version })
            } else {
                Ok(ParsedRequest::SkipSetup { version })
            }
        }
        "remove" => {
            assert_keys(raw, REMOVE_KEYS)?;
            let version = parse_version(raw)?;
            match raw.get("branch").and_then(Value::as_str) {
                Some("keep" | "delete") => {}
                _ => return Err("invalid_request"),
            }
            let stop_others = match raw.get("stopOthers") {
                None => false,
                Some(val) => val.as_bool().ok_or("invalid_request")?,
            };
            Ok(ParsedRequest::Remove {
                version,
                stop_others,
            })
        }
        "addRepository" => {
            assert_keys(raw, ADD_REPO_KEYS)?;
            let version = parse_version(raw)?;
            let has_handle = raw.contains_key("repoHandle");
            let has_path = raw.contains_key("repositoryPath");
            if has_handle == has_path {
                return Err("invalid_request");
            }
            let target = if has_handle {
                let handle = raw
                    .get("repoHandle")
                    .and_then(Value::as_str)
                    .filter(|s| is_valid_repo_handle(s))
                    .ok_or("invalid_request")?;
                RepoTargetInput::Handle(handle.to_owned())
            } else {
                let repo_path = raw
                    .get("repositoryPath")
                    .and_then(Value::as_str)
                    .ok_or("invalid_request")?;
                if repo_path.trim().is_empty()
                    || utf16_len(repo_path) > MAX_REPOSITORY_PATH_U16
                    || has_control_char(repo_path)
                {
                    return Err("invalid_request");
                }
                RepoTargetInput::Path(repo_path.trim().to_owned())
            };
            let base = parse_optional_branch_name(raw)?;
            Ok(ParsedRequest::AddRepository {
                version,
                target,
                base,
            })
        }
        _ => Err("invalid_request"),
    }
}
