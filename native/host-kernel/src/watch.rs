//! Cross-platform filesystem watcher backed by `notify`.
//! Each `NativeWatch` owns a single OS watcher instance (a single `inotify` FD
//! on Linux even when watching thousands of directories) and one coordinator
//! thread, keeping all setup, target updates and teardown off the JS event loop.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use napi::Status;
use napi::bindgen_prelude::{AsyncTask, Env, Error, PromiseRaw, Result, Task};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi_derive::napi;
use notify::event::{AccessKind, AccessMode};
use notify::{Config, ErrorKind, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::{oneshot, watch};

const DEFAULT_COALESCE_MS: u64 = 16;
const MAX_COALESCE_MS: u64 = 250;
const DEFAULT_MAX_BATCH_ENTRIES: usize = 256;
const MIN_BATCH_ENTRIES: usize = 16;
const MAX_BATCH_ENTRIES: usize = 2048;
const MAX_PENDING_RAW_EVENTS: usize = 4096;
const MAX_PENDING_ERRORS: usize = 32;
const QUEUE_FULL_RETRY_MS: u64 = 16;

type WatchListener =
    ThreadsafeFunction<NativeWatchEvent, (), NativeWatchEvent, Status, false, true, 16>;

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeWatchTarget {
    pub id: String,
    pub path: String,
    pub boundary: Option<String>,
    pub recursive: bool,
    pub required: bool,
    pub watch_missing: Option<bool>,
}

#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct NativeWatchFilter {
    pub entries_only: Option<bool>,
    pub ignore_top_level: Option<Vec<String>>,
    pub ignore_dir_segments: Option<Vec<String>>,
    pub ignore_basenames: Option<Vec<String>>,
    pub ignore_suffixes: Option<Vec<String>>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeWatchOptions {
    pub targets: Vec<NativeWatchTarget>,
    pub coalesce_ms: Option<u32>,
    pub max_batch_entries: Option<u32>,
    pub filter: Option<NativeWatchFilter>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeWatchEntry {
    pub target_id: String,
    pub path: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeWatchEvent {
    pub kind: String,
    pub entries: Vec<NativeWatchEntry>,
    pub truncated: bool,
    pub rescan: bool,
    pub fatal: bool,
    pub message: Option<String>,
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct CompiledFilter {
    entries_only: bool,
    ignore_top_level: HashSet<String>,
    ignore_dir_segments: HashSet<String>,
    ignore_basenames: HashSet<String>,
    ignore_suffixes: Vec<String>,
}

impl CompiledFilter {
    fn from_option(filter: Option<NativeWatchFilter>) -> Self {
        let Some(filter) = filter else {
            return Self::default();
        };
        Self {
            entries_only: filter.entries_only.unwrap_or(false),
            ignore_top_level: filter
                .ignore_top_level
                .unwrap_or_default()
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect(),
            ignore_dir_segments: filter
                .ignore_dir_segments
                .unwrap_or_default()
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect(),
            ignore_basenames: filter
                .ignore_basenames
                .unwrap_or_default()
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect(),
            ignore_suffixes: filter
                .ignore_suffixes
                .unwrap_or_default()
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect(),
        }
    }

    fn should_ignore(&self, relative: &str) -> bool {
        if relative.is_empty() {
            return false;
        }
        let mut parts = relative.split('/').filter(|s| !s.is_empty());
        let Some(first) = parts.next() else {
            return false;
        };
        if self.ignore_top_level.contains(first) {
            return true;
        }
        let mut last = first;
        for next in parts {
            // `last` is a parent directory segment of the entry.
            if self.ignore_dir_segments.contains(last) {
                return true;
            }
            last = next;
        }
        if self.ignore_basenames.contains(last) {
            return true;
        }
        self.ignore_suffixes
            .iter()
            .any(|suffix| last.ends_with(suffix.as_str()))
    }
}

#[derive(Debug, Clone)]
struct TargetRef {
    id: String,
    recursive: bool,
    wait_for: Option<std::ffi::OsString>,
}

#[derive(Debug)]
struct WatchedDir {
    watch_path: PathBuf,
    canonical_path: PathBuf,
    #[cfg(unix)]
    dev_ino: (u64, u64),
    #[cfg(windows)]
    created: u64,
    recursive: bool,
    required: bool,
    targets: Vec<TargetRef>,
}

struct PendingBatch {
    entries: Vec<NativeWatchEntry>,
    seen: HashSet<(String, String)>,
    truncated: bool,
    rescan: bool,
    rescan_message: Option<String>,
    window_deadline: Option<Instant>,
    last_flush: Option<Instant>,
}

impl PendingBatch {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            seen: HashSet::new(),
            truncated: false,
            rescan: false,
            rescan_message: None,
            window_deadline: None,
            last_flush: None,
        }
    }

    fn has_data(&self) -> bool {
        !self.entries.is_empty() || self.truncated || self.rescan
    }

    fn push(&mut self, target_id: String, path: String, max_entries: usize) {
        let key = (target_id.clone(), path.clone());
        if self.seen.contains(&key) {
            return;
        }
        if self.entries.len() >= max_entries {
            self.truncated = true;
            return;
        }
        self.seen.insert(key);
        self.entries.push(NativeWatchEntry { target_id, path });
    }

    fn mark_rescan(&mut self, message: Option<&str>) {
        self.rescan = true;
        if self.rescan_message.is_none()
            && let Some(msg) = message
        {
            self.rescan_message = Some(msg.to_string());
        }
    }

    fn take_event(&mut self) -> NativeWatchEvent {
        let kind = if self.rescan && self.entries.is_empty() {
            "overflow".to_string()
        } else {
            "change".to_string()
        };
        let entries = std::mem::take(&mut self.entries);
        self.seen.clear();
        let truncated = std::mem::replace(&mut self.truncated, false);
        let rescan = std::mem::replace(&mut self.rescan, false);
        let message = self.rescan_message.take();
        NativeWatchEvent {
            kind,
            entries,
            truncated,
            rescan,
            fatal: false,
            message,
            target_id: None,
        }
    }
}

enum Command {
    UpdateTargets {
        targets: Vec<NativeWatchTarget>,
        reply: oneshot::Sender<std::result::Result<(), String>>,
    },
    UpdateFilter(CompiledFilter),
}

struct Mailbox {
    closed: bool,
    listener: Option<WatchListener>,
    commands: VecDeque<Command>,
    events: VecDeque<notify::Result<Event>>,
    overflowed: bool,
}

impl Mailbox {
    fn new() -> Self {
        Self {
            closed: false,
            listener: None,
            commands: VecDeque::new(),
            events: VecDeque::new(),
            overflowed: false,
        }
    }
}

struct SharedState {
    closed: AtomicBool,
    mailbox: Mutex<Mailbox>,
    cvar: Condvar,
    done: watch::Sender<bool>,
}

impl SharedState {
    fn new() -> Self {
        Self {
            closed: AtomicBool::new(false),
            mailbox: Mutex::new(Mailbox::new()),
            cvar: Condvar::new(),
            done: watch::channel(false).0,
        }
    }

    fn push_notify(&self, event: notify::Result<Event>) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let mut mailbox = lock_unpoisoned(&self.mailbox);
        if mailbox.closed {
            return;
        }
        if mailbox.events.len() >= MAX_PENDING_RAW_EVENTS {
            mailbox.overflowed = true;
        } else {
            mailbox.events.push_back(event);
        }
        self.cvar.notify_one();
    }

    fn begin_close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let detached_listener = {
            let mut mailbox = lock_unpoisoned(&self.mailbox);
            mailbox.closed = true;
            mailbox.events.clear();
            let listener = mailbox.listener.take();
            self.cvar.notify_all();
            listener
        };
        drop(detached_listener);
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(windows)]
fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

#[cfg(not(windows))]
fn strip_windows_verbatim(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn watch_path_for_os(canonical: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let stripped = strip_windows_verbatim(canonical);
        // Keep the verbatim prefix for paths approaching Windows MAX_PATH.
        if stripped.as_os_str().len() < 240 {
            stripped
        } else {
            canonical.to_path_buf()
        }
    }
    #[cfg(not(windows))]
    {
        canonical.to_path_buf()
    }
}

fn normalize_key(path: &Path) -> String {
    let stripped = strip_windows_verbatim(path);
    let raw = stripped.to_string_lossy();
    #[cfg(windows)]
    {
        let normalized = raw.replace('/', "\\");
        let trimmed = normalized.trim_end_matches('\\');
        if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
            format!("{}\\", trimmed.to_ascii_lowercase())
        } else {
            trimmed.to_lowercase()
        }
    }
    #[cfg(not(windows))]
    {
        if raw == "/" {
            "/".to_string()
        } else {
            raw.trim_end_matches('/').to_string()
        }
    }
}

