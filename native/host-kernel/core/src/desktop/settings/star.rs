//! Local `settings.repositoryStar` service matching `src/agent-host/github-star.ts`,
//! `src/agent-host/git/star.ts`, and `native/desktop/preview/live-github-star.ts`.
//!
//! Keeps `status` and `prompt` non-blocking on the hot path using persisted flags
//! from `<profile>/state/github-star.json` and a lazy background `gh` probe.
//! Never stars or signals browser fallback without explicit confirmation and a
//! matching revision, never interpolates user input into commands, and never uses
//! an untrusted project working directory.

#[cfg(test)]
mod tests;

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Map, Number, Value, json};

use super::persist::{REQUEST_FAILED, check_writable_file, write_file_atomic};
use super::{is_regular_single_link_file, is_symlink_or_reparse, json_i64};

/// Fixed target repository. Callers cannot supply any other repository or command.
pub const REPOSITORY: &str = "Ariember/Oinas";

const STATE_DIR_NAME: &str = "state";
const STAR_FILE_NAME: &str = "github-star.json";
const GITHUB_STAR_VERSION: i64 = 1;

const MIN_DAYS: usize = 3;
const MIN_TURNS: u64 = 20;
const MAX_DISMISSALS: u64 = 2;
const PAUSE_MS: f64 = 30.0 * 24.0 * 60.0 * 60.0 * 1000.0;
const MAX_COUNT: u64 = 1_000_000;
const MAX_STAR_FILE_BYTES: u64 = 64 * 1024;

const GH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_STDERR_BYTES: usize = 64 * 1024;
const READ_CHUNK_BYTES: usize = 4 * 1024;

const STAR_CHECK_ARGS: &[&str] = &["api", "user/starred/Ariember/Oinas"];
const STAR_ADD_ARGS: &[&str] = &["api", "--method", "PUT", "user/starred/Ariember/Oinas"];

const REMOVED_ENV: &[&str] = &[
    "GIT_EXTERNAL_DIFF",
    "GIT_DIFF_OPTS",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_TEMPLATE_DIR",
    "GIT_FLUSH",
    "GIT_TRACE",
    "GIT_TRACE2",
    "GIT_TRACE2_EVENT",
    "GIT_TRACE2_PERF",
    "GIT_TRACE_PACKET",
    "GIT_TRACE_PERFORMANCE",
    "GIT_TRACE_SETUP",
    "GH_REPO",
    "GH_DEBUG",
];

/// Result of checking GitHub star status via the signed-in `gh` CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StarCheck {
    Starred,
    NotStarred,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq)]
struct StarFile {
    days: Vec<String>,
    turns: u64,
    starred: bool,
    opened: bool,
    dismissals: u64,
    dismissed_at: Option<f64>,
    turns_at_dismissal: u64,
    card_due: bool,
}

impl StarFile {
    fn empty() -> Self {
        Self {
            days: Vec::new(),
            turns: 0,
            starred: false,
            opened: false,
            dismissals: 0,
            dismissed_at: None,
            turns_at_dismissal: 0,
            card_due: false,
        }
    }

    fn used_enough(&self) -> bool {
        self.days.len() >= MIN_DAYS && self.turns >= MIN_TURNS
    }

    fn ended(&self) -> bool {
        self.starred || self.opened || self.dismissals >= MAX_DISMISSALS
    }

    fn card_due_at(&self, now_ms: f64) -> bool {
        if self.ended() || !self.used_enough() {
            return false;
        }
        if self.dismissals == 0 {
            return true;
        }
        self.dismissed_at.is_some_and(|at| now_ms - at >= PAUSE_MS)
            && self.turns.saturating_sub(self.turns_at_dismissal) >= MIN_TURNS
    }

    fn to_json(&self) -> Value {
        let dismissed_at = match self.dismissed_at {
            Some(v) if v.is_finite() => {
                if v.fract() == 0.0
                    && (-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(&v)
                {
                    Value::Number(Number::from(v as i64))
                } else {
                    Number::from_f64(v).map_or(Value::Null, Value::Number)
                }
            }
            _ => Value::Null,
        };
        json!({
            "version": GITHUB_STAR_VERSION,
            "days": self.days,
            "turns": self.turns,
            "starred": self.starred,
            "opened": self.opened,
            "dismissals": self.dismissals,
            "dismissedAt": dismissed_at,
            "turnsAtDismissal": self.turns_at_dismissal,
            "cardDue": self.card_due,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StarView {
    gh: Option<bool>,
    starred: bool,
    card: bool,
    line: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProjectedState {
    gh: Option<bool>,
    starred: bool,
    revision: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PromptFlags {
    card: bool,
    line: bool,
}

trait GhRunner: Send + Sync {
    fn check_starred(&self, cancel: &AtomicBool) -> StarCheck;
    fn star_repository(&self, cancel: &AtomicBool) -> bool;
}

struct SystemGhRunner;

impl GhRunner for SystemGhRunner {
    fn check_starred(&self, cancel: &AtomicBool) -> StarCheck {
        if cancel.load(Ordering::Acquire) {
            return StarCheck::Unavailable;
        }
        let Some(exe) = resolve_system_gh() else {
            return StarCheck::Unavailable;
        };
        let Some(out) = run_gh(&exe, STAR_CHECK_ARGS, GH_TIMEOUT, cancel) else {
            return StarCheck::Unavailable;
        };
        classify_check_output(out.code, &out.stderr, out.timed_out)
    }

    fn star_repository(&self, cancel: &AtomicBool) -> bool {
        if cancel.load(Ordering::Acquire) {
            return false;
        }
        let Some(exe) = resolve_system_gh() else {
            return false;
        };
        let Some(out) = run_gh(&exe, STAR_ADD_ARGS, GH_TIMEOUT, cancel) else {
            return false;
        };
        !out.timed_out && out.code == Some(0)
    }
}

struct ProbeHandle {
    turn: u64,
    rx: mpsc::Receiver<(u64, StarCheck)>,
    cancel: Arc<AtomicBool>,
}

impl Drop for ProbeHandle {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

type ClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;
type NotifyFn = Arc<dyn Fn() + Send + Sync>;

/// Stateful local handler for `settings.repositoryStar`.
pub struct Star {
    loaded_profile: Option<PathBuf>,
    data: StarFile,
    read_only: bool,
    file_corrupt: bool,
    check: Option<StarCheck>,
    check_turn: u64,
    probe: Option<ProbeHandle>,
    probe_started: bool,
    state: Option<ProjectedState>,
    prompt: PromptFlags,
    revision: u64,
    watched: bool,
    prompt_watched: bool,
    closed: bool,
    runner: Arc<dyn GhRunner>,
    clock: ClockFn,
    on_changed: Option<NotifyFn>,
}

impl Default for Star {
    fn default() -> Self {
        Self::new()
    }
}

impl Star {
    /// Creates a new `Star` service backed by the system `gh` CLI and wall clock.
    pub fn new() -> Self {
        Self::with_runner_and_clock(Arc::new(SystemGhRunner), Arc::new(system_now_ms))
    }

    fn with_runner_and_clock(runner: Arc<dyn GhRunner>, clock: ClockFn) -> Self {
        Self {
            loaded_profile: None,
            data: StarFile::empty(),
            read_only: false,
            file_corrupt: false,
            check: None,
            check_turn: 0,
            probe: None,
            probe_started: false,
            state: None,
            prompt: PromptFlags::default(),
            revision: 0,
            watched: false,
            prompt_watched: false,
            closed: false,
            runner,
            clock,
            on_changed: None,
        }
    }

    /// Registers an optional wakeup callback invoked when a lazy background `gh`
    /// probe finishes and notifications are ready for [`Self::poll_notifications`].
    pub fn on_changed(&mut self, callback: impl Fn() + Send + Sync + 'static) {
        self.on_changed = Some(Arc::new(callback));
    }

    /// Closes this handler, cancelling any in-flight background probe and
    /// rejecting all subsequent service requests with `"operation_restricted"`.
    pub fn close(&mut self) {
        self.closed = true;
        self.watched = false;
        self.prompt_watched = false;
        self.state = None;
        self.prompt = PromptFlags::default();
        self.probe = None;
    }

    /// Starts a non-blocking background `gh` star probe if one has not already
    /// completed or been launched.
    pub fn start_probe(&mut self) {
        if self.closed || self.probe_started {
            return;
        }
        self.spawn_probe();
    }

    /// Invalidates the cached `gh` probe and schedules a fresh background check
    /// if probing has already begun.
    pub fn recheck(&mut self) {
        if self.closed || !self.probe_started {
            return;
        }
        self.probe = None;
        self.spawn_probe();
    }

    /// Drains any completed background `gh` probe without blocking, persisting
    /// a newly discovered star and returning `repositoryStar` /
    /// `repositoryStarPrompt` notifications for watched subscribers.
    pub fn poll_notifications(&mut self, profile: &Path) -> Result<Vec<Value>, &'static str> {
        if self.closed {
            return Ok(Vec::new());
        }
        self.ensure_loaded(profile)?;
        self.drain_probe(profile)
    }

    /// Explicitly runs a synchronous `gh` star check, applies the result,
    /// persists a newly discovered star, and returns resulting notifications.
    pub fn probe_now(&mut self, profile: &Path) -> Result<Vec<Value>, &'static str> {
        if self.closed {
            return Err("operation_restricted");
        }
        self.ensure_loaded(profile)?;
        self.probe = None;
        self.probe_started = true;
        self.check_turn = self.check_turn.saturating_add(1);
        let cancel = AtomicBool::new(false);
        let check = self.runner.check_starred(&cancel);
        self.apply_check_result(profile, check)
    }

    /// Applies a `gh` check outcome, updating persisted state if newly starred
    /// and returning any notifications for active watchers.
    pub fn apply_check_result(
        &mut self,
        profile: &Path,
        check: StarCheck,
    ) -> Result<Vec<Value>, &'static str> {
        if self.closed {
            return Ok(Vec::new());
        }
        self.ensure_loaded(profile)?;
        self.probe_started = true;
        self.check = Some(check);
        if check == StarCheck::Starred && !self.data.starred {
            let mut next = self.data.clone();
            next.starred = true;
            next.card_due = false;
            if self.persist_file(profile, &next).is_ok() {
                self.data = next;
            }
        }
        Ok(self.emit_changed())
    }

    /// Records a normal user turn completion, updating local active days, turn
    /// count, and `cardDue`, persisting `state/github-star.json`, and returning
    /// any prompt notifications.
    pub fn turn_completed(&mut self, profile: &Path) -> Result<Vec<Value>, &'static str> {
        if self.closed {
            return Ok(Vec::new());
        }
        self.ensure_loaded(profile)?;
        if self.data.ended() {
            return Ok(Vec::new());
        }
        let now_ms = (self.clock)();
        let day = local_day(now_ms);
        let mut next = self.data.clone();
        if !next.days.contains(&day) {
            next.days.push(day);
            if next.days.len() > MIN_DAYS {
                let drop_count = next.days.len() - MIN_DAYS;
                next.days.drain(..drop_count);
            }
        }
        next.turns = next.turns.saturating_add(1).min(MAX_COUNT);
        if !next.card_due && next.card_due_at(now_ms as f64) {
            next.card_due = true;
        }
        self.persist_file(profile, &next)?;
        self.data = next;
        Ok(self.emit_changed())
    }

    /// Handles a `settings` service request with `action == "repositoryStar"`.
    ///
    /// Returns `(reply, notifications)` matching `RepositoryStar::handle` in
    /// `native/desktop/preview/live-github-star.ts`.
    pub fn service(
        &mut self,
        profile: &Path,
        data: &Value,
    ) -> Result<(Value, Vec<Value>), &'static str> {
        if self.closed {
            return Err("operation_restricted");
        }
        let obj = data.as_object().ok_or("invalid_request")?;
        if obj.get("action").and_then(Value::as_str) != Some("repositoryStar") {
            return Err("invalid_request");
        }
        let op = obj
            .get("operation")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;

        let allowed_keys: &[&str] = match op {
            "status" | "prompt" | "dismiss" => &["action", "operation"],
            "add" | "opened" => &["action", "operation", "revision", "confirmed"],
            _ => return Err("invalid_request"),
        };
        if obj.keys().any(|key| !allowed_keys.contains(&key.as_str())) {
            return Err("unexpected_field");
        }

        self.ensure_loaded(profile)?;

        match op {
            "status" => self.handle_read(profile, false),
            "prompt" => self.handle_read(profile, true),
            "dismiss" => self.handle_dismiss(profile),
            "opened" => self.handle_opened(profile, obj),
            "add" => self.handle_add(profile, obj),
            _ => Err("invalid_request"),
        }
    }

    fn handle_read(
        &mut self,
        profile: &Path,
        include_prompt: bool,
    ) -> Result<(Value, Vec<Value>), &'static str> {
        let events = self.drain_probe(profile)?;
        if include_prompt {
            self.prompt_watched = true;
        } else {
            self.watched = true;
        }
        self.start_probe();
        let (state, _) = self.project(self.view());
        let reply = if include_prompt {
            prompt_payload(state, self.prompt)
        } else {
            status_payload(state)
        };
        Ok((reply, events))
    }

    fn handle_dismiss(&mut self, profile: &Path) -> Result<(Value, Vec<Value>), &'static str> {
        let mut events = self.drain_probe(profile)?;
        let view = self.view();
        if view.card || view.line {
            let mut next = self.data.clone();
            next.dismissals = next.dismissals.saturating_add(1).min(MAX_DISMISSALS);
            next.dismissed_at = Some((self.clock)() as f64);
            next.turns_at_dismissal = self.data.turns;
            next.card_due = false;
            self.persist_file(profile, &next)?;
            self.data = next;
        }

        self.prompt = PromptFlags {
            card: false,
            line: false,
        };
        let current = match self.state {
            Some(state) => state,
            None => {
                self.revision = self.revision.saturating_add(1);
                let fresh = self.view();
                let state = ProjectedState {
                    gh: fresh.gh,
                    starred: fresh.starred,
                    revision: self.revision,
                };
                self.state = Some(state);
                state
            }
        };
        if self.prompt_watched {
            events.push(prompt_event(current, self.prompt));
        }
        let reply = json!({
            "dismissed": true,
            "gh": current.gh,
            "starred": current.starred,
            "card": self.prompt.card,
            "line": self.prompt.line,
            "revision": current.revision,
        });
        Ok((reply, events))
    }

    fn handle_opened(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
    ) -> Result<(Value, Vec<Value>), &'static str> {
        let mut events = self.drain_probe(profile)?;
        let prior = self.check_consent(obj)?;
        if prior.gh == Some(true) {
            return Err("operation_restricted");
        }
        if !self.data.opened {
            let mut next = self.data.clone();
            next.opened = true;
            next.card_due = false;
            self.persist_file(profile, &next)?;
            self.data = next;
        }
        self.prompt = PromptFlags {
            card: false,
            line: false,
        };
        if self.prompt_watched
            && let Some(state) = self.state
        {
            events.push(prompt_event(state, self.prompt));
        }
        Ok((json!({ "recorded": true }), events))
    }