fn components_equal(left: &Component<'_>, right: &Component<'_>) -> bool {
    #[cfg(windows)]
    {
        left.as_os_str().to_string_lossy().to_lowercase()
            == right.as_os_str().to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn path_within(candidate: &Path, boundary: &Path) -> bool {
    let cand = strip_windows_verbatim(candidate);
    let bound = strip_windows_verbatim(boundary);
    let mut cand_iter = cand.components();
    for bound_comp in bound.components() {
        let Some(cand_comp) = cand_iter.next() else {
            return false;
        };
        if !components_equal(&cand_comp, &bound_comp) {
            return false;
        }
    }
    true
}

fn strip_prefix_relative(event_path: &Path, base_dir: &Path) -> Option<String> {
    let event = strip_windows_verbatim(event_path);
    let base = strip_windows_verbatim(base_dir);
    let mut event_iter = event.components();
    for base_comp in base.components() {
        let event_comp = event_iter.next()?;
        if !components_equal(&event_comp, &base_comp) {
            return None;
        }
    }
    let mut segments = Vec::new();
    for comp in event_iter {
        match comp {
            Component::Normal(part) => segments.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(segments.join("/"))
}

fn sanitize_io_error(err: &io::Error) -> String {
    format!("Filesystem watch I/O error ({:?})", err.kind())
}

fn sanitize_notify_error(err: &notify::Error) -> String {
    match &err.kind {
        ErrorKind::MaxFilesWatch => "System file watch limit reached".to_string(),
        ErrorKind::Io(io_err) => sanitize_io_error(io_err),
        _ => "Filesystem watcher reported an error".to_string(),
    }
}

fn is_systemic_notify_error(err: &notify::Error) -> bool {
    match &err.kind {
        ErrorKind::MaxFilesWatch => true,
        ErrorKind::Io(io_err) => !matches!(
            io_err.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        ),
        _ => false,
    }
}

// An agent can be installed before its settings folder exists. Only subscribe
// to the next missing component, never recursively to a wider ancestor.
fn resolve_target(target: &NativeWatchTarget) -> io::Result<(PathBuf, Option<std::ffi::OsString>)> {
    let mut path = Path::new(&target.path);
    let mut wait_for = None;
    loop {
        match fs::canonicalize(path) {
            Ok(canonical) => return Ok((canonical, wait_for)),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && !target.required
                    && !target.recursive
                    && target.watch_missing == Some(true) =>
            {
                let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                    return Err(error);
                };
                wait_for = Some(name.to_os_string());
                path = parent;
            }
            Err(error) => return Err(error),
        }
    }
}

fn resolve_desired_dirs(
    targets: Vec<NativeWatchTarget>,
) -> std::result::Result<HashMap<String, WatchedDir>, String> {
    let mut boundary_cache: HashMap<String, PathBuf> = HashMap::new();
    let mut desired: HashMap<String, WatchedDir> = HashMap::new();

    for target in targets {
        if target.path.is_empty() || target.path.contains('\0') {
            if target.required {
                return Err("Invalid watch target path".to_string());
            }
            continue;
        }

        let canonical_boundary = if let Some(ref boundary) = target.boundary {
            if boundary.is_empty() || boundary.contains('\0') {
                if target.required {
                    return Err("Invalid watch boundary path".to_string());
                }
                continue;
            }
            if let Some(cached) = boundary_cache.get(boundary) {
                Some(cached.clone())
            } else {
                let resolved = fs::canonicalize(boundary).map_err(|err| sanitize_io_error(&err))?;
                if !resolved.is_dir() {
                    return Err("Watch boundary is not a directory".to_string());
                }
                boundary_cache.insert(boundary.clone(), resolved.clone());
                Some(resolved)
            }
        } else {
            None
        };

        let (canonical_target, wait_for) = match resolve_target(&target) {
            Ok(path) => path,
            Err(err) => {
                if target.required {
                    return Err(sanitize_io_error(&err));
                }
                continue;
            }
        };

        if let Some(ref boundary) = canonical_boundary
            && !path_within(&canonical_target, boundary)
        {
            if target.required {
                return Err("Watch target escapes allowed root".to_string());
            }
            continue;
        }

        let target_meta = match fs::metadata(&canonical_target) {
            Ok(meta) => meta,
            Err(err) => {
                if target.required {
                    return Err(sanitize_io_error(&err));
                }
                continue;
            }
        };

        if !target_meta.is_dir() {
            if target.required {
                return Err("Watch target is not a directory".to_string());
            }
            continue;
        }

        #[cfg(unix)]
        let dev_ino = {
            use std::os::unix::fs::MetadataExt;
            (target_meta.dev(), target_meta.ino())
        };

        let key = normalize_key(&canonical_target);
        let entry = desired.entry(key).or_insert_with(|| WatchedDir {
            watch_path: watch_path_for_os(&canonical_target),
            canonical_path: canonical_target,
            #[cfg(unix)]
            dev_ino,
            #[cfg(windows)]
            created: std::os::windows::fs::MetadataExt::creation_time(&target_meta),
            recursive: target.recursive,
            required: target.required,
            targets: Vec::new(),
        });
        entry.recursive = entry.recursive || target.recursive;
        entry.required = entry.required || target.required;
        if !entry.targets.iter().any(|item| item.id == target.id) {
            entry.targets.push(TargetRef {
                id: target.id,
                recursive: target.recursive,
                wait_for,
            });
        }
    }

    Ok(desired)
}

fn apply_targets(
    watcher: &mut RecommendedWatcher,
    watched: &mut HashMap<String, WatchedDir>,
    targets: Vec<NativeWatchTarget>,
) -> std::result::Result<Option<String>, String> {
    let mut desired = resolve_desired_dirs(targets)?;
    let mut warning = None;
    // Keep existing OS watches when the requested path, mode and identity match.
    // The logical targets sharing a directory may still have changed.
    watched.retain(|key, current| {
        if let Some(next) = desired.get_mut(key) {
            #[cfg(unix)]
            let same = current.dev_ino == next.dev_ino;
            #[cfg(windows)]
            let same = current.created == next.created;
            #[cfg(not(any(unix, windows)))]
            let same = true;
            if same && current.recursive == next.recursive {
                current.targets = std::mem::take(&mut next.targets);
                current.required = next.required;
                return true;
            }
        }
        // Deleted directories may already have lost their watch.
        if let Err(err) = watcher.unwatch(&current.watch_path)
            && is_systemic_notify_error(&err)
        {
            warning.get_or_insert_with(|| sanitize_notify_error(&err));
        }
        false
    });

    for (key, next) in desired {
        if next.targets.is_empty() {
            continue;
        }
        let mode = if next.recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        match watcher.watch(&next.watch_path, mode) {
            Ok(()) => {
                watched.insert(key, next);
            }
            Err(err) if next.required => return Err(sanitize_notify_error(&err)),
            Err(err) if is_systemic_notify_error(&err) => {
                warning.get_or_insert_with(|| sanitize_notify_error(&err));
            }
            Err(_) => {} // An optional folder may disappear between discovery and watch().
        }
    }
    Ok(warning)
}

fn is_relevant_event(event: &Event, entries_only: bool) -> bool {
    if event.need_rescan() {
        return true;
    }
    if entries_only {
        return matches!(
            event.kind,
            EventKind::Create(_)
                | EventKind::Remove(_)
                | EventKind::Modify(notify::event::ModifyKind::Name(_))
                | EventKind::Any
        );
    }
    if matches!(
        event.kind,
        EventKind::Access(AccessKind::Close(AccessMode::Write))
    ) {
        return true;
    }
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    if matches!(event.kind, EventKind::Other) {
        return !event.paths.is_empty();
    }
    true
}

fn match_watched_dir<'a>(
    watched: &'a HashMap<String, WatchedDir>,
    event_path: &Path,
) -> Option<(&'a WatchedDir, String)> {
    let stripped = strip_windows_verbatim(event_path);
    let mut current: Option<&Path> = Some(stripped.as_path());
    while let Some(dir) = current {
        let key = normalize_key(dir);
        if let Some(entry) = watched.get(&key)
            && let Some(relative) = strip_prefix_relative(&stripped, &entry.canonical_path)
        {
            let nested = relative.contains('/');
            if entry.recursive || !nested {
                return Some((entry, relative));
            }
        }
        current = dir.parent();
    }
    None
}

fn record_notify_event(
    event: &Event,
    watched: &HashMap<String, WatchedDir>,
    filter: &CompiledFilter,
    batch: &mut PendingBatch,
    max_entries: usize,
) {
    if event.need_rescan() {
        batch.mark_rescan(Some("Filesystem watch event queue overflowed"));
    }
    if !is_relevant_event(event, filter.entries_only) {
        return;
    }
    if event.paths.is_empty() {
        if !event.need_rescan() {
            if watched.len() == 1
                && let Some(only) = watched.values().next()
                && let Some(first) = only.targets.first()
            {
                batch.push(first.id.clone(), String::new(), max_entries);
            } else {
                batch.push(String::new(), String::new(), max_entries);
            }
        }
        return;
    }
    for raw_path in &event.paths {
        let Some((dir, relative)) = match_watched_dir(watched, raw_path) else {
            continue;
        };
        if filter.should_ignore(&relative) {
            continue;
        }
        let nested = relative.contains('/');
        for target in &dir.targets {
            if nested && !target.recursive {
                continue;
            }
            if let Some(name) = &target.wait_for {
                if relative.is_empty()
                    || components_equal(
                        &Component::Normal(name),
                        &Component::Normal(relative.as_ref()),
                    )
                {
                    batch.push(target.id.clone(), String::new(), max_entries);
                }
            } else {
                batch.push(target.id.clone(), relative.clone(), max_entries);
            }
        }
    }
}

// Cover a directory creation between resolving a missing target and attaching
// its parent watch. Subsequent creations arrive via the watcher itself.
fn check_new_directories(
    watched: &HashMap<String, WatchedDir>,
    batch: &mut PendingBatch,
    max_entries: usize,
) {
    for dir in watched.values() {
        for target in &dir.targets {
            if let Some(next) = &target.wait_for
                && dir.watch_path.join(next).is_dir()
            {
                batch.push(target.id.clone(), String::new(), max_entries);
            }
        }
    }
}

fn push_pending_error(queue: &mut VecDeque<NativeWatchEvent>, event: NativeWatchEvent) {
    if queue.len() < MAX_PENDING_ERRORS {
        queue.push_back(event);
        return;
    }
    if event.fatal {
        // Never drop a fatal error when the bounded error queue is full.
        queue.pop_back();
        queue.push_back(event);
    } else if let Some(last) = queue.back_mut() {
        last.rescan = true;
    }
}

fn send_event(listener: &WatchListener, state: &SharedState, event: NativeWatchEvent) -> Status {
    if state.closed.load(Ordering::Acquire) {
        return Status::Closing;
    }
    listener.call(event, ThreadsafeFunctionCallMode::NonBlocking)
}

fn run_coordinator(
    mut watcher: RecommendedWatcher,
    mut watched: HashMap<String, WatchedDir>,
    mut filter: CompiledFilter,
    coalesce: Duration,
    max_batch_entries: usize,
    initial_warning: Option<String>,
    state: Arc<SharedState>,
) {
    let mut listener: Option<WatchListener> = None;
    let mut batch = PendingBatch::new();
    check_new_directories(&watched, &mut batch, max_batch_entries);
    let mut pending_errors: VecDeque<NativeWatchEvent> = VecDeque::new();
    if let Some(warning) = initial_warning {
        pending_errors.push_back(NativeWatchEvent {
            kind: "error".to_string(),
            entries: Vec::new(),
            truncated: false,
            rescan: true,
            fatal: false,
            message: Some(warning),
            target_id: None,
        });
    }

    'worker: loop {
        let (commands, events, overflowed) = {
            let mut mailbox = lock_unpoisoned(&state.mailbox);
            loop {
                if mailbox.closed {
                    break 'worker;
                }
                if let Some(cb) = mailbox.listener.take() {
                    listener = Some(cb);
                }
                let has_work = !mailbox.commands.is_empty()
                    || !mailbox.events.is_empty()
                    || mailbox.overflowed;
                if has_work {
                    break;
                }
                let has_pending_output = !pending_errors.is_empty() || batch.has_data();
                let ready_to_flush = listener.is_some()
                    && has_pending_output
                    && batch
                        .window_deadline
                        .is_none_or(|deadline| Instant::now() >= deadline);
                if ready_to_flush {
                    break;
                }
                if listener.is_some()
                    && has_pending_output
                    && let Some(deadline) = batch.window_deadline
                {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let wait = deadline.saturating_duration_since(now);
                    let (guard, _) = state
                        .cvar
                        .wait_timeout(mailbox, wait)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    mailbox = guard;
                } else {
                    mailbox = state
                        .cvar
                        .wait(mailbox)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            }
            let commands = std::mem::take(&mut mailbox.commands);
            let events = std::mem::take(&mut mailbox.events);
            let overflowed = std::mem::replace(&mut mailbox.overflowed, false);
            (commands, events, overflowed)
        };

        for command in commands {
            match command {
                Command::UpdateFilter(next_filter) => {
                    filter = next_filter;
                }
                Command::UpdateTargets { targets, reply } => {
                    let result = apply_targets(&mut watcher, &mut watched, targets);
                    match result {
                        Ok(outcome) => {
                            check_new_directories(&watched, &mut batch, max_batch_entries);
                            if let Some(warning) = outcome {
                                push_pending_error(
                                    &mut pending_errors,
                                    NativeWatchEvent {
                                        kind: "error".to_string(),
                                        entries: Vec::new(),
                                        truncated: false,
                                        rescan: true,
                                        fatal: false,
                                        message: Some(warning),
                                        target_id: None,
                                    },
                                );
                            }
                            let _ = reply.send(Ok(()));
                        }
                        Err(err) => {
                            let _ = reply.send(Err(err));
                        }
                    }
                }
            }
        }

        if overflowed {
            batch.mark_rescan(Some("Filesystem watch event buffer overflowed"));
        }

        for item in events {
            match item {
                Ok(event) => {
                    record_notify_event(&event, &watched, &filter, &mut batch, max_batch_entries);
                }
                Err(err) => {
                    let fatal = is_systemic_notify_error(&err)
                        || watched
                            .values()
                            .any(|dir| dir.required && !dir.watch_path.exists());
                    push_pending_error(
                        &mut pending_errors,
                        NativeWatchEvent {
                            kind: "error".to_string(),
                            entries: Vec::new(),
                            truncated: false,
                            rescan: true,
                            fatal,
                            message: Some(sanitize_notify_error(&err)),
                            target_id: None,
                        },
                    );
                }
            }
        }

        let Some(ref cb) = listener else {
            continue;
        };

        while let Some(err_event) = pending_errors.pop_front() {
            let fatal = err_event.fatal;
            match send_event(cb, &state, err_event.clone()) {
                Status::Ok => {
                    batch.window_deadline = None;
                    if fatal {
                        state.begin_close();
                        break 'worker;
                    }
                }
                Status::QueueFull => {
                    pending_errors.push_front(err_event);
                    batch.window_deadline =
                        Some(Instant::now() + Duration::from_millis(QUEUE_FULL_RETRY_MS));
                    continue 'worker;
                }
                _ => {
                    break 'worker;
                }
            }
        }

        if batch.has_data() {
            let now = Instant::now();
            let can_flush_now = coalesce.is_zero()
                || batch
                    .last_flush
                    .is_none_or(|last| now.saturating_duration_since(last) >= coalesce)
                || batch
                    .window_deadline
                    .is_some_and(|deadline| now >= deadline);

            if can_flush_now {
                let payload = batch.take_event();
                match send_event(cb, &state, payload) {
                    Status::Ok => {
                        batch.last_flush = Some(Instant::now());
                        batch.window_deadline = None;
                    }
                    Status::QueueFull => {
                        batch.mark_rescan(Some("Filesystem watch callback queue overflowed"));
                        batch.window_deadline = Some(
                            Instant::now()
                                + coalesce.max(Duration::from_millis(QUEUE_FULL_RETRY_MS)),
                        );
                    }
                    _ => {
                        break 'worker;
                    }
                }
            } else if batch.window_deadline.is_none()
                && let Some(last) = batch.last_flush
            {
                batch.window_deadline = Some(last + coalesce);
            }
        }
    }

    // Release the JS callback immediately, then tear down the OS watcher off the JS thread.
    state.begin_close();
    drop(listener);
    drop(watcher);
    let leftover = std::mem::take(&mut lock_unpoisoned(&state.mailbox).commands);
    for command in leftover {
        if let Command::UpdateTargets { reply, .. } = command {
            let _ = reply.send(Ok(()));
        }
    }
    state.done.send_replace(true);
}

pub struct OpenWatchTask {
    options: Option<NativeWatchOptions>,
}

#[napi]
pub fn open_watch(options: NativeWatchOptions) -> AsyncTask<OpenWatchTask> {
    AsyncTask::new(OpenWatchTask {
        options: Some(options),
    })
}

impl Task for OpenWatchTask {
    type Output = NativeWatch;
    type JsValue = NativeWatch;

    fn compute(&mut self) -> Result<Self::Output> {
        let options = self
            .options
            .take()
            .ok_or_else(|| Error::from_reason("Missing watch options"))?;
        if options.targets.is_empty() {
            return Err(Error::from_reason("At least one watch target is required"));
        }

        let coalesce = Duration::from_millis(
            u64::from(options.coalesce_ms.unwrap_or(DEFAULT_COALESCE_MS as u32))
                .min(MAX_COALESCE_MS),
        );
        let max_batch_entries = (options
            .max_batch_entries
            .unwrap_or(DEFAULT_MAX_BATCH_ENTRIES as u32) as usize)
            .clamp(MIN_BATCH_ENTRIES, MAX_BATCH_ENTRIES);
        let filter = CompiledFilter::from_option(options.filter);

        let state = Arc::new(SharedState::new());
        let event_state = Arc::clone(&state);
        let config = Config::default().with_follow_symlinks(false);
        let mut watcher = RecommendedWatcher::new(
            move |res: notify::Result<Event>| {
                event_state.push_notify(res);
            },
            config,
        )
        .map_err(|err| Error::from_reason(sanitize_notify_error(&err)))?;

        let mut watched = HashMap::new();
        let outcome = apply_targets(&mut watcher, &mut watched, options.targets)
            .map_err(Error::from_reason)?;
        if watched.is_empty() {
            return Err(Error::from_reason("No watchable target directories found"));
        }

        let worker_state = Arc::clone(&state);
        let initial_warning = outcome;
        let spawn_result = thread::Builder::new()
            .name("kettu-fs-watch".into())
            .spawn(move || {
                run_coordinator(
                    watcher,
                    watched,
                    filter,
                    coalesce,
                    max_batch_entries,
                    initial_warning,
                    worker_state,
                );
            });

        if let Err(err) = spawn_result {
            state.begin_close();
            return Err(Error::from_reason(format!(
                "Failed to start filesystem watch thread ({:?})",
                err.kind()
            )));
        }

        Ok(NativeWatch {
            state,
            attached: AtomicBool::new(false),
        })
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

#[napi]
pub struct NativeWatch {
    state: Arc<SharedState>,
    attached: AtomicBool,
}

#[napi]
impl NativeWatch {
    #[napi]
    pub fn listen(&self, callback: WatchListener) -> Result<()> {
        if self.attached.swap(true, Ordering::AcqRel) {
            return Err(Error::from_reason("Watcher already attached"));
        }
        if self.state.closed.load(Ordering::Acquire) {
            drop(callback);
            return Ok(());
        }
        let mut mailbox = lock_unpoisoned(&self.state.mailbox);
        if mailbox.closed {
            drop(mailbox);
            drop(callback);
            return Ok(());
        }
        mailbox.listener = Some(callback);
        self.state.cvar.notify_one();
        Ok(())
    }

    #[napi]
    pub fn update_targets<'env>(
        &self,
        env: &'env Env,
        targets: Vec<NativeWatchTarget>,
    ) -> Result<PromiseRaw<'env, ()>> {
        let (reply, receiver) = oneshot::channel();
        {
            let mut mailbox = lock_unpoisoned(&self.state.mailbox);
            if mailbox.closed {
                return Err(Error::from_reason("Filesystem watcher closed"));
            }
            mailbox
                .commands
                .push_back(Command::UpdateTargets { targets, reply });
            self.state.cvar.notify_one();
        }
        env.spawn_future(async move {
            receiver
                .await
                .map_err(|_| Error::from_reason("Watch coordinator stopped"))?
                .map_err(Error::from_reason)
        })
    }

    #[napi]
    pub fn update_filter(&self, filter: Option<NativeWatchFilter>) -> Result<()> {
        if self.state.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        let compiled = CompiledFilter::from_option(filter);
        let mut mailbox = lock_unpoisoned(&self.state.mailbox);
        if !mailbox.closed {
            mailbox.commands.push_back(Command::UpdateFilter(compiled));
            self.state.cvar.notify_one();
        }
        Ok(())
    }

    #[napi]
    pub fn close<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let mut done = self.state.done.subscribe();
        self.state.begin_close();
        env.spawn_future(async move {
            done.wait_for(|done| *done)
                .await
                .map_err(|_| Error::from_reason("Watch coordinator stopped"))?;
            Ok(())
        })
    }
}

impl Drop for NativeWatch {
    fn drop(&mut self) {
        self.state.begin_close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "kettu-watch-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn discovery_skips_content_writes_but_keeps_directory_entry_changes() {
        use notify::event::{CreateKind, DataChange, ModifyKind, RemoveKind, RenameMode};
        let write = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)));
        assert!(is_relevant_event(&write, false));
        assert!(!is_relevant_event(&write, true));
        for kind in [
            EventKind::Create(CreateKind::Folder),
            EventKind::Remove(RemoveKind::Folder),
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
        ] {
            assert!(is_relevant_event(&Event::new(kind), true));
        }
    }

    #[test]
    fn filter_ignores_git_and_lock_noise_without_hiding_real_entries() {
        let git_filter = CompiledFilter::from_option(Some(NativeWatchFilter {
            entries_only: None,
            ignore_top_level: Some(vec![
                "objects".into(),
                "logs".into(),
                "worktrees".into(),
                "fsmonitor--daemon".into(),
            ]),
            ignore_dir_segments: None,
            ignore_basenames: Some(vec![".DS_Store".into()]),
            ignore_suffixes: Some(vec![".lock".into()]),
        }));
        assert!(git_filter.should_ignore("objects/pack/pack-1.idx"));
        assert!(git_filter.should_ignore("logs/HEAD"));
        assert!(git_filter.should_ignore("index.lock"));
        assert!(git_filter.should_ignore("refs/heads/.DS_Store"));
        assert!(!git_filter.should_ignore("index"));
        assert!(!git_filter.should_ignore("HEAD"));
        assert!(!git_filter.should_ignore("refs/heads/main"));

        let files_filter = CompiledFilter::from_option(Some(NativeWatchFilter {
            entries_only: None,
            ignore_top_level: None,
            ignore_dir_segments: Some(vec![".git".into(), "node_modules".into()]),
            ignore_basenames: None,
            ignore_suffixes: None,
        }));
        assert!(files_filter.should_ignore(".git/index"));
        assert!(files_filter.should_ignore("sub/node_modules/pkg/index.js"));
        // Top-level directory entries themselves remain visible so creating/deleting them refreshes.
        assert!(!files_filter.should_ignore(".git"));
        assert!(!files_filter.should_ignore("node_modules"));
        assert!(!files_filter.should_ignore("src/app.ts"));
    }

    #[test]
    fn pending_batch_bounds_entries_and_flags_truncation_and_rescan() {
        let mut batch = PendingBatch::new();
        for i in 0..20 {
            batch.push("root".into(), format!("file-{i}.txt"), 16);
        }
        assert_eq!(batch.entries.len(), 16);
        assert!(batch.truncated);
        assert!(!batch.rescan);

        batch.mark_rescan(Some("queue overflow"));
        let event = batch.take_event();
        assert_eq!(event.kind, "change");
        assert_eq!(event.entries.len(), 16);
        assert!(event.truncated);
        assert!(event.rescan);
        assert_eq!(event.message.as_deref(), Some("queue overflow"));
        assert!(!batch.has_data());
    }

    #[test]
    fn missing_settings_watch_filters_siblings_and_catches_an_attach_race() {
        let root = unique_temp_dir("missing-settings");
        let target = NativeWatchTarget {
            id: "settings".into(),
            path: root
                .join("agent")
                .join("config")
                .to_string_lossy()
                .into_owned(),
            boundary: Some(root.to_string_lossy().into_owned()),
            recursive: false,
            required: false,
            watch_missing: Some(true),
        };
        let watched = resolve_desired_dirs(vec![target.clone()]).unwrap();
        let mut batch = PendingBatch::new();
        let create = |name: &str| {
            Event::new(EventKind::Create(notify::event::CreateKind::Folder))
                .add_path(root.join(name))
        };
        let filter = CompiledFilter::default();
        record_notify_event(&create("other"), &watched, &filter, &mut batch, 16);
        assert!(!batch.has_data());
        record_notify_event(&create("agent"), &watched, &filter, &mut batch, 16);
        let event = batch.take_event();
        assert_eq!(event.entries.len(), 1);
        assert!(event.entries[0].path.is_empty());
        assert_eq!(event.entries[0].target_id, "settings");
        fs::create_dir_all(&target.path).unwrap();
        check_new_directories(&watched, &mut batch, 16);
        assert_eq!(batch.take_event(), event);
        let updated = resolve_desired_dirs(vec![target]).unwrap();
        check_new_directories(&updated, &mut batch, 16);
        assert!(!batch.has_data());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn symlink_outside_boundary_is_rejected() {
        let root = unique_temp_dir("boundary-root");
        let outside = unique_temp_dir("boundary-outside");
        let inside = root.join("inside");
        fs::create_dir_all(&inside).expect("create inside dir");

        let escape_link = root.join("escape");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &escape_link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, &escape_link).is_ok();
        #[cfg(not(any(unix, windows)))]
        let linked = false;

        if linked {
            // Required target escaping boundary must error.
            let required_err = resolve_desired_dirs(vec![NativeWatchTarget {
                id: "escape".into(),
                path: escape_link.to_string_lossy().into_owned(),
                boundary: Some(root.to_string_lossy().into_owned()),
                recursive: false,
                required: true,
                watch_missing: None,
            }]);
            assert!(required_err.is_err());

            // Optional target escaping boundary is skipped while valid inside dir succeeds.
            let resolved = resolve_desired_dirs(vec![
                NativeWatchTarget {
                    id: "".into(),
                    path: root.to_string_lossy().into_owned(),
                    boundary: None,
                    recursive: false,
                    required: true,
                    watch_missing: None,
                },
                NativeWatchTarget {
                    id: "escape".into(),
                    path: escape_link.to_string_lossy().into_owned(),
                    boundary: Some(root.to_string_lossy().into_owned()),
                    recursive: false,
                    required: false,
                    watch_missing: None,
                },
                NativeWatchTarget {
                    id: "inside".into(),
                    path: inside.to_string_lossy().into_owned(),
                    boundary: Some(root.to_string_lossy().into_owned()),
                    recursive: false,
                    required: false,
                    watch_missing: None,
                },
            ])
            .expect("resolve desired dirs");
            assert_eq!(resolved.len(), 2);
            assert!(
                resolved
                    .values()
                    .all(|dir| !dir.targets.iter().any(|t| t.id == "escape"))
            );
        }

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn strip_prefix_relative_handles_component_boundaries() {
        let root = Path::new("/tmp/project");
        assert_eq!(
            strip_prefix_relative(Path::new("/tmp/project/src/a.ts"), root).as_deref(),
            Some("src/a.ts")
        );
        assert_eq!(strip_prefix_relative(root, root).as_deref(), Some(""));
        assert_eq!(
            strip_prefix_relative(Path::new("/tmp/project-other/a.ts"), root),
            None
        );
    }
}