    fn handle_add(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
    ) -> Result<(Value, Vec<Value>), &'static str> {
        let mut events = self.drain_probe(profile)?;
        let prior = self.check_consent(obj)?;
        if prior.gh != Some(true) {
            return Err("operation_restricted");
        }
        // Validate local profile and target path safety before performing any
        // external GitHub mutation.
        if !self.read_only {
            validate_profile_for_write(profile)?;
        }

        let cancel = AtomicBool::new(false);
        let added = self.runner.star_repository(&cancel);

        if added {
            // Invalidate any probe started before this star so a stale result
            // cannot overwrite the confirmed star.
            self.check_turn = self.check_turn.saturating_add(1);
            self.probe = None;
            self.check = Some(StarCheck::Starred);

            let mut next_file = self.data.clone();
            next_file.starred = true;
            next_file.card_due = false;
            let save_res = self.persist_file(profile, &next_file);
            if save_res.is_ok() {
                self.data = next_file;
            }

            // Advance revision immediately even if local persistence fails so
            // a retry cannot issue a second remote star with the old revision.
            self.state = None;
            let (next, _) = self.project(self.view());
            save_res?;
            if self.prompt_watched {
                events.push(prompt_event(next, self.prompt));
            }
            let reply = json!({
                "gh": next.gh,
                "starred": next.starred,
                "revision": next.revision,
                "browser": false,
            });
            return Ok((reply, events));
        }

        // A background check that found the star while `star_repository` ran
        // outweighs a failed CLI attempt.
        let raced = self.drain_probe(profile)?;
        events.extend(raced);
        if let Some(latest) = self.state
            && latest.revision > prior.revision
        {
            let browser = !latest.starred && latest.gh != Some(true);
            let reply = json!({
                "gh": latest.gh,
                "starred": latest.starred,
                "revision": latest.revision,
                "browser": browser,
            });
            return Ok((reply, events));
        }

        // `gh` failed after explicit user consent. Report `browser: true` so
        // the client can open the repository page instead of falsifying a star.
        self.check = Some(StarCheck::Unavailable);
        self.state = None;
        let (next, _) = self.project(StarView {
            gh: Some(false),
            starred: false,
            card: self.prompt.card,
            line: self.prompt.line,
        });
        let reply = json!({
            "gh": next.gh,
            "starred": next.starred,
            "revision": next.revision,
            "browser": true,
        });
        Ok((reply, events))
    }

    fn check_consent(&self, obj: &Map<String, Value>) -> Result<ProjectedState, &'static str> {
        let Some(prior) = self.state else {
            return Err("operation_restricted");
        };
        if obj.get("confirmed") != Some(&Value::Bool(true)) {
            return Err("operation_restricted");
        }
        let rev = obj.get("revision").and_then(json_u64);
        if rev != Some(prior.revision) || prior.starred {
            return Err("operation_restricted");
        }
        Ok(prior)
    }

    fn view(&self) -> StarView {
        let gh = match self.check {
            None => None,
            Some(StarCheck::Unavailable) => Some(false),
            Some(StarCheck::Starred | StarCheck::NotStarred) => Some(true),
        };
        let starred = match self.check {
            None => self.data.starred,
            Some(StarCheck::Starred) => true,
            Some(StarCheck::NotStarred | StarCheck::Unavailable) => false,
        };
        let card = self.data.card_due && !self.data.ended();
        let line = self.data.used_enough()
            && self.data.dismissals == 0
            && !self.data.starred
            && !self.data.opened;
        StarView {
            gh,
            starred,
            card,
            line,
        }
    }

    fn project(&mut self, view: StarView) -> (ProjectedState, bool) {
        let core_changed = match self.state {
            None => true,
            Some(prev) => prev.gh != view.gh || prev.starred != view.starred,
        };
        let prompt_flags_changed = view.card != self.prompt.card || view.line != self.prompt.line;
        self.prompt = PromptFlags {
            card: view.card,
            line: view.line,
        };
        if core_changed {
            self.revision = self.revision.saturating_add(1);
            self.state = Some(ProjectedState {
                gh: view.gh,
                starred: view.starred,
                revision: self.revision,
            });
        }
        let state = self.state.expect("projected state must be initialized");
        (state, core_changed || prompt_flags_changed)
    }

    fn emit_changed(&mut self) -> Vec<Value> {
        if (!self.watched && !self.prompt_watched) || self.closed {
            return Vec::new();
        }
        let prev = self.state;
        let (state, prompt_changed) = self.project(self.view());
        let mut events = Vec::new();
        if self.watched && prev.is_none_or(|p| state.revision != p.revision) {
            events.push(status_event(state));
        }
        if self.prompt_watched && prompt_changed {
            events.push(prompt_event(state, self.prompt));
        }
        events
    }

    fn spawn_probe(&mut self) {
        self.probe_started = true;
        self.check_turn = self.check_turn.saturating_add(1);
        let turn = self.check_turn;
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = Arc::clone(&cancel);
        let runner = Arc::clone(&self.runner);
        let on_changed = self.on_changed.clone();

        let spawned = thread::Builder::new()
            .name("oinas-star-probe".into())
            .spawn(move || {
                if thread_cancel.load(Ordering::Acquire) {
                    return;
                }
                let check = runner.check_starred(&thread_cancel);
                if thread_cancel.load(Ordering::Acquire) {
                    return;
                }
                if tx.send((turn, check)).is_ok()
                    && let Some(notify) = on_changed
                {
                    notify();
                }
            });

        if spawned.is_ok() {
            self.probe = Some(ProbeHandle { turn, rx, cancel });
        } else {
            self.check = Some(StarCheck::Unavailable);
        }
    }

    fn drain_probe(&mut self, profile: &Path) -> Result<Vec<Value>, &'static str> {
        let Some(handle) = self.probe.as_ref() else {
            return Ok(Vec::new());
        };
        let expected_turn = handle.turn;
        match handle.rx.try_recv() {
            Ok((turn, check)) => {
                self.probe = None;
                if turn != self.check_turn {
                    return Ok(Vec::new());
                }
                self.apply_check_result(profile, check)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(Vec::new()),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.probe = None;
                if expected_turn != self.check_turn {
                    return Ok(Vec::new());
                }
                self.apply_check_result(profile, StarCheck::Unavailable)
            }
        }
    }

    fn ensure_loaded(&mut self, profile: &Path) -> Result<(), &'static str> {
        if self.loaded_profile.as_deref() == Some(profile) {
            return Ok(());
        }
        let loaded = load_star_file(profile)?;
        if self.loaded_profile.is_some() {
            // Reset profile-scoped state while preserving monotonic revision numbers.
            self.probe = None;
            self.probe_started = false;
            self.check = None;
            self.check_turn = self.check_turn.saturating_add(1);
            self.state = None;
            self.prompt = PromptFlags::default();
            self.watched = false;
            self.prompt_watched = false;
        }
        self.loaded_profile = Some(profile.to_path_buf());
        self.data = loaded.file;
        self.read_only = loaded.read_only;
        self.file_corrupt = loaded.corrupt;
        Ok(())
    }

    fn persist_file(&mut self, profile: &Path, next: &StarFile) -> Result<(), &'static str> {
        if self.read_only {
            return Ok(());
        }
        validate_profile_for_write(profile)?;
        let target = star_file_path(profile);
        if self.file_corrupt {
            let backup = corrupt_backup_path(&target, (self.clock)());
            let _ = fs::rename(&target, &backup);
            self.file_corrupt = false;
        }
        let mut text = serde_json::to_string_pretty(&next.to_json()).map_err(|_| REQUEST_FAILED)?;
        text.push('\n');
        write_file_atomic(&target, text.as_bytes())
    }
}

fn status_payload(state: ProjectedState) -> Value {
    json!({
        "gh": state.gh,
        "starred": state.starred,
        "revision": state.revision,
    })
}

fn prompt_payload(state: ProjectedState, prompt: PromptFlags) -> Value {
    json!({
        "gh": state.gh,
        "starred": state.starred,
        "card": prompt.card,
        "line": prompt.line,
        "revision": state.revision,
    })
}

fn status_event(state: ProjectedState) -> Value {
    json!({
        "event": "repositoryStar",
        "gh": state.gh,
        "starred": state.starred,
        "revision": state.revision,
    })
}

fn prompt_event(state: ProjectedState, prompt: PromptFlags) -> Value {
    json!({
        "event": "repositoryStarPrompt",
        "gh": state.gh,
        "starred": state.starred,
        "card": prompt.card,
        "line": prompt.line,
        "revision": state.revision,
    })
}

// ---------------------------------------------------------------------------
// Persisted state loading and validation (`<profile>/state/github-star.json`)
// ---------------------------------------------------------------------------

struct LoadedStarFile {
    file: StarFile,
    read_only: bool,
    corrupt: bool,
}

fn star_file_path(profile: &Path) -> PathBuf {
    profile.join(STATE_DIR_NAME).join(STAR_FILE_NAME)
}

fn validate_profile_dir(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err(REQUEST_FAILED);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(REQUEST_FAILED),
    }
}

fn validate_profile_for_write(profile: &Path) -> Result<(), &'static str> {
    let _ = validate_profile_dir(profile)?;
    let state_dir = profile.join(STATE_DIR_NAME);
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }
    check_writable_file(&star_file_path(profile))
}

fn load_star_file(profile: &Path) -> Result<LoadedStarFile, &'static str> {
    if !validate_profile_dir(profile)? {
        return Ok(LoadedStarFile {
            file: StarFile::empty(),
            read_only: false,
            corrupt: false,
        });
    }
    let state_dir = profile.join(STATE_DIR_NAME);
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(LoadedStarFile {
                file: StarFile::empty(),
                read_only: false,
                corrupt: false,
            });
        }
        Err(_) => return Err(REQUEST_FAILED),
    }

    let path = state_dir.join(STAR_FILE_NAME);
    let lmeta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(LoadedStarFile {
                file: StarFile::empty(),
                read_only: false,
                corrupt: false,
            });
        }
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) || lmeta.len() > MAX_STAR_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }

    let file = match File::open(&path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(LoadedStarFile {
                file: StarFile::empty(),
                read_only: false,
                corrupt: false,
            });
        }
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() > MAX_STAR_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }

    let mut bytes = Vec::with_capacity(fmeta.len().min(MAX_STAR_FILE_BYTES) as usize);
    file.take(MAX_STAR_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_STAR_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }

    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(LoadedStarFile {
            file: StarFile::empty(),
            read_only: false,
            corrupt: true,
        });
    };
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let Ok(raw) = serde_json::from_str::<Value>(trimmed) else {
        return Ok(LoadedStarFile {
            file: StarFile::empty(),
            read_only: false,
            corrupt: true,
        });
    };
    let Some(obj) = raw.as_object() else {
        return Ok(LoadedStarFile {
            file: StarFile::empty(),
            read_only: false,
            corrupt: true,
        });
    };
    let Some(version) = obj.get("version").and_then(json_i64) else {
        return Ok(LoadedStarFile {
            file: StarFile::empty(),
            read_only: false,
            corrupt: true,
        });
    };
    if version < 1 {
        return Ok(LoadedStarFile {
            file: StarFile::empty(),
            read_only: false,
            corrupt: true,
        });
    }
    if version > GITHUB_STAR_VERSION {
        // Newer file format: leave untouched on disk and never overwrite.
        return Ok(LoadedStarFile {
            file: StarFile::empty(),
            read_only: true,
            corrupt: false,
        });
    }

    Ok(LoadedStarFile {
        file: parse_star_file(obj),
        read_only: false,
        corrupt: false,
    })
}

fn parse_star_file(obj: &Map<String, Value>) -> StarFile {
    let mut days = Vec::new();
    if let Some(arr) = obj.get("days").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && is_day_string(s)
                && !days.iter().any(|existing: &String| existing == s)
            {
                days.push(s.to_owned());
            }
        }
    }
    if days.len() > MIN_DAYS {
        let drop_count = days.len() - MIN_DAYS;
        days.drain(..drop_count);
    }

    let dismissed_at = obj
        .get("dismissedAt")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite());

    StarFile {
        days,
        turns: parse_count(obj.get("turns")),
        starred: obj.get("starred") == Some(&Value::Bool(true)),
        opened: obj.get("opened") == Some(&Value::Bool(true)),
        dismissals: parse_count(obj.get("dismissals")).min(MAX_DISMISSALS),
        dismissed_at,
        turns_at_dismissal: parse_count(obj.get("turnsAtDismissal")),
        card_due: obj.get("cardDue") == Some(&Value::Bool(true)),
    }
}

fn parse_count(value: Option<&Value>) -> u64 {
    match value.and_then(json_i64) {
        Some(n) if n > 0 => (n as u64).min(MAX_COUNT),
        _ => 0,
    }
}

fn json_u64(value: &Value) -> Option<u64> {
    json_i64(value).and_then(|n| (n > 0).then_some(n as u64))
}

fn is_day_string(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn system_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn local_day(now_ms: i64) -> String {
    let ts = Timestamp::from_millisecond(now_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    let date = ts.to_zoned(TimeZone::system()).date();
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

fn corrupt_backup_path(file: &Path, now_ms: i64) -> PathBuf {
    let ts = Timestamp::from_millisecond(now_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    let stamp = ts.to_string().replace([':', '.'], "-");
    let mut os = file.as_os_str().to_os_string();
    os.push(format!(".corrupt-{stamp}.json"));
    PathBuf::from(os)
}

// ---------------------------------------------------------------------------
// Safe `gh` CLI resolution and bounded execution (no shell, no project cwd)
// ---------------------------------------------------------------------------

struct GhOutput {
    code: Option<i32>,
    stderr: String,
    timed_out: bool,
}

fn classify_check_output(code: Option<i32>, stderr: &str, timed_out: bool) -> StarCheck {
    if timed_out {
        return StarCheck::Unavailable;
    }
    match code {
        Some(0) => StarCheck::Starred,
        Some(1) if stderr.contains("(HTTP 404)") => StarCheck::NotStarred,
        _ => StarCheck::Unavailable,
    }
}

fn resolve_system_gh() -> Option<PathBuf> {
    let path_env = std::env::var("PATH").ok()?;
    let pathext_env = match std::env::var("PATHEXT") {
        Ok(val) => Some(val),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => return None,
    };
    resolve_gh_exe(&path_env, pathext_env.as_deref(), cfg!(windows))
}

fn resolve_gh_exe(path_env: &str, pathext_env: Option<&str>, is_windows: bool) -> Option<PathBuf> {
    let dirs = parse_safe_path_dirs(path_env, is_windows);
    if is_windows {
        let exts = windows_native_pathext(pathext_env);
        for dir in &dirs {
            for ext in &exts {
                let candidate = Path::new(dir).join(format!("gh{ext}"));
                let Ok(meta) = fs::metadata(&candidate) else {
                    continue;
                };
                if !meta.is_file() || meta.len() == 0 {
                    continue;
                }
                let Ok(canon) = fs::canonicalize(&candidate) else {
                    continue;
                };
                if is_windows_native_exe(&canon) {
                    return Some(candidate);
                }
            }
        }
        None
    } else {
        for dir in &dirs {
            let candidate = Path::new(dir).join("gh");
            if is_unix_executable(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

fn windows_native_pathext(pathext: Option<&str>) -> Vec<&'static str> {
    // Only native executables are ever launched; never invoke `.cmd`/`.bat` shims.
    let raw = pathext
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".COM;.EXE");
    let mut out = Vec::new();
    for item in raw.split(';') {
        let ext = item.trim();
        if ext.eq_ignore_ascii_case(".exe") && !out.contains(&".exe") {
            out.push(".exe");
        } else if ext.eq_ignore_ascii_case(".com") && !out.contains(&".com") {
            out.push(".com");
        }
    }
    if out.is_empty() {
        out.push(".exe");
        out.push(".com");
    }
    out
}

fn is_windows_native_exe(canon: &Path) -> bool {
    let Some(s) = canon.to_str() else {
        return false;
    };
    let base = s
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    match base.rfind('.') {
        Some(pos) if pos > 0 => {
            base[pos..].eq_ignore_ascii_case(".exe") || base[pos..].eq_ignore_ascii_case(".com")
        }
        _ => false,
    }
}

fn is_unix_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn is_windows_drive_abs(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn parse_safe_path_dirs(raw: &str, is_windows: bool) -> Vec<String> {
    let sep = if is_windows { ';' } else { ':' };
    raw.split(sep)
        .filter_map(|entry| {
            let trimmed = entry.trim();
            let cleaned = if is_windows
                && trimmed.len() >= 2
                && trimmed.starts_with('"')
                && trimmed.ends_with('"')
            {
                trimmed[1..trimmed.len() - 1].trim()
            } else {
                trimmed
            };
            let ok = !cleaned.is_empty()
                && !cleaned.chars().any(char::is_control)
                && !cleaned.split(['/', '\\']).any(|seg| seg == "..")
                && if is_windows {
                    !cleaned.contains('"')
                        && !cleaned.starts_with(r"\\")
                        && !cleaned.starts_with("//")
                        && !cleaned.starts_with(r"\??\")
                        && is_windows_drive_abs(cleaned)
                } else {
                    cleaned.starts_with('/')
                };
            ok.then(|| cleaned.to_owned())
        })
        .collect()
}

fn run_gh(exe: &Path, args: &[&str], timeout: Duration, cancel: &AtomicBool) -> Option<GhOutput> {
    let safe_cwd = exe
        .parent()
        .filter(|d| fs::metadata(d).is_ok_and(|m| m.is_dir()))?;
    let mut cmd = Command::new(exe);
    // Always run `gh` from its own executable directory, never a project cwd.
    cmd.current_dir(safe_cwd)
        .args(args)
        .env("GH_HOST", "github.com")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("NO_COLOR", "1")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    for key in REMOVED_ENV {
        cmd.env_remove(key);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1")
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }

    let mut guard = ChildGuard::spawn(&mut cmd)?;
    let stderr_rx = guard.child.stderr.take().map(spawn_bounded_reader);

    let deadline = Instant::now() + timeout;
    let Some(status) = guard.wait_until(deadline, cancel) else {
        guard.terminate_and_reap();
        return Some(GhOutput {
            code: None,
            stderr: String::new(),
            timed_out: true,
        });
    };

    let stderr_bytes = stderr_rx
        .and_then(|rx| rx.recv_timeout(Duration::from_millis(500)).ok())
        .unwrap_or_default();

    Some(GhOutput {
        code: status.code(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        timed_out: false,
    })
}

fn spawn_bounded_reader(mut reader: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut out = Vec::new();
        let mut chunk = [0u8; READ_CHUNK_BYTES];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let room = MAX_STDERR_BYTES.saturating_sub(out.len());
                    if room > 0 {
                        out.extend_from_slice(&chunk[..n.min(room)]);
                    }
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = tx.send(out);
    });
    rx
}

struct ChildGuard {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    cached_status: Option<ExitStatus>,
    reaped: bool,
}

impl ChildGuard {
    fn spawn(cmd: &mut Command) -> Option<Self> {
        let mut child = cmd.spawn().ok()?;
        let (mut cached_status, mut reaped) = (None, false);
        #[cfg(windows)]
        let job = {
            use std::os::windows::io::AsRawHandle;
            let Ok(job) = crate::pty::windows_job::WindowsJobGroup::create() else {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            };
            match job.assign_process(child.as_raw_handle()) {
                Ok(()) => Some(job),
                Err(_) => match child.try_wait() {
                    Ok(Some(status)) => {
                        cached_status = Some(status);
                        reaped = true;
                        None
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                },
            }
        };
        Some(Self {
            child,
            #[cfg(windows)]
            job,
            cached_status,
            reaped,
        })
    }

    fn wait_until(&mut self, deadline: Instant, cancel: &AtomicBool) -> Option<ExitStatus> {
        if let Some(status) = self.cached_status.take() {
            return Some(status);
        }
        if self.reaped {
            return None;
        }
        let status = wait_child_until(&mut self.child, deadline, cancel);
        if status.is_some() {
            self.reaped = true;
        }
        status
    }

    fn terminate_and_reap(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.reaped {
            self.terminate_and_reap();
        }
    }
}

#[cfg(windows)]
fn wait_child_until(
    child: &mut Child,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Option<ExitStatus> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return child.try_wait().ok().flatten();
        }
        let slice_ms = remaining.as_millis().min(50) as u32;
        if slice_ms > 0 {
            // SAFETY: `child` owns a live process handle for this call.
            if unsafe { WaitForSingleObject(child.as_raw_handle(), slice_ms) } == WAIT_OBJECT_0 {
                return child.wait().ok();
            }
        }
    }
}

#[cfg(not(windows))]
fn wait_child_until(
    child: &mut Child,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Option<ExitStatus> {
    let mut sleep_ms = 1u64;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return child.try_wait().ok().flatten();
        }
        thread::sleep(remaining.min(Duration::from_millis(sleep_ms)));
        sleep_ms = (sleep_ms * 2).min(15);
    }
}
