//! Native cold desktop catalog reader for `v: 1, op: "catalog"` frames.
//!
//! Reads authoritative persisted host state on a dedicated non-UI thread without
//! starting Node.js, matching `LiveClient.start()`, `ProjectDirectory.catalog()`,
//! `SessionDirectory.catalog()`, `Projects.list()`, and `SessionManager.list({ excludeArchived: true })`.
//!
//! Expected files under `profile` (all untrusted; symlinks/junctions are refused):
//! - `<profile>/update-resume.json` (delegates to Node if present)
//! - `<profile>/settings.json` (optional; `general.scratchRoot`, `general.scratchSessionSubdirs`)
//! - `<profile>/state/project-move` (delegates to Node if present)
//! - `<profile>/state/project-move-request.json` (delegates to Node if present)
//! - `<profile>/state/projects.json` (optional; schema `version: 1`)
//! - `<profile>/state/sessions.json` (optional; schema `version: 1`)
//! - `<profile>/state/sessions-unreadable.json` (delegates to Node if present)
//! - `<profile>/state/running-sessions.json` (optional; `version: 1`, delegates if non-empty)
//! - `<profile>/state/folder-questions.json` (optional; `version: 1`)
//! - `<profile>/state/workflow-suggestions.json` (optional; `version: 1`)
//! - `<profile>/state/agent-inbox.json` (optional; `version: 1`, muted senders)
//! - `<profile>/state/threads.db` and `-wal`/`-shm`/`-journal` sidecars (optional; SQLite
//!   read-only, bounded, never created, `PRAGMA user_version == 20`, checked against `sessions.json`)
//!
//! Any unsupported schema, pending migration, interrupted/unsettled state, corrupt data,
//! or cross-file inconsistency returns `Err("needs_host")` or `Err("host_start_failed")`
//! so the supervisor delegates to the full Node host rather than fabricating catalog state.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::params;
use serde_json::{Map, Number, Value};

const HOST_IS_WINDOWS: bool = cfg!(windows);

const PROJECTS_VERSION: u64 = 1;
const SESSIONS_VERSION: u64 = 1;
const RUNNING_SESSIONS_VERSION: u64 = 1;
const FOLDER_QUESTIONS_VERSION: u64 = 1;
const WORKFLOW_SUGGESTIONS_VERSION: u64 = 1;
const AGENT_INBOX_VERSION: u64 = 1;
const SETTINGS_VERSION: u64 = 1;
const THREAD_DB_SCHEMA_VERSION: i64 = 20;

const MAX_SAFE_INT: u64 = 9_007_199_254_740_991; // 2^53 - 1
const MAX_PROJECTS: usize = 4_096;
const MAX_SESSIONS: usize = 20_000;
const MAX_ENTRY_ID_UTF16: usize = 256;
const MAX_PATH_UTF16: usize = 32_768;
const MAX_PROJECT_FOLDERS: usize = 64;
const MAX_REMEMBERED_REPOSITORIES: usize = 200;
const MAX_SESSION_PULL_REQUESTS: usize = 20;
const MAX_WIRE_SESSION_PRS: usize = 32;
const MAX_DISMISSED_REFERENCES: usize = 200;
const MAX_LABEL_UTF16: usize = 160;
const MAX_GIT_ANCESTOR_DEPTH: usize = 64;
const MAX_SHALLOW_GIT_PROBES: usize = 128;

const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_AUX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SETTINGS_JSON_BYTES: usize = 4 * 1024 * 1024;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 500;

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;

const HARNESS_IDS: &[&str] = &[
    "claude-code",
    "codex",
    "opencode",
    "pi",
    "auggie",
    "codebuddy",
    "deepagents",
    "dimcode",
    "dirac",
    "glm",
    "nova",
    "qoder",
    "qoder-cn",
    "sigit",
    "agoragentic",
    "autohand",
    "antigravity",
    "gemini",
    "copilot",
    "qwen",
    "grok",
    "cline",
    "droid",
    "bob",
    "minimax",
    "cursor",
    "kimi",
    "amp",
    "goose",
    "kilo",
    "omp",
    "hermes",
    "muse",
    "codewhale",
    "deepseek",
    "harn",
    "kimchi",
    "devin",
    "cortex-code",
    "corust-agent",
    "crow-cli",
    "junie",
    "mistral-vibe",
    "poolside",
    "stakpak",
    "vtcode",
    "fast-agent",
    "minion",
    "zcode",
    "kiro",
    "trae",
    "deveco",
    "doubao",
    "gitlab-duo",
    "plugin",
    "external",
    "fake-agent",
];

const MULTI_AGENT_HARNESSES: &[&str] = &[
    "claude-code",
    "codex",
    "deepseek",
    "codebuddy",
    "antigravity",
    "zcode",
    "kiro",
    "trae",
];

/// Builds a cold `v: 1, op: "catalog"` frame directly from validated persisted profile files.
///
/// Returns an empty catalog for genuine empty profiles (even when `state/` or `threads.db` is
/// absent). Returns `Err("needs_host")` when migration, recovery, interrupted-session
/// reconciliation, or unknown schemas require the full Node host, and `Err("host_start_failed")`
/// when the profile path or internal state entries fail structural or symlink safety checks.
pub fn catalog(profile: &Path) -> Result<Value, &'static str> {
    catalog_for_platform(profile, HOST_IS_WINDOWS)
}

fn catalog_for_platform(profile: &Path, is_windows: bool) -> Result<Value, &'static str> {
    let profile_exists = validate_profile_root(profile)?;
    if !profile_exists {
        return Ok(empty_catalog_frame());
    }

    // Pending update-resume requires atomic Node consumption and interrupted reconciliation.
    if probe_rel_entry(profile, &["update-resume.json"])?.is_some() {
        return Err("needs_host");
    }

    let scratch_settings = load_scratch_settings(profile)?;

    let state_meta = probe_rel_entry(profile, &["state"])?;
    let Some((_, state_entry_meta)) = state_meta else {
        return Ok(empty_catalog_frame());
    };
    if !state_entry_meta.is_dir() {
        return Err("host_start_failed");
    }

    // Pending project folder move or unreadable-entries sidecar must be settled by Node.
    if probe_rel_entry(profile, &["state", "project-move"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move-request.json"])?.is_some()
        || probe_rel_entry(profile, &["state", "sessions-unreadable.json"])?.is_some()
    {
        return Err("needs_host");
    }

    check_running_sessions_file(profile)?;
    check_folder_questions_file(profile)?;
    let waiting_suggestions = load_waiting_suggestions(profile)?;
    let muted_senders = load_muted_senders(profile)?;

    let projects_file = match read_safe_json(
        profile,
        &["state", "projects.json"],
        MAX_PROJECTS_JSON_BYTES,
    )? {
        Some(raw) => parse_projects_file(&raw, is_windows)?,
        None => ParsedProjectsFile::default(),
    };

    // Delegate if bot workspace auto-cleanup has not run yet and bots/ exists with matching entries.
    if !projects_file.bot_workspaces_sorted && !projects_file.projects.is_empty() {
        if let Some((bots_path, bots_meta)) = probe_rel_entry(profile, &["bots"])? {
            if bots_meta.is_dir() {
                let bots_roots = resolve_root_variants(&bots_path, is_windows);
                if projects_file.projects.iter().any(|p| {
                    bots_roots
                        .iter()
                        .any(|root| is_in_bots_root(&p.path, root, is_windows))
                }) {
                    return Err("needs_host");
                }
            }
        }
    }

    let (sessions_present, sessions_list) = match read_safe_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )? {
        Some(raw) => (true, parse_sessions_file(&raw)?),
        None => (false, Vec::new()),
    };

    let mut sessions_by_id: HashMap<&str, &SessionRecord> =
        HashMap::with_capacity(sessions_list.len());
    for record in &sessions_list {
        if sessions_by_id.insert(record.id.as_str(), record).is_some() {
            return Err("needs_host");
        }
    }

    validate_threads_db(profile, sessions_present, &sessions_by_id)?;

    let mut handles = HandleMint::new();
    let projected_projects =
        build_projects_catalog(&projects_file.projects, is_windows, &mut handles)?;

    let scratch_ctx = ScratchContext::build(
        profile,
        &scratch_settings,
        &projects_file.projects,
        &sessions_list,
        is_windows,
    );

    let projected_sessions = build_sessions_catalog(
        &sessions_list,
        &sessions_by_id,
        &scratch_ctx,
        &waiting_suggestions,
        &muted_senders,
        is_windows,
        &mut handles,
    )?;

    let mut frame = Map::with_capacity(4);
    frame.insert("v".to_owned(), Value::Number(Number::from(1u64)));
    frame.insert("op".to_owned(), Value::String("catalog".to_owned()));
    frame.insert("projects".to_owned(), Value::Array(projected_projects));
    frame.insert("sessions".to_owned(), Value::Array(projected_sessions));
    Ok(Value::Object(frame))
}

fn empty_catalog_frame() -> Value {
    let mut frame = Map::with_capacity(4);
    frame.insert("v".to_owned(), Value::Number(Number::from(1u64)));
    frame.insert("op".to_owned(), Value::String("catalog".to_owned()));
    frame.insert("projects".to_owned(), Value::Array(Vec::new()));
    frame.insert("sessions".to_owned(), Value::Array(Vec::new()));
    Value::Object(frame)
}

// -----------------------------------------------------------------------------
// Symlink/junction-safe filesystem primitives and bounded readers
// -----------------------------------------------------------------------------

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn validate_profile_root(profile: &Path) -> Result<bool, &'static str> {
    let raw = profile.as_os_str();
    if raw.is_empty() {
        return Err("host_start_failed");
    }
    if profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("host_start_failed");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("host_start_failed");
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("host_start_failed"),
    }
}

fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    if segments.is_empty() {
        return Err("host_start_failed");
    }
    let mut current = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty()
            || *seg == "."
            || *seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains('\0')
        {
            return Err("host_start_failed");
        }
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("host_start_failed");
                }
                if !is_last {
                    if !meta.is_dir() {
                        return Err("host_start_failed");
                    }
                } else {
                    return Ok(Some((current, meta)));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("host_start_failed"),
        }
    }
    Ok(None)
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Result<File, &'static str> {
    if is_symlink_or_reparse(lstat_meta) || !lstat_meta.is_file() {
        return Err("host_start_failed");
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Opening with FILE_FLAG_OPEN_REPARSE_POINT prevents following a TOCTOU symlink swap.
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| "needs_host")?;
    let opened_meta = file.metadata().map_err(|_| "needs_host")?;
    if is_symlink_or_reparse(&opened_meta) || !opened_meta.is_file() {
        return Err("host_start_failed");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != lstat_meta.dev() || opened_meta.ino() != lstat_meta.ino() {
            return Err("host_start_failed");
        }
    }
    Ok(file)
}

fn read_safe_json(
    profile: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("host_start_failed");
    }
    if meta.len() > max_bytes as u64 {
        return Err("needs_host");
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "needs_host")?;
    if buf.len() > max_bytes {
        return Err("needs_host");
    }
    let value: Value = serde_json::from_slice(&buf).map_err(|_| "needs_host")?;
    Ok(Some(value))
}

// -----------------------------------------------------------------------------
// SQLite read-only validation of state/threads.db
// -----------------------------------------------------------------------------

fn validate_threads_db(
    profile: &Path,
    sessions_present: bool,
    sessions_by_id: &HashMap<&str, &SessionRecord>,
) -> Result<(), &'static str> {
    let db_entry = probe_rel_entry(profile, &["state", "threads.db"])?;
    let wal_entry = probe_rel_entry(profile, &["state", "threads.db-wal"])?;
    let shm_entry = probe_rel_entry(profile, &["state", "threads.db-shm"])?;
    let journal_entry = probe_rel_entry(profile, &["state", "threads.db-journal"])?;

    for sidecar in [&wal_entry, &shm_entry, &journal_entry] {
        if let Some((_, meta)) = sidecar {
            if !meta.is_file() {
                return Err("host_start_failed");
            }
        }
    }

    let Some((db_path, db_meta)) = db_entry else {
        if wal_entry.is_some() || shm_entry.is_some() || journal_entry.is_some() {
            return Err("needs_host");
        }
        return Ok(());
    };
    if !db_meta.is_file() {
        return Err("host_start_failed");
    }

    // Re-check file handle without following reparse points before handing the path to SQLite.
    let _guard_file = open_safe_regular_file(&db_path, &db_meta)?;
    drop(_guard_file);

    let conn = super::read_database(&db_path)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| "needs_host")?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DDL, false)
        .map_err(|_| "needs_host")?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)
        .map_err(|_| "needs_host")?;
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|_| "needs_host")?;

    let user_version: i64 = conn
        .query_row("PRAGMA user_version", params![], |row| row.get(0))
        .map_err(|_| "needs_host")?;
    if user_version != THREAD_DB_SCHEMA_VERSION {
        return Err("needs_host");
    }

    let mut stmt = conn
        .prepare(
            "SELECT session_id, agent_id, acp_session_id, next_pos, updated_at \
             FROM threads LIMIT ?1",
        )
        .map_err(|_| "needs_host")?;
    let limit_i64 = (MAX_SESSIONS as i64).saturating_add(1);
    let mut rows = stmt.query(params![limit_i64]).map_err(|_| "needs_host")?;

    let mut count: usize = 0;
    while let Some(row) = rows.next().map_err(|_| "needs_host")? {
        count += 1;
        if count > MAX_SESSIONS {
            return Err("needs_host");
        }
        let session_id: String = row.get(0).map_err(|_| "needs_host")?;
        let agent_id: String = row.get(1).map_err(|_| "needs_host")?;
        let _acp_session_id: String = row.get(2).map_err(|_| "needs_host")?;
        let next_pos: i64 = row.get(3).map_err(|_| "needs_host")?;
        let updated_at: i64 = row.get(4).map_err(|_| "needs_host")?;

        if session_id.is_empty()
            || !is_agent_id(&agent_id)
            || next_pos < 0
            || updated_at < 0
            || (updated_at as u64) > MAX_SAFE_INT
        {
            return Err("needs_host");
        }

        if !sessions_present {
            return Err("needs_host");
        }

        if let Some(record) = sessions_by_id.get(session_id.as_str()) {
            if record.agent_id != agent_id {
                let takeover_matches = record.has_pending_carry
                    && record.earlier_agents.iter().any(|prev| prev == &agent_id);
                if !takeover_matches {
                    return Err("needs_host");
                }
            }
        }
    }

    Ok(())
}

// -----------------------------------------------------------------------------
// Random UUIDv4 wire handles via getrandom::fill
// -----------------------------------------------------------------------------

struct HandleMint {
    used: HashSet<String>,
}

impl HandleMint {
    fn new() -> Self {
        Self {
            used: HashSet::new(),
        }
    }

    fn next(&mut self) -> Result<String, &'static str> {
        for _ in 0..8 {
            let uuid = random_uuid_v4()?;
            if self.used.insert(uuid.clone()) {
                return Ok(uuid);
            }
        }
        Err("host_start_failed")
    }
}

pub(super) fn random_uuid_v4() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "host_start_failed")?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    ))
}

// -----------------------------------------------------------------------------
// JSON scalar helpers
// -----------------------------------------------------------------------------

fn require_object(value: &Value) -> Result<&Map<String, Value>, &'static str> {
    value.as_object().ok_or("needs_host")
}

fn require_version(obj: &Map<String, Value>, expected: u64) -> Result<(), &'static str> {
    let version = obj.get("version").and_then(json_safe_nonneg_u64);
    if version == Some(expected) {
        Ok(())
    } else {
        Err("needs_host")
    }
}

fn json_safe_nonneg_u64(value: &Value) -> Option<u64> {
    let num = value.as_number()?;
    if let Some(u) = num.as_u64() {
        return (u <= MAX_SAFE_INT).then_some(u);
    }
    if let Some(i) = num.as_i64() {
        return (i >= 0 && (i as u64) <= MAX_SAFE_INT).then_some(i as u64);
    }
    let f = num.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_INT as f64 {
        Some(f as u64)
    } else {
        None
    }
}

fn json_time_f64(value: &Value) -> Option<f64> {
    let f = value.as_f64()?;
    (f.is_finite() && f >= 0.0).then_some(f)
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn has_control_char(s: &str) -> bool {
    s.chars().any(char::is_control)
}

fn parse_entry_id(value: &str) -> Option<&str> {
    if utf16_len(value) <= MAX_ENTRY_ID_UTF16
        && !value.trim().is_empty()
        && !has_control_char(value)
    {
        Some(value)
    } else {
        None
    }
}

// -----------------------------------------------------------------------------
// Auxiliary state files: settings, running-sessions, folder-questions,
// workflow-suggestions, agent-inbox
// -----------------------------------------------------------------------------

#[derive(Default)]
struct ScratchSettings {
    custom_root: Option<String>,
    session_subdirs: bool,
}

fn load_scratch_settings(profile: &Path) -> Result<ScratchSettings, &'static str> {
    let Some(raw) = read_safe_json(profile, &["settings.json"], MAX_SETTINGS_JSON_BYTES)? else {
        return Ok(ScratchSettings {
            custom_root: None,
            session_subdirs: true,
        });
    };
    let obj = require_object(&raw)?;
    if let Some(v) = obj.get("version") {
        let Some(ver) = json_safe_nonneg_u64(v) else {
            return Err("needs_host");
        };
        if ver > SETTINGS_VERSION {
            return Err("needs_host");
        }
    }
    let general = obj.get("general").and_then(Value::as_object);
    let custom_root = general
        .and_then(|g| g.get("scratchRoot"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !has_control_char(s) && s.len() <= 4096)
        .map(str::to_owned);
    let session_subdirs = general
        .and_then(|g| g.get("scratchSessionSubdirs"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Ok(ScratchSettings {
        custom_root,
        session_subdirs,
    })
}

fn check_running_sessions_file(profile: &Path) -> Result<(), &'static str> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "running-sessions.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(());
    };
    let obj = require_object(&raw)?;
    require_version(obj, RUNNING_SESSIONS_VERSION)?;
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("needs_host")?;
    if !sessions.is_empty() {
        // Active sessions from a prior launch require Node interrupted reconciliation.
        return Err("needs_host");
    }
    Ok(())
}

fn check_folder_questions_file(profile: &Path) -> Result<(), &'static str> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "folder-questions.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(());
    };
    let obj = require_object(&raw)?;
    require_version(obj, FOLDER_QUESTIONS_VERSION)?;
    if !obj.get("sessions").is_some_and(Value::is_object) {
        return Err("needs_host");
    }
    Ok(())
}

fn load_waiting_suggestions(profile: &Path) -> Result<HashMap<String, usize>, &'static str> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "workflow-suggestions.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(HashMap::new());
    };
    let obj = require_object(&raw)?;
    require_version(obj, WORKFLOW_SUGGESTIONS_VERSION)?;
    let suggestions = obj
        .get("suggestions")
        .and_then(Value::as_object)
        .ok_or("needs_host")?;

    let mut counts: HashMap<String, usize> = HashMap::new();
    for value in suggestions.values() {
        let Some(rec) = value.as_object() else {
            continue;
        };
        let Some(session_id) = rec.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        if session_id.is_empty() {
            continue;
        }
        let purpose = rec.get("purpose").and_then(Value::as_str);
        let answer_kind = rec
            .get("answer")
            .and_then(Value::as_object)
            .and_then(|a| a.get("kind"))
            .and_then(Value::as_str);
        let passed = rec.get("passedAt").is_some_and(|v| !v.is_null());
        if purpose == Some("start") && answer_kind == Some("waiting") && !passed {
            *counts.entry(session_id.to_owned()).or_insert(0) += 1;
        }
    }
    Ok(counts)
}

fn load_muted_senders(profile: &Path) -> Result<HashSet<String>, &'static str> {
    let Some(raw) = read_safe_json(profile, &["state", "agent-inbox.json"], MAX_AUX_JSON_BYTES)?
    else {
        return Ok(HashSet::new());
    };
    let obj = require_object(&raw)?;
    require_version(obj, AGENT_INBOX_VERSION)?;
    if !obj.get("items").is_some_and(Value::is_array) {
        return Err("needs_host");
    }
    let mut muted = HashSet::new();
    if let Some(list) = obj.get("muted").and_then(Value::as_array) {
        for item in list {
            let Some(rec) = item.as_object() else {
                continue;
            };
            let Some(kind) = rec.get("kind").and_then(Value::as_str) else {
                continue;
            };
            if !matches!(kind, "session" | "routine" | "task" | "bot") {
                continue;
            }
            let Some(id) = rec.get("id").and_then(Value::as_str) else {
                continue;
            };
            let trimmed = id.trim();
            if trimmed.is_empty() {
                continue;
            }
            muted.insert(format!("{kind}:{trimmed}"));
        }
    }
    Ok(muted)
}

// -----------------------------------------------------------------------------
// Projects parsing, ordering, git/missing probing, and projection
// -----------------------------------------------------------------------------

#[derive(Default)]
struct ParsedProjectsFile {
    projects: Vec<ProjectRecord>,
    bot_workspaces_sorted: bool,
}

struct ProjectRecord {
    path: String,
    name: String,
    folders: Vec<String>,
    ignore_repositories: Vec<String>,
    remembered_repositories: Vec<String>,
    added_at: f64,
    last_opened_at: f64,
    pinned_at: Option<u64>,
    archived_at: Option<f64>,
    order: Option<u64>,
}

fn parse_projects_file(raw: &Value, is_windows: bool) -> Result<ParsedProjectsFile, &'static str> {
    let obj = require_object(raw)?;
    require_version(obj, PROJECTS_VERSION)?;
    let list = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or("needs_host")?;
    if list.len() > MAX_PROJECTS {
        return Err("needs_host");
    }

    let mut seen_keys: HashSet<String> = HashSet::with_capacity(list.len());
    let mut projects = Vec::with_capacity(list.len());
    for item in list {
        let rec = require_object(item)?;
        let path_str = rec
            .get("path")
            .and_then(Value::as_str)
            .ok_or("needs_host")?;
        let name = rec
            .get("name")
            .and_then(Value::as_str)
            .ok_or("needs_host")?;
        let added_at = rec
            .get("addedAt")
            .and_then(json_time_f64)
            .ok_or("needs_host")?;
        let last_opened_at = rec
            .get("lastOpenedAt")
            .and_then(json_time_f64)
            .ok_or("needs_host")?;

        if path_str.is_empty()
            || utf16_len(path_str) > MAX_PATH_UTF16
            || has_control_char(path_str)
            || !is_absolute_path(path_str, is_windows)
        {
            return Err("needs_host");
        }

        let key = path_key(path_str, is_windows);
        if !seen_keys.insert(key.clone()) {
            // Duplicate project entries require Node's merge + backup copy workflow.
            return Err("needs_host");
        }

        let pinned_at = match rec.get("pinnedAt") {
            None | Some(Value::Null) => None,
            Some(v) => Some(json_safe_nonneg_u64(v).ok_or("needs_host")?),
        };

        let archived_at = match rec.get("archivedAt") {
            None | Some(Value::Null) => None,
            Some(v) => Some(json_time_f64(v).ok_or("needs_host")?),
        };
        let order = rec.get("order").and_then(json_safe_nonneg_u64);

        let mut seen_folders: HashSet<String> = HashSet::new();
        seen_folders.insert(key);
        let mut folders = Vec::new();
        if let Some(arr) = rec.get("folders").and_then(Value::as_array) {
            for entry in arr {
                if folders.len() >= MAX_PROJECT_FOLDERS {
                    break;
                }
                let Some(f) = entry.as_str() else {
                    continue;
                };
                if f.is_empty() || has_control_char(f) {
                    continue;
                }
                let fkey = path_key(f, is_windows);
                if seen_folders.insert(fkey) {
                    folders.push(f.to_owned());
                }
            }
        }

        let mut ignore_repositories = Vec::new();
        if let Some(arr) = rec.get("ignoreRepositories").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for entry in arr {
                let Some(s) = entry.as_str() else {
                    continue;
                };
                let Some(norm) = normalize_repository_path(s) else {
                    continue;
                };
                let k = if is_windows {
                    norm.to_lowercase()
                } else {
                    norm.clone()
                };
                if seen.insert(k) {
                    ignore_repositories.push(norm);
                }
            }
        }

        let mut remembered_repositories = Vec::new();
        if let Some(arr) = rec.get("rememberedRepositories").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for entry in arr {
                if remembered_repositories.len() >= MAX_REMEMBERED_REPOSITORIES {
                    break;
                }
                let Some(s) = entry.as_str() else {
                    continue;
                };
                if let Some(norm) = normalize_repository_path(s) {
                    let k = format!(
                        "rel:{}",
                        if is_windows {
                            norm.to_lowercase()
                        } else {
                            norm.clone()
                        }
                    );
                    if seen.insert(k) {
                        remembered_repositories.push(norm);
                    }
                } else if is_absolute_path(s, is_windows)
                    && folders.iter().any(|f| is_inside(s, f, is_windows))
                {
                    let k = format!("abs:{}", path_key(s, is_windows));
                    if seen.insert(k) {
                        remembered_repositories.push(s.to_owned());
                    }
                }
            }
        }

        projects.push(ProjectRecord {
            path: path_str.to_owned(),
            name: name.to_owned(),
            folders,
            ignore_repositories,
            remembered_repositories,
            added_at,
            last_opened_at,
            pinned_at,
            archived_at,
            order,
        });
    }

    let bot_workspaces_sorted = obj
        .get("botWorkspacesSorted")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Ok(ParsedProjectsFile {
        projects,
        bot_workspaces_sorted,
    })
}

fn build_projects_catalog(
    records: &[ProjectRecord],
    is_windows: bool,
    handles: &mut HandleMint,
) -> Result<Vec<Value>, &'static str> {
    let mut ordered: Vec<&ProjectRecord> = records.iter().collect();
    if ordered.iter().any(|r| r.order.is_some()) {
        ordered.sort_by(|a, b| {
            a.order
                .unwrap_or(u64::MAX)
                .cmp(&b.order.unwrap_or(u64::MAX))
                .then_with(|| a.added_at.total_cmp(&b.added_at))
        });
    } else {
        ordered.sort_by(|a, b| b.last_opened_at.total_cmp(&a.last_opened_at));
    }

    let mut out = Vec::with_capacity(ordered.len());
    for record in ordered {
        if record.archived_at.is_some() {
            continue;
        }
        let missing = !is_existing_dir(&record.path);
        let git = project_has_git(record, missing, is_windows);
        let handle = handles.next()?;

        let mut obj = Map::with_capacity(6);
        obj.insert("path".to_owned(), Value::String(record.path.clone()));
        obj.insert("name".to_owned(), Value::String(record.name.clone()));
        obj.insert("missing".to_owned(), Value::Bool(missing));
        obj.insert(
            "pinnedAt".to_owned(),
            match record.pinned_at {
                Some(ts) => Value::Number(Number::from(ts)),
                None => Value::Null,
            },
        );
        obj.insert("handle".to_owned(), Value::String(handle));
        obj.insert("git".to_owned(), Value::Bool(git));
        // Consumed by the local broker before the typed desktop projection.
        let single = record.folders.is_empty()
            && record.remembered_repositories.is_empty()
            && (!git || Path::new(&record.path).join(".git").exists());
        obj.insert("singleRoot".to_owned(), Value::Bool(single));
        out.push(Value::Object(obj));
    }
    Ok(out)
}

fn is_existing_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn is_in_repository(folder: &str) -> bool {
    let mut current = PathBuf::from(folder);
    for _ in 0..MAX_GIT_ANCESTOR_DEPTH {
        if fs::symlink_metadata(current.join(".git"))
            .is_ok_and(|m| !is_symlink_or_reparse(&m) && (m.is_dir() || m.is_file()))
        {
            return true;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if parent == current {
            break;
        }
        current = parent.to_path_buf();
    }
    false
}

fn project_has_git(record: &ProjectRecord, missing: bool, is_windows: bool) -> bool {
    if !missing && is_in_repository(&record.path) {
        return true;
    }
    for extra in &record.folders {
        if is_existing_dir(extra) && is_in_repository(extra) {
            return true;
        }
    }
    if missing {
        return false;
    }

    let root_path = Path::new(&record.path);
    for remembered in &record.remembered_repositories {
        let candidate = if is_absolute_path(remembered, is_windows) {
            PathBuf::from(remembered)
        } else {
            let mut p = root_path.to_path_buf();
            for seg in remembered.split('/') {
                p.push(seg);
            }
            p
        };
        if fs::symlink_metadata(candidate.join(".git"))
            .is_ok_and(|m| !is_symlink_or_reparse(&m) && (m.is_dir() || m.is_file()))
        {
            return true;
        }
    }

    // Bounded shallow check (first two levels) for child git repositories.
    // Because the project root is not inside a repository here, only `.git` directories count.
    let ignored: HashSet<String> = record
        .ignore_repositories
        .iter()
        .map(|s| {
            if is_windows {
                s.to_lowercase()
            } else {
                s.clone()
            }
        })
        .collect();

    let Ok(level1) = fs::read_dir(root_path) else {
        return false;
    };
    let mut probed: usize = 0;
    let mut plain_dirs: Vec<(String, PathBuf)> = Vec::new();
    for entry_res in level1 {
        if probed >= MAX_SHALLOW_GIT_PROBES {
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        let Ok(file_name) = entry.file_name().into_string() else {
            continue;
        };
        if file_name.starts_with('.') || file_name.eq_ignore_ascii_case("node_modules") {
            continue;
        }
        let child_path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&child_path) else {
            continue;
        };
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            continue;
        }
        probed += 1;
        let rel_key = if is_windows {
            file_name.to_lowercase()
        } else {
            file_name.clone()
        };
        if ignored.contains(&rel_key) {
            continue;
        }
        match fs::symlink_metadata(child_path.join(".git")) {
            Ok(git_meta) => {
                if !is_symlink_or_reparse(&git_meta) && git_meta.is_dir() {
                    return true;
                }
            }
            Err(_) => {
                plain_dirs.push((file_name, child_path));
            }
        }
    }

    for (parent_name, parent_path) in plain_dirs {
        if probed >= MAX_SHALLOW_GIT_PROBES {
            break;
        }
        let Ok(level2) = fs::read_dir(&parent_path) else {
            continue;
        };
        for entry_res in level2 {
            if probed >= MAX_SHALLOW_GIT_PROBES {
                break;
            }
            let Ok(entry) = entry_res else {
                continue;
            };
            let Ok(file_name) = entry.file_name().into_string() else {
                continue;
            };
            if file_name.starts_with('.') || file_name.eq_ignore_ascii_case("node_modules") {
                continue;
            }
            let child_path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&child_path) else {
                continue;
            };
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                continue;
            }
            probed += 1;
            let rel = format!("{parent_name}/{file_name}");
            let rel_key = if is_windows { rel.to_lowercase() } else { rel };
            if ignored.contains(&rel_key) {
                continue;
            }
            if fs::symlink_metadata(child_path.join(".git"))
                .is_ok_and(|m| !is_symlink_or_reparse(&m) && m.is_dir())
            {
                return true;
            }
        }
    }

    false
}

// -----------------------------------------------------------------------------
// Sessions parsing, validation, scratch/archive/hierarchy resolution, projection
// -----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionOrigin {
    User,
    Subagent,
    Routine,
    Task,
    BotMain,
    BotWork,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PinScope {
    Project,
    Sidebar,
}

#[derive(Clone)]
struct StoredCache {
    last_request_at: Option<u64>,
    ttl: Option<Option<u64>>,
    malformed: bool,
}

#[derive(Clone)]
struct StoredLastTurn {
    reason: String,
    worked_ms: Option<u64>,
}

#[derive(Clone)]
struct StoredWorktree {
    path: String,
    cwd: Option<String>,
    branch: String,
    base: String,
    removed: Option<String>,
    pending: bool,
}

struct SessionRecord {
    id: String,
    agent_id: String,
    project_path: String,
    project_owner: Option<String>,
    scratch: bool,
    title: Option<String>,
    custom_title: Option<String>,
    created_at: u64,
    updated_at: u64,
    last_viewed_at: Option<u64>,
    manual_unread: bool,
    parent_id: Option<String>,
    origin: SessionOrigin,
    routine_id: Option<String>,
    task_id: Option<String>,
    bot_id: Option<String>,
    has_side: bool,
    description: Option<String>,
    cache: Option<StoredCache>,
    model: Option<String>,
    pinned_at: Option<u64>,
    pin_scope: Option<PinScope>,
    archived_at: Option<u64>,
    pull_requests: Vec<String>,
    dismissed_references: Vec<String>,
    earlier_agents: Vec<String>,
    has_pending_carry: bool,
    worktree: Option<StoredWorktree>,
    last_turn: Option<StoredLastTurn>,
    waiting_decisions: Vec<String>,
}

fn parse_sessions_file(raw: &Value) -> Result<Vec<SessionRecord>, &'static str> {
    let obj = require_object(raw)?;
    require_version(obj, SESSIONS_VERSION)?;
    let list = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("needs_host")?;
    if list.len() > MAX_SESSIONS {
        return Err("needs_host");
    }

    let mut sessions = Vec::with_capacity(list.len());
    for item in list {
        // Any unreadable entry triggers Node's UnreadableEntries quarantine flow.
        let rec = require_object(item)?;
        let id = rec.get("id").and_then(Value::as_str).ok_or("needs_host")?;
        let agent_id = rec
            .get("agentId")
            .and_then(Value::as_str)
            .filter(|s| is_agent_id(s))
            .ok_or("needs_host")?;
        let _acp_session_id = rec
            .get("acpSessionId")
            .and_then(Value::as_str)
            .ok_or("needs_host")?;
        let project_path = rec
            .get("projectPath")
            .and_then(Value::as_str)
            .ok_or("needs_host")?;
        let title = match rec.get("title") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err("needs_host"),
        };
        let created_at = rec
            .get("createdAt")
            .and_then(json_safe_nonneg_u64)
            .ok_or("needs_host")?;
        let updated_at = rec
            .get("updatedAt")
            .and_then(json_safe_nonneg_u64)
            .ok_or("needs_host")?;
        let last_viewed_at = match rec.get("lastViewedAt") {
            Some(Value::Null) => None,
            Some(v) => Some(json_safe_nonneg_u64(v).ok_or("needs_host")?),
            None => return Err("needs_host"),
        };
        let parent_id = match rec.get("parentId") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err("needs_host"),
        };
        let raw_origin = match rec.get("origin").and_then(Value::as_str) {
            Some("user") => SessionOrigin::User,
            Some("subagent") => SessionOrigin::Subagent,
            Some("routine") => SessionOrigin::Routine,
            Some("task") => SessionOrigin::Task,
            Some("bot_main") => SessionOrigin::BotMain,
            Some("bot_work") => SessionOrigin::BotWork,
            _ => return Err("needs_host"),
        };
        let description = match rec.get("description") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err("needs_host"),
        };
        match rec.get("branch") {
            Some(Value::Null) | Some(Value::String(_)) => {}
            _ => return Err("needs_host"),
        }

        let task_id = parse_task_ref_id(rec.get("task"));
        // Mirror parseSessionsFile: persisted workflow task metadata forces origin to `task`.
        let origin = if raw_origin == SessionOrigin::User && task_id.is_some() {
            SessionOrigin::Task
        } else {
            raw_origin
        };

        let routine_id = rec.get("routine").and_then(Value::as_object).and_then(|r| {
            let rid = r.get("routineId").and_then(Value::as_str)?;
            let run_id = r.get("runId").and_then(Value::as_str)?;
            if !rid.is_empty() && !run_id.is_empty() {
                Some(rid.to_owned())
            } else {
                None
            }
        });

        let bot_id = rec.get("bot").and_then(Value::as_object).and_then(|b| {
            let bid = b.get("botId").and_then(Value::as_str)?;
            let role = b.get("role").and_then(Value::as_str)?;
            if role == "main" || role == "work" {
                Some(bid.to_owned())
            } else {
                None
            }
        });

        let has_side = rec
            .get("side")
            .and_then(Value::as_object)
            .and_then(|s| s.get("of"))
            .and_then(Value::as_str)
            .is_some_and(|of| !of.is_empty());

        let project_owner = rec
            .get("projectOwner")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let scratch = rec.get("scratch").and_then(Value::as_bool) == Some(true);
        let custom_title = rec
            .get("customTitle")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let title_source = rec
            .get("titleSource")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "agent" | "written" | "given"))
            .map(str::to_owned);
        let manual_unread = rec.get("manualUnread").and_then(Value::as_bool) == Some(true);

        let cache = parse_stored_cache(rec.get("cache"));
        let model = rec.get("model").and_then(Value::as_str).map(str::to_owned);

        let pinned_at = match rec.get("pinnedAt") {
            None | Some(Value::Null) => None,
            Some(v) => Some(json_safe_nonneg_u64(v).ok_or("needs_host")?),
        };
        let pin_scope = if pinned_at.is_some() {
            match rec.get("pinScope").and_then(Value::as_str) {
                Some("project") if origin == SessionOrigin::User => Some(PinScope::Project),
                Some("sidebar") => Some(PinScope::Sidebar),
                _ => None,
            }
        } else {
            None
        };

        let archived_at = match rec.get("archivedAt") {
            None | Some(Value::Null) => None,
            Some(v) => Some(json_safe_nonneg_u64(v).ok_or("needs_host")?),
        };

        let pull_requests = parse_pull_requests(rec.get("pullRequests"));
        let dismissed_references = parse_dismissed_references(rec.get("dismissedReferences"));
        let earlier_agents = parse_earlier_agents(rec.get("earlier"));
        let has_pending_carry = rec
            .get("carry")
            .and_then(Value::as_object)
            .is_some_and(|c| {
                c.get("entryId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            });
        let worktree = parse_worktree(rec.get("worktree"));
        let last_turn = parse_last_turn(rec.get("lastTurn"));
        let waiting_decisions = parse_waiting_decisions(rec.get("waitingDecisions"));

        // Mirror SessionManager.load() repair for Codex reserved `/root` title.
        let repaired_title = if harness_of(agent_id) == "codex"
            && origin != SessionOrigin::Subagent
            && custom_title.is_none()
            && title_source.as_deref() != Some("given")
            && title.as_deref().is_some_and(is_reserved_codex_title)
        {
            None
        } else {
            title
        };

        sessions.push(SessionRecord {
            id: id.to_owned(),
            agent_id: agent_id.to_owned(),
            project_path: project_path.to_owned(),
            project_owner,
            scratch,
            title: repaired_title,
            custom_title,
            created_at,
            updated_at,
            last_viewed_at,
            manual_unread,
            parent_id,
            origin,
            routine_id,
            task_id,
            bot_id,
            has_side,
            description,
            cache,
            model,
            pinned_at,
            pin_scope,
            archived_at,
            pull_requests,
            dismissed_references,
            earlier_agents,
            has_pending_carry,
            worktree,
            last_turn,
            waiting_decisions,
        });
    }

    Ok(sessions)
}

fn parse_task_ref_id(value: Option<&Value>) -> Option<String> {
    let rec = value?.as_object()?;
    let task_id = rec.get("taskId").and_then(Value::as_str)?;
    let _step_id = rec.get("stepId").and_then(Value::as_str)?;
    let _round_id = rec.get("roundId").and_then(Value::as_str)?;
    Some(task_id.to_owned())
}

fn parse_stored_cache(value: Option<&Value>) -> Option<StoredCache> {
    let val = value?;
    if val.is_null() {
        return None;
    }
    let rec = val.as_object()?;
    rec.get("lastRequestAt").and_then(json_time_f64)?;
    let ttl_val = rec.get("ttl")?;
    let ttl_ok = ttl_val.is_null() || json_time_f64(ttl_val).is_some();
    if !ttl_ok {
        return None;
    }
    let last_int = rec.get("lastRequestAt").and_then(json_safe_nonneg_u64);
    let ttl_int = if ttl_val.is_null() {
        Some(None)
    } else {
        json_safe_nonneg_u64(ttl_val).map(Some)
    };
    Some(StoredCache {
        last_request_at: last_int,
        ttl: ttl_int,
        malformed: last_int.is_none() || ttl_int.is_none(),
    })
}

fn parse_last_turn(value: Option<&Value>) -> Option<StoredLastTurn> {
    let rec = value?.as_object()?;
    let reason = rec.get("reason").and_then(Value::as_str)?;
    if !matches!(
        reason,
        "end_turn"
            | "max_tokens"
            | "max_turn_requests"
            | "refusal"
            | "cancelled"
            | "failed"
            | "limit"
    ) {
        return None;
    }
    rec.get("endedAt").and_then(json_time_f64)?;
    let worked_ms = rec.get("workedMs").and_then(json_safe_nonneg_u64);
    Some(StoredLastTurn {
        reason: reason.to_owned(),
        worked_ms,
    })
}

fn parse_waiting_decisions(value: Option<&Value>) -> Vec<String> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        let Some(s) = item.as_str() else {
            continue;
        };
        if !s.is_empty() && seen.insert(s.to_owned()) {
            out.push(s.to_owned());
        }
    }
    out
}

fn parse_earlier_agents(value: Option<&Value>) -> Vec<String> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(rec) = item.as_object() else {
            continue;
        };
        if let Some(agent_id) = rec.get("agentId").and_then(Value::as_str) {
            if is_agent_id(agent_id) {
                out.push(agent_id.to_owned());
            }
        }
    }
    out
}

fn is_git_oid(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn unreadable_worktree() -> StoredWorktree {
    StoredWorktree {
        path: String::new(),
        cwd: None,
        branch: String::new(),
        base: String::new(),
        removed: Some("branch".to_owned()),
        pending: false,
    }
}

fn parse_worktree(value: Option<&Value>) -> Option<StoredWorktree> {
    let val = value?;
    if val.is_null() {
        return Some(unreadable_worktree());
    }
    let Some(rec) = val.as_object() else {
        return Some(unreadable_worktree());
    };
    let is_external = rec.get("externalWorktree").and_then(Value::as_bool) == Some(true);
    let Some(path) = rec
        .get("path")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Some(unreadable_worktree());
    };
    let Some(branch) = rec
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Some(unreadable_worktree());
    };
    let Some(base) = rec.get("base").and_then(Value::as_str) else {
        return Some(unreadable_worktree());
    };
    let Some(base_oid) = rec.get("baseOid").and_then(Value::as_str) else {
        return Some(unreadable_worktree());
    };
    if (!is_external && !is_git_oid(base_oid))
        || (is_external && !base_oid.is_empty() && !is_git_oid(base_oid))
    {
        return Some(unreadable_worktree());
    }
    let cwd = match rec.get("cwd") {
        None => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => return Some(unreadable_worktree()),
    };
    let removed = match rec.get("removed") {
        None => None,
        Some(Value::String(s)) if s == "worktree" || s == "branch" => Some(s.clone()),
        _ => return Some(unreadable_worktree()),
    };
    if let Some(repos_val) = rec.get("repositories") {
        let Some(repos) = repos_val.as_array() else {
            return Some(unreadable_worktree());
        };
        if repos.is_empty() && removed.is_none() {
            return Some(unreadable_worktree());
        }
        for repo in repos {
            let Some(r) = repo.as_object() else {
                return Some(unreadable_worktree());
            };
            let ok = r
                .get("repo")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
                && r.get("path")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                && r.get("base").and_then(Value::as_str).is_some()
                && r.get("baseOid")
                    .and_then(Value::as_str)
                    .is_some_and(is_git_oid);
            if !ok {
                return Some(unreadable_worktree());
            }
        }
    }
    let pending = rec.get("pending").and_then(Value::as_bool) == Some(true);
    Some(StoredWorktree {
        path: path.to_owned(),
        cwd,
        branch: branch.to_owned(),
        base: base.to_owned(),
        removed,
        pending,
    })
}

fn parse_pull_requests(value: Option<&Value>) -> Vec<String> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut urls = Vec::new();
    for item in arr {
        let Some(url) = item.as_str() else {
            continue;
        };
        if parse_github_pull_url(url).is_some() && seen.insert(url.to_owned()) {
            urls.push(url.to_owned());
        }
    }
    if urls.len() > MAX_SESSION_PULL_REQUESTS {
        let start = urls.len() - MAX_SESSION_PULL_REQUESTS;
        urls.drain(0..start);
    }
    urls
}

fn parse_dismissed_references(value: Option<&Value>) -> Vec<String> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        let Some(url) = item.as_str() else {
            continue;
        };
        let Some(key) = github_reference_key(url) else {
            continue;
        };
        if seen.insert(key) {
            out.push(url.to_owned());
        }
    }
    if out.len() > MAX_DISMISSED_REFERENCES {
        let start = out.len() - MAX_DISMISSED_REFERENCES;
        out.drain(0..start);
    }
    out
}

// -----------------------------------------------------------------------------
// Scratch recognition context (mirrors ScratchFolders + SessionManager.isScratchRecord)
// -----------------------------------------------------------------------------

struct ScratchContext {
    default_roots: Vec<String>,
    custom_root_keys: Vec<String>,
    direct_custom_root: bool,
    known_isolated: HashSet<String>,
    known_direct: HashSet<String>,
    registered_project_keys: HashSet<String>,
    project_folder_keys: HashMap<String, Vec<String>>,
    bot_roots: Vec<String>,
}

impl ScratchContext {
    fn build(
        profile: &Path,
        settings: &ScratchSettings,
        projects: &[ProjectRecord],
        sessions: &[SessionRecord],
        is_windows: bool,
    ) -> Self {
        let default_scratch = profile.join("scratch");
        let default_roots = resolve_root_variants(&default_scratch, is_windows);
        let bots_dir = profile.join("bots");
        let bot_roots = resolve_root_variants(&bots_dir, is_windows);

        let custom_root_keys = settings
            .custom_root
            .as_deref()
            .filter(|r| is_absolute_path(r, is_windows))
            .map(|r| resolve_root_variants(Path::new(r), is_windows))
            .unwrap_or_default();
        let direct_custom_root = !custom_root_keys.is_empty() && !settings.session_subdirs;

        let mut registered_project_keys = HashSet::new();
        let mut project_folder_keys: HashMap<String, Vec<String>> = HashMap::new();
        for p in projects {
            let pkey = path_key(&p.path, is_windows);
            registered_project_keys.insert(pkey.clone());
            let mut all = vec![pkey.clone()];
            for f in &p.folders {
                let fkey = path_key(f, is_windows);
                registered_project_keys.insert(fkey.clone());
                all.push(fkey);
            }
            project_folder_keys.insert(pkey, all);
        }

        let mut known_isolated = HashSet::new();
        let mut known_direct = HashSet::new();
        for s in sessions {
            if s.scratch
                && !s.project_path.is_empty()
                && !bot_roots
                    .iter()
                    .any(|root| is_in_bots_root(&s.project_path, root, is_windows))
            {
                let key = path_key(&s.project_path, is_windows);
                let is_direct_match = direct_custom_root && custom_root_keys.contains(&key);
                if is_scratch_subdir_path(&key, is_windows) && !is_direct_match {
                    known_isolated.insert(key);
                } else {
                    known_direct.insert(key);
                }
            }
        }

        Self {
            default_roots,
            custom_root_keys,
            direct_custom_root,
            known_isolated,
            known_direct,
            registered_project_keys,
            project_folder_keys,
            bot_roots,
        }
    }

    fn scratch_contains(&self, folder: &str, is_windows: bool) -> bool {
        if folder.is_empty() {
            return false;
        }
        let key = path_key(folder, is_windows);
        let sep = if is_windows { '\\' } else { '/' };

        for def_key in &self.default_roots {
            if is_key_inside(&key, def_key, sep) {
                return true;
            }
        }

        for known in &self.known_isolated {
            if key == *known || is_key_inside(&key, known, sep) {
                return true;
            }
        }

        for custom_key in &self.custom_root_keys {
            let prefix = key_prefix(custom_key, sep);
            if let Some(rest) = key.strip_prefix(&prefix) {
                let first_seg = rest.split(sep).next().unwrap_or("");
                if is_scratch_subdir_name(first_seg) {
                    return true;
                }
            }
        }

        let matches_active_direct = self.direct_custom_root && self.custom_root_keys.contains(&key);
        if matches_active_direct || self.known_direct.contains(&key) {
            return !self.registered_project_keys.contains(&key);
        }

        false
    }

    fn has_registered_project(&self, record: &SessionRecord, is_windows: bool) -> bool {
        let pkey = path_key(&record.project_path, is_windows);
        if let Some(owner) = &record.project_owner {
            let owner_key = path_key(owner, is_windows);
            if let Some(folders) = self.project_folder_keys.get(&owner_key) {
                if folders.iter().any(|f| f == &pkey) {
                    return true;
                }
            }
        }
        if self.registered_project_keys.contains(&pkey) {
            return true;
        }
        if let Some(owner) = &record.project_owner {
            let owner_key = path_key(owner, is_windows);
            if self.project_folder_keys.contains_key(&owner_key) {
                return true;
            }
        }
        false
    }

    fn is_scratch_record(
        &self,
        record: &SessionRecord,
        by_id: &HashMap<&str, &SessionRecord>,
        is_windows: bool,
    ) -> bool {
        let mut seen = HashSet::new();
        self.is_scratch_inner(record, by_id, is_windows, &mut seen)
    }

    fn is_scratch_inner(
        &self,
        record: &SessionRecord,
        by_id: &HashMap<&str, &SessionRecord>,
        is_windows: bool,
        seen: &mut HashSet<String>,
    ) -> bool {
        if record.scratch || self.scratch_contains(&record.project_path, is_windows) {
            return true;
        }
        if record.origin != SessionOrigin::User {
            return false;
        }
        if !self
            .bot_roots
            .iter()
            .any(|root| is_in_bots_root(&record.project_path, root, is_windows))
        {
            return false;
        }
        if !seen.insert(record.id.clone()) {
            return false;
        }
        if let Some(pid) = record.parent_id.as_deref() {
            let Some(parent) = by_id.get(pid) else {
                return false;
            };
            if parent.origin != SessionOrigin::User
                || !self.is_scratch_inner(parent, by_id, is_windows, seen)
            {
                return false;
            }
        }
        !self.has_registered_project(record, is_windows)
    }
}

fn is_side_session(record: &SessionRecord, by_id: &HashMap<&str, &SessionRecord>) -> bool {
    let mut current: Option<&SessionRecord> = Some(record);
    let mut seen: HashSet<&str> = HashSet::new();
    while let Some(rec) = current {
        if !seen.insert(rec.id.as_str()) {
            break;
        }
        if rec.has_side {
            return true;
        }
        if rec.origin != SessionOrigin::Subagent {
            return false;
        }
        current = rec
            .parent_id
            .as_deref()
            .and_then(|pid| by_id.get(pid).copied());
    }
    false
}

fn is_listed_session(record: &SessionRecord, by_id: &HashMap<&str, &SessionRecord>) -> bool {
    if matches!(record.origin, SessionOrigin::Routine | SessionOrigin::Task) {
        return false;
    }
    !is_side_session(record, by_id)
}

fn is_archived_session(record: &SessionRecord, by_id: &HashMap<&str, &SessionRecord>) -> bool {
    let mut current: Option<&SessionRecord> = Some(record);
    let mut seen: HashSet<&str> = HashSet::new();
    while let Some(rec) = current {
        if !seen.insert(rec.id.as_str()) {
            break;
        }
        if rec.archived_at.is_some() {
            return true;
        }
        current = rec
            .parent_id
            .as_deref()
            .and_then(|pid| by_id.get(pid).copied());
    }
    false
}

fn linkable_session(record: &SessionRecord) -> bool {
    valid_live_agent_id(&record.agent_id) && parse_entry_id(&record.id).is_some()
}

fn valid_parent_id<'a>(session_id: &str, parent_id: Option<&'a str>) -> Option<&'a str> {
    let pid = parent_id?;
    if pid == session_id {
        return None;
    }
    parse_entry_id(pid)
}

struct CatalogEntry<'a> {
    record: &'a SessionRecord,
    scratch: bool,
    raw_parent_id: Option<String>,
    resolved_parent_id: Option<String>,
}

fn can_link_parent(
    child_id: &str,
    child_scratch: bool,
    child_host_project_path: &str,
    parent_id: &str,
    entries: &HashMap<String, CatalogEntry<'_>>,
) -> bool {
    let Some(parent) = entries.get(parent_id) else {
        return false;
    };
    if parent.record.id == child_id
        || parent.scratch != child_scratch
        || parent.record.project_path != child_host_project_path
    {
        return false;
    }

    let mut seen: HashSet<&str> = HashSet::new();
    seen.insert(child_id);
    let mut cursor: Option<&CatalogEntry<'_>> = Some(parent);
    while let Some(cur) = cursor {
        let cid = cur.record.id.as_str();
        if cid == child_id {
            return false;
        }
        if !seen.insert(cid) {
            return true;
        }
        if cur.raw_parent_id.as_deref() == Some(child_id)
            && cur.scratch == child_scratch
            && cur.record.project_path == child_host_project_path
        {
            return false;
        }
        cursor = cur.raw_parent_id.as_deref().and_then(|next_pid| {
            let next = entries.get(next_pid)?;
            if next.record.id == cur.record.id
                || next.scratch != cur.scratch
                || next.record.project_path != cur.record.project_path
            {
                None
            } else {
                Some(next)
            }
        });
    }
    true
}

fn build_sessions_catalog(
    sessions: &[SessionRecord],
    by_id: &HashMap<&str, &SessionRecord>,
    scratch_ctx: &ScratchContext,
    waiting_suggestions: &HashMap<String, usize>,
    muted_senders: &HashSet<String>,
    is_windows: bool,
    handles: &mut HandleMint,
) -> Result<Vec<Value>, &'static str> {
    // Stage 1: SessionManager.list(undefined, { excludeArchived: true })
    let mut visible: Vec<&SessionRecord> = sessions
        .iter()
        .filter(|rec| is_listed_session(rec, by_id) && !is_archived_session(rec, by_id))
        .collect();
    visible.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

    // Stage 2: SessionDirectory.catalog(visible)
    let mut order_ids: Vec<String> = Vec::new();
    let mut entries: HashMap<String, CatalogEntry<'_>> = HashMap::new();
    let mut pending_subagents: HashMap<String, Vec<&SessionRecord>> = HashMap::new();

    for rec in visible {
        if !linkable_session(rec) {
            continue;
        }
        if rec.origin == SessionOrigin::User {
            let scratch = scratch_ctx.is_scratch_record(rec, by_id, is_windows);
            if !scratch && rec.project_path.is_empty() {
                return Err("needs_host");
            }
            let raw_parent = valid_parent_id(&rec.id, rec.parent_id.as_deref()).map(str::to_owned);
            entries.insert(
                rec.id.clone(),
                CatalogEntry {
                    record: rec,
                    scratch,
                    raw_parent_id: raw_parent,
                    resolved_parent_id: None,
                },
            );
            order_ids.push(rec.id.clone());
        } else if rec.origin == SessionOrigin::Subagent {
            if let Some(pid) = valid_parent_id(&rec.id, rec.parent_id.as_deref()) {
                pending_subagents
                    .entry(pid.to_owned())
                    .or_default()
                    .push(rec);
            }
        }
    }

    // Resolve visible parentId across all user rows (order-independent, mirrors reconcileDescendantsOf).
    let resolved_user_parents: Vec<(String, Option<String>)> = order_ids
        .iter()
        .map(|id| {
            let entry = &entries[id];
            let resolved = entry.raw_parent_id.as_deref().and_then(|pid| {
                can_link_parent(
                    &entry.record.id,
                    entry.scratch,
                    &entry.record.project_path,
                    pid,
                    &entries,
                )
                .then(|| pid.to_owned())
            });
            (id.clone(), resolved)
        })
        .collect();
    for (id, resolved) in resolved_user_parents {
        if let Some(entry) = entries.get_mut(&id) {
            entry.resolved_parent_id = resolved;
        }
    }

    // BFS subagent resolution in parent-first order (mirrors SessionDirectory.resolveSubagents).
    let mut idx = 0;
    while idx < order_ids.len() {
        let parent_id = order_ids[idx].clone();
        idx += 1;
        let Some(children) = pending_subagents.remove(&parent_id) else {
            continue;
        };
        for child in children {
            if entries.contains_key(&child.id) {
                continue;
            }
            let child_scratch = scratch_ctx.is_scratch_record(child, by_id, is_windows);
            if !child_scratch && child.project_path.is_empty() {
                return Err("needs_host");
            }
            if !can_link_parent(
                &child.id,
                child_scratch,
                &child.project_path,
                &parent_id,
                &entries,
            ) {
                continue;
            }
            let raw_parent =
                valid_parent_id(&child.id, child.parent_id.as_deref()).map(str::to_owned);
            entries.insert(
                child.id.clone(),
                CatalogEntry {
                    record: child,
                    scratch: child_scratch,
                    raw_parent_id: raw_parent,
                    resolved_parent_id: Some(parent_id.clone()),
                },
            );
            order_ids.push(child.id.clone());
        }
    }

    // Stage 3: Project each row to the exact LiveSummary wire schema.
    let mut out = Vec::with_capacity(order_ids.len());
    for id in &order_ids {
        let entry = &entries[id];
        let handle = handles.next()?;
        out.push(project_session_summary(
            entry,
            &handle,
            waiting_suggestions,
            muted_senders,
        ));
    }
    Ok(out)
}

fn sender_key_of(record: &SessionRecord) -> String {
    if let Some(rid) = record.routine_id.as_deref().filter(|s| !s.is_empty()) {
        return format!("routine:{rid}");
    }
    if let Some(tid) = record.task_id.as_deref().filter(|s| !s.is_empty()) {
        return format!("task:{tid}");
    }
    if let Some(bid) = record.bot_id.as_deref().filter(|s| !s.is_empty()) {
        return format!("bot:{bid}");
    }
    format!("session:{}", record.id)
}

fn project_session_summary(
    entry: &CatalogEntry<'_>,
    handle: &str,
    waiting_suggestions: &HashMap<String, usize>,
    muted_senders: &HashSet<String>,
) -> Value {
    let record = entry.record;
    let persisted_decisions = if record.archived_at.is_none() {
        record.waiting_decisions.len()
    } else {
        0
    };
    let waiting_cards = waiting_suggestions.get(&record.id).copied().unwrap_or(0);
    let permission_count = persisted_decisions.saturating_add(waiting_cards);

    let is_unread = if permission_count > 0 || record.origin == SessionOrigin::Subagent {
        false
    } else if muted_senders.contains(&sender_key_of(record)) {
        false
    } else {
        record.manual_unread
            || record
                .last_viewed_at
                .is_some_and(|viewed| record.updated_at > viewed)
    };

    let mut title = match &record.custom_title {
        Some(custom) => Some(custom.clone()),
        None => record.title.as_deref().and_then(sanitized_title),
    };
    if record.origin == SessionOrigin::Subagent
        && title.as_deref().is_none_or(|t| t.trim().is_empty())
    {
        let fallback = record
            .description
            .as_deref()
            .map(|d| sanitize_label(d, MAX_LABEL_UTF16))
            .filter(|s| !s.is_empty());
        title = fallback;
    }

    let mut obj = Map::with_capacity(20);
    obj.insert("id".to_owned(), Value::String(record.id.clone()));
    obj.insert("agentId".to_owned(), Value::String(record.agent_id.clone()));
    obj.insert(
        "projectPath".to_owned(),
        Value::String(if entry.scratch {
            String::new()
        } else {
            record.project_path.clone()
        }),
    );
    obj.insert(
        "title".to_owned(),
        match title {
            Some(t) => Value::String(t),
            None => Value::Null,
        },
    );
    obj.insert("status".to_owned(), Value::String("closed".to_owned()));
    obj.insert(
        "createdAt".to_owned(),
        Value::Number(Number::from(record.created_at)),
    );
    obj.insert(
        "updatedAt".to_owned(),
        Value::Number(Number::from(record.updated_at)),
    );
    obj.insert(
        "permissionCount".to_owned(),
        Value::Number(Number::from(permission_count as u64)),
    );
    obj.insert(
        "pinnedAt".to_owned(),
        match record.pinned_at {
            Some(ts) => Value::Number(Number::from(ts)),
            None => Value::Null,
        },
    );
    if record.pinned_at.is_some()
        && record.pin_scope == Some(PinScope::Project)
        && record.origin == SessionOrigin::User
    {
        obj.insert("pinScope".to_owned(), Value::String("project".to_owned()));
    }
    obj.insert("archivedAt".to_owned(), Value::Null);
    if record.origin == SessionOrigin::Subagent {
        obj.insert("origin".to_owned(), Value::String("subagent".to_owned()));
    }
    obj.insert("child".to_owned(), Value::Bool(record.parent_id.is_some()));
    if let Some(pid) = &entry.resolved_parent_id {
        obj.insert("parentId".to_owned(), Value::String(pid.clone()));
        if let Some(digest) = project_subagent_digest(record.last_turn.as_ref()) {
            obj.insert("digest".to_owned(), digest);
        }
    }
    obj.insert("background".to_owned(), Value::Bool(false));
    obj.insert("unread".to_owned(), Value::Bool(is_unread));
    if entry.scratch {
        obj.insert("scratch".to_owned(), Value::Bool(true));
    }
    if let Some(wt) = &record.worktree {
        obj.insert("worktree".to_owned(), project_live_worktree(wt));
    }
    if let Some(cache) = project_live_summary_cache(record) {
        obj.insert("cache".to_owned(), cache);
    }
    if let Some(prs) = project_session_prs(&record.pull_requests, &record.dismissed_references) {
        obj.insert("prs".to_owned(), Value::Array(prs));
    }
    obj.insert("handle".to_owned(), Value::String(handle.to_owned()));
    Value::Object(obj)
}

fn project_subagent_digest(last_turn: Option<&StoredLastTurn>) -> Option<Value> {
    let turn = last_turn?;
    let mut digest = Map::new();
    if let Some(ms) = turn.worked_ms {
        digest.insert("durationMs".to_owned(), Value::Number(Number::from(ms)));
    }
    if turn.reason == "cancelled" {
        digest.insert("cancelled".to_owned(), Value::Bool(true));
    }
    if turn.reason == "failed" {
        digest.insert("taskFailed".to_owned(), Value::Bool(true));
    }
    if digest.is_empty() {
        None
    } else {
        Some(Value::Object(digest))
    }
}

fn project_live_worktree(wt: &StoredWorktree) -> Value {
    let state = if wt.removed.as_deref() == Some("branch") {
        "gone"
    } else if wt.removed.as_deref() == Some("worktree") {
        "removed"
    } else if wt.pending {
        "setup-failed"
    } else if wt.path.is_empty() || !is_existing_dir(&wt.path) {
        "missing"
    } else {
        "ready"
    };

    let mut obj = Map::with_capacity(5);
    obj.insert("branch".to_owned(), Value::String(wt.branch.clone()));
    obj.insert("path".to_owned(), Value::String(wt.path.clone()));
    if let Some(cwd) = &wt.cwd {
        obj.insert("cwd".to_owned(), Value::String(cwd.clone()));
    }
    obj.insert("base".to_owned(), Value::String(wt.base.clone()));
    obj.insert("state".to_owned(), Value::String(state.to_owned()));
    Value::Object(obj)
}

// -----------------------------------------------------------------------------
// Prompt cache projection (mirrors projectLiveSummaryCache with accountKind = null)
// -----------------------------------------------------------------------------

fn project_live_summary_cache(record: &SessionRecord) -> Option<Value> {
    if record.origin == SessionOrigin::Subagent {
        return None;
    }
    let Some(cache) = &record.cache else {
        let mut obj = Map::with_capacity(1);
        obj.insert("state".to_owned(), Value::String("none".to_owned()));
        return Some(Value::Object(obj));
    };
    if cache.malformed {
        return None;
    }
    let last_request_at = cache.last_request_at?;
    if last_request_at == 0 {
        return None;
    }
    let raw_ttl = cache.ttl?;
    let (ttl, estimate) = match raw_ttl {
        Some(explicit) => {
            if explicit == 0 {
                return None;
            }
            (explicit, false)
        }
        None => {
            let model = record
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty());
            let provider = provider_of(&record.agent_id, model)?;
            let documented = documented_ttl(provider, model)?;
            (documented, true)
        }
    };
    let expires_at = last_request_at.checked_add(ttl)?;
    if expires_at > MAX_SAFE_INT || expires_at <= last_request_at {
        return None;
    }
    let mut obj = Map::with_capacity(5);
    obj.insert("state".to_owned(), Value::String("known".to_owned()));
    obj.insert(
        "lastRequestAt".to_owned(),
        Value::Number(Number::from(last_request_at)),
    );
    obj.insert("ttl".to_owned(), Value::Number(Number::from(ttl)));
    obj.insert(
        "expiresAt".to_owned(),
        Value::Number(Number::from(expires_at)),
    );
    obj.insert("estimate".to_owned(), Value::Bool(estimate));
    Some(Value::Object(obj))
}

fn documented_ttl(provider: &str, model: Option<&str>) -> Option<u64> {
    match provider {
        "anthropic" => Some(5 * MINUTE_MS),
        "google" => Some(HOUR_MS),
        "openai" => {
            if model.is_some_and(is_gpt55_or_later) {
                Some(30 * MINUTE_MS)
            } else {
                Some(5 * MINUTE_MS)
            }
        }
        _ => None,
    }
}

fn provider_of(agent_id: &str, model: Option<&str>) -> Option<&'static str> {
    match harness_of(agent_id) {
        "claude-code" => {
            if model.is_none_or(|m| is_claude_model(m) || is_claude_code_alias(m)) {
                Some("anthropic")
            } else {
                None
            }
        }
        // Account kind is unknown before live agent detection; Codex estimate waits for wake.
        "codex" => None,
        "antigravity" => {
            let m = model?;
            if is_claude_model(m) {
                Some("anthropic")
            } else if is_gemini_model(m) {
                Some("google")
            } else {
                None
            }
        }
        "gemini" => {
            if model.is_none_or(|m| is_gemini_model(m) || is_gemini_cli_alias(m)) {
                Some("google")
            } else {
                None
            }
        }
        "opencode" | "pi" => {
            let m = model?;
            let slash = m.find('/')?;
            if slash == 0 {
                return None;
            }
            let prefix = m[..slash].to_ascii_lowercase();
            match prefix.as_str() {
                "anthropic" => Some("anthropic"),
                "openai" | "openai-codex" => Some("openai"),
                "google" | "google-vertex" | "google-gemini-cli" | "gemini" => {
                    is_gemini_model(m).then_some("google")
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn strip_model_provider(model: &str) -> &str {
    match model.find('/') {
        Some(idx) if idx > 0 => &model[idx + 1..],
        _ => model,
    }
}

fn is_gpt55_or_later(model: &str) -> bool {
    let rest = strip_model_provider(model);
    if rest.len() < 5 || !rest[..4].eq_ignore_ascii_case("gpt-") {
        return false;
    }
    let after = &rest[4..];
    let major_end = after.bytes().take_while(|b| b.is_ascii_digit()).count();
    if major_end == 0 {
        return false;
    }
    let Ok(major) = after[..major_end].parse::<u32>() else {
        return false;
    };
    if major > 5 {
        return true;
    }
    if major < 5 {
        return false;
    }
    let rem = &after[major_end..];
    if let Some(after_dot) = rem.strip_prefix('.') {
        let minor_end = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if minor_end > 0 {
            return after_dot[..minor_end]
                .parse::<u32>()
                .is_ok_and(|minor| minor >= 5);
        }
    }
    false
}

fn is_claude_model(model: &str) -> bool {
    let rest = strip_model_provider(model);
    rest.len() >= 7 && rest[..7].eq_ignore_ascii_case("claude-")
}

fn is_claude_code_alias(model: &str) -> bool {
    let base = match model.find('[') {
        Some(open) => {
            if !model.ends_with(']') {
                return false;
            }
            let inner = &model[open + 1..model.len() - 1];
            if inner.contains(']') {
                return false;
            }
            &model[..open]
        }
        None => model,
    };
    base.eq_ignore_ascii_case("default")
        || base.eq_ignore_ascii_case("opus")
        || base.eq_ignore_ascii_case("sonnet")
        || base.eq_ignore_ascii_case("haiku")
        || base.eq_ignore_ascii_case("fable")
        || base.eq_ignore_ascii_case("opusplan")
}

fn is_gemini_model(model: &str) -> bool {
    let rest = strip_model_provider(model);
    rest.len() >= 7 && rest[..7].eq_ignore_ascii_case("gemini-")
}

fn is_gemini_cli_alias(model: &str) -> bool {
    if model.eq_ignore_ascii_case("auto")
        || model.eq_ignore_ascii_case("pro")
        || model.eq_ignore_ascii_case("flash")
        || model.eq_ignore_ascii_case("flash-lite")
    {
        return true;
    }
    if model.len() > 12 && model[..12].eq_ignore_ascii_case("auto-gemini-") {
        let suffix = &model[12..];
        return !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    }
    false
}

// -----------------------------------------------------------------------------
// GitHub pull request badge projection
// -----------------------------------------------------------------------------

fn is_github_login(s: &str) -> bool {
    let base = s.strip_suffix("[bot]").unwrap_or(s);
    if base.is_empty() || base.len() > 100 {
        return false;
    }
    let bytes = base.as_bytes();
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_github_repo_name(s: &str) -> bool {
    if s.is_empty() || s.len() > 100 || s == "." || s == ".." {
        return false;
    }
    let bytes = s.as_bytes();
    (bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_' || bytes[0] == b'.')
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
}

fn parse_github_ref_url(url: &str) -> Option<(&'static str, &str, &str, u64)> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    let kind = parts.next()?;
    let num_str = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let ref_kind = match kind {
        "pull" => "pull",
        "issues" => "issue",
        "stacks" => "stack",
        _ => return None,
    };
    if !is_github_login(owner) || !is_github_repo_name(repo) {
        return None;
    }
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = num_str.parse::<u64>().ok()?;
    if number == 0 || number > MAX_SAFE_INT {
        return None;
    }
    Some((ref_kind, owner, repo, number))
}

fn parse_github_pull_url(url: &str) -> Option<(&str, &str, u64)> {
    let (kind, owner, repo, number) = parse_github_ref_url(url)?;
    (kind == "pull").then_some((owner, repo, number))
}

fn github_reference_key(url: &str) -> Option<String> {
    let (kind, owner, repo, number) = parse_github_ref_url(url)?;
    let prefix = if kind == "stack" { "stack:" } else { "" };
    Some(format!(
        "{prefix}{}/{}#{number}",
        owner.to_ascii_lowercase(),
        repo.to_ascii_lowercase()
    ))
}

fn project_session_prs(
    pull_requests: &[String],
    dismissed_references: &[String],
) -> Option<Vec<Value>> {
    if pull_requests.is_empty() {
        return None;
    }
    let dismissed: HashSet<String> = dismissed_references
        .iter()
        .filter_map(|url| github_reference_key(url))
        .collect();

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for url in pull_requests.iter().rev() {
        if out.len() >= MAX_WIRE_SESSION_PRS {
            break;
        }
        let Some((owner, repo, number)) = parse_github_pull_url(url) else {
            continue;
        };
        if let Some(key) = github_reference_key(url) {
            if dismissed.contains(&key) {
                continue;
            }
        }
        let canonical = format!("https://github.com/{owner}/{repo}/pull/{number}");
        if !seen.insert(canonical.clone()) {
            continue;
        }
        let mut obj = Map::with_capacity(6);
        obj.insert("url".to_owned(), Value::String(canonical));
        obj.insert("owner".to_owned(), Value::String(owner.to_owned()));
        obj.insert("repo".to_owned(), Value::String(repo.to_owned()));
        obj.insert("number".to_owned(), Value::Number(Number::from(number)));
        obj.insert("state".to_owned(), Value::Null);
        obj.insert("failing".to_owned(), Value::Bool(false));
        out.push(Value::Object(obj));
    }

    if out.is_empty() { None } else { Some(out) }
}

// -----------------------------------------------------------------------------
// Agent ID validation (mirrors src/shared/agents.ts and live/sessions.rs)
// -----------------------------------------------------------------------------

fn harness_of(agent_id: &str) -> &str {
    match agent_id.find('~') {
        Some(idx) => &agent_id[..idx],
        None => agent_id,
    }
}

fn is_lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn is_agent_id(value: &str) -> bool {
    if HARNESS_IDS.contains(&value) {
        return true;
    }
    let Some((harness, slug)) = value.split_once('~') else {
        return false;
    };
    if slug.contains('~') {
        return false;
    }
    if harness == "plugin" {
        let Some((plugin_id, name)) = slug.split_once('-') else {
            return false;
        };
        return plugin_id.len() == 13
            && plugin_id.starts_with('p')
            && is_lower_hex(&plugin_id[1..])
            && !name.is_empty()
            && name.len() <= 24
            && (name.as_bytes()[0].is_ascii_lowercase() || name.as_bytes()[0].is_ascii_digit())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    }
    if harness == "external" {
        let Some((provider, hex)) = slug.split_once('-') else {
            return false;
        };
        return matches!(provider, "muse" | "cue" | "dots") && hex.len() == 12 && is_lower_hex(hex);
    }
    if !MULTI_AGENT_HARNESSES.contains(&harness) {
        return false;
    }
    !slug.is_empty()
        && slug.len() <= 40
        && (slug.as_bytes()[0].is_ascii_lowercase() || slug.as_bytes()[0].is_ascii_digit())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_live_agent_id(agent_id: &str) -> bool {
    if !is_agent_id(agent_id) || harness_of(agent_id) == "fake-agent" {
        return false;
    }
    let mut parts = agent_id.split('~');
    let Some(harness) = parts.next() else {
        return false;
    };
    let slug = parts.next();
    if parts.next().is_some()
        || harness.is_empty()
        || harness == "fake-agent"
        || harness.len() > 64
        || !harness.as_bytes()[0].is_ascii_lowercase()
        || !harness
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return false;
    }
    match slug {
        None => true,
        Some(slug) => {
            !slug.is_empty()
                && slug.len() <= 40
                && (slug.as_bytes()[0].is_ascii_lowercase() || slug.as_bytes()[0].is_ascii_digit())
                && slug
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        }
    }
}

// -----------------------------------------------------------------------------
// Title and label sanitization
// -----------------------------------------------------------------------------

fn sanitize_label(value: &str, max_utf16: usize) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = cleaned.trim();
    let mut out = String::new();
    let mut units = 0usize;
    for ch in trimmed.chars() {
        let len = ch.len_utf16();
        if units + len > max_utf16 {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

fn starts_with_ahead_tag(text: &str) -> bool {
    let trimmed = text.trim_start();
    const SIMPLE_TAGS: &[&str] = &[
        "<diagram-note>",
        "<kettu-guide>",
        "<kettu-memory>",
        "<kettu-workspace>",
        "<kettu-bot-context>",
        "<kettu-bot-mention>",
        "<kettu-plan>",
        "<kettu-tools>",
    ];
    if SIMPLE_TAGS.iter().any(|tag| trimmed.starts_with(tag)) {
        return true;
    }
    for prefix in ["<kettu-bot-memory", "<kettu-role"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if rest.is_empty()
                || rest.starts_with('>')
                || rest.chars().next().is_some_and(char::is_whitespace)
            {
                return true;
            }
        }
    }
    false
}

fn starts_with_prompt_header(text: &str) -> bool {
    let trimmed = text.trim_start();
    for prefix in [
        "<kettu-bot-routine",
        "<kettu-external-trigger",
        "<kettu-webhook-request",
        "<kettu-webhook",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace) {
                return true;
            }
        }
    }
    for prefix in ["<kettu-bot-work", "<kettu-bot-work-rules"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if rest.is_empty() || rest.starts_with('>') {
                return true;
            }
        }
    }
    false
}

fn skip_trailing_blank_lines(mut s: &str) -> &str {
    loop {
        let after_spaces = s.trim_start_matches([' ', '\t']);
        if let Some(rest) = after_spaces.strip_prefix("\r\n") {
            s = rest;
        } else if let Some(rest) = after_spaces.strip_prefix('\n') {
            s = rest;
        } else {
            return s;
        }
    }
}

fn strip_one_ahead_block(text: &str) -> Option<&str> {
    let trimmed = text.trim_start();
    const SIMPLE_BLOCKS: &[(&str, &str)] = &[
        ("<kettu-guide>", "</kettu-guide>"),
        ("<diagram-note>", "</diagram-note>"),
        ("<kettu-memory>", "</kettu-memory>"),
        ("<kettu-workspace>", "</kettu-workspace>"),
        ("<kettu-bot-context>", "</kettu-bot-context>"),
        ("<kettu-bot-mention>", "</kettu-bot-mention>"),
        ("<kettu-plan>", "</kettu-plan>"),
        ("<kettu-mcp>", "</kettu-mcp>"),
        ("<kettu-tools>", "</kettu-tools>"),
    ];
    for &(open, close) in SIMPLE_BLOCKS {
        if let Some(after_open) = trimmed.strip_prefix(open) {
            let end = after_open.find(close)?;
            return Some(skip_trailing_blank_lines(&after_open[end + close.len()..]));
        }
    }
    const ATTR_BLOCKS: &[(&str, &str)] = &[
        ("<kettu-bot-memory", "</kettu-bot-memory>"),
        ("<kettu-role", "</kettu-role>"),
    ];
    for &(prefix, close) in ATTR_BLOCKS {
        if let Some(after_prefix) = trimmed.strip_prefix(prefix) {
            let open_rest = if let Some(r) = after_prefix.strip_prefix('>') {
                r
            } else if after_prefix.chars().next().is_some_and(char::is_whitespace) {
                let mut gt_idx = None;
                for (i, ch) in after_prefix.char_indices() {
                    if ch == '<' {
                        return None;
                    }
                    if ch == '>' {
                        gt_idx = Some(i);
                        break;
                    }
                }
                &after_prefix[gt_idx? + 1..]
            } else {
                return None;
            };
            let end = open_rest.find(close)?;
            return Some(skip_trailing_blank_lines(&open_rest[end + close.len()..]));
        }
    }
    None
}

fn without_ahead(text: &str) -> &str {
    if !text.contains("<kettu-") && !text.contains("<diagram-note>") {
        return text;
    }
    let mut rest = text;
    while let Some(next) = strip_one_ahead_block(rest) {
        if next.len() == rest.len() {
            break;
        }
        rest = next;
    }
    if rest != text && rest.trim().is_empty() {
        ""
    } else {
        rest
    }
}

fn strip_one_prompt_header(text: &str) -> Option<&str> {
    let trimmed = text.trim_start();
    const ATTR_HEADERS: &[(&str, &str)] = &[
        ("<kettu-bot-routine", "</kettu-bot-routine>"),
        ("<kettu-external-trigger", "</kettu-external-trigger>"),
        ("<kettu-webhook-request", "</kettu-webhook-request>"),
        ("<kettu-webhook", "</kettu-webhook>"),
    ];
    for &(prefix, close) in ATTR_HEADERS {
        if let Some(after_prefix) = trimmed.strip_prefix(prefix) {
            if let Some(first_ch) = after_prefix.chars().next() {
                if first_ch.is_whitespace() {
                    let after_ws = &after_prefix[first_ch.len_utf8()..];
                    let end = after_ws.find(close)?;
                    return Some(after_ws[end + close.len()..].trim_start());
                }
            }
        }
    }
    const SIMPLE_HEADERS: &[(&str, &str)] = &[
        ("<kettu-bot-work-rules>", "</kettu-bot-work-rules>"),
        ("<kettu-bot-work>", "</kettu-bot-work>"),
    ];
    for &(open, close) in SIMPLE_HEADERS {
        if let Some(after_open) = trimmed.strip_prefix(open) {
            let end = after_open.find(close)?;
            return Some(after_open[end + close.len()..].trim_start());
        }
    }
    None
}

fn strip_prompt_headers(text: &str) -> &str {
    let mut rest = text;
    while starts_with_prompt_header(rest) {
        let Some(next) = strip_one_prompt_header(rest) else {
            break;
        };
        if next.len() == rest.len() {
            break;
        }
        rest = next;
    }
    rest
}

fn title_without_ahead(title: &str) -> &str {
    let mut text = title;
    while starts_with_ahead_tag(text) || starts_with_prompt_header(text) {
        let rest = strip_prompt_headers(without_ahead(text));
        if rest == text {
            return "";
        }
        text = rest;
    }
    if text == title { title } else { text.trim() }
}

fn sanitized_title(title: &str) -> Option<String> {
    let cleaned = title_without_ahead(title);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_owned())
    }
}

fn unwrap_subagent_notification(text: &str) -> &str {
    const OPEN: &str = "<subagent_notification>";
    const CLOSE: &str = "</subagent_notification>";
    let trimmed = text.trim();
    if trimmed.len() < OPEN.len() + CLOSE.len() {
        return text;
    }
    let head = trimmed.get(..OPEN.len());
    let tail = trimmed.get(trimmed.len() - CLOSE.len()..);
    if !head.is_some_and(|h| h.eq_ignore_ascii_case(OPEN))
        || !tail.is_some_and(|t| t.eq_ignore_ascii_case(CLOSE))
    {
        return text;
    }
    let mut inner = &trimmed[OPEN.len()..trimmed.len() - CLOSE.len()];
    if let Some(rest) = inner.strip_prefix("\r\n") {
        inner = rest;
    } else if let Some(rest) = inner.strip_prefix('\n') {
        inner = rest;
    }
    if let Some(rest) = inner.strip_suffix("\r\n") {
        inner = rest;
    } else if let Some(rest) = inner.strip_suffix('\n') {
        inner = rest;
    }
    inner
}

fn is_reserved_codex_title(raw: &str) -> bool {
    let step1 = title_without_ahead(unwrap_subagent_notification(raw));
    let cleaned = title_without_ahead(unwrap_subagent_notification(step1)).trim();
    if cleaned.is_empty() {
        return false;
    }
    let stripped = cleaned.trim_matches(['/', '\\']);
    stripped.eq_ignore_ascii_case("root")
}

// -----------------------------------------------------------------------------
// Platform path normalization and scratch/bot root helpers
// -----------------------------------------------------------------------------

fn strip_windows_prefix(value: &str) -> String {
    let slashed = value.replace('/', "\\");
    if slashed.len() >= 8 && slashed[..8].eq_ignore_ascii_case(r"\\?\UNC\") {
        format!(r"\\{}", &slashed[8..])
    } else if let Some(rest) = slashed.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        slashed
    }
}

fn is_absolute_path(value: &str, is_windows: bool) -> bool {
    if !is_windows {
        return value.starts_with('/');
    }
    let bytes = value.as_bytes();
    let is_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let is_unc = bytes.len() >= 3
        && (bytes[0] == b'\\' || bytes[0] == b'/')
        && (bytes[1] == b'\\' || bytes[1] == b'/')
        && bytes[2] != b'\\'
        && bytes[2] != b'/';
    is_drive || is_unc
}

fn normalize_repository_path(value: &str) -> Option<String> {
    if value.contains('\0') {
        return None;
    }
    let slashed = value.replace('\\', "/");
    let bytes = slashed.as_bytes();
    if slashed.starts_with('/')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return None;
    }
    let mut segments = Vec::new();
    for seg in slashed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        segments.push(seg);
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments.join("/"))
    }
}

fn path_key(value: &str, is_windows: bool) -> String {
    if is_windows {
        let cleaned = strip_windows_prefix(value);
        let bytes = cleaned.as_bytes();
        let (root, rest) = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
        {
            let root = format!("{}:\\", (bytes[0] as char).to_ascii_lowercase());
            let after = cleaned[2..].trim_start_matches('\\');
            (root, after)
        } else if let Some(unc) = cleaned.strip_prefix(r"\\") {
            let mut parts = unc.split('\\').filter(|s| !s.is_empty());
            if let (Some(server), Some(share)) = (parts.next(), parts.next()) {
                let root = format!(r"\\{}\{}", server.to_lowercase(), share.to_lowercase());
                let tail: Vec<&str> = parts.collect();
                let joined = resolve_segments(&tail, '\\');
                return if joined.is_empty() {
                    root
                } else {
                    format!(r"{root}\{}", joined.to_lowercase())
                };
            }
            (r"\\".to_owned(), unc)
        } else {
            (String::new(), cleaned.as_str())
        };
        let segs: Vec<&str> = rest.split('\\').filter(|s| !s.is_empty()).collect();
        let joined = resolve_segments(&segs, '\\').to_lowercase();
        if root.is_empty() {
            joined
        } else if joined.is_empty() {
            root
        } else {
            format!("{root}{joined}")
        }
    } else {
        let leading = value.starts_with('/');
        let segs: Vec<&str> = value.split('/').filter(|s| !s.is_empty()).collect();
        let joined = resolve_segments(&segs, '/');
        if leading {
            if joined.is_empty() {
                "/".to_owned()
            } else {
                format!("/{joined}")
            }
        } else {
            joined
        }
    }
}

fn resolve_segments(segs: &[&str], sep: char) -> String {
    let mut stack: Vec<&str> = Vec::with_capacity(segs.len());
    for &seg in segs {
        if seg == "." {
            continue;
        }
        if seg == ".." {
            stack.pop();
        } else {
            stack.push(seg);
        }
    }
    let mut out = String::new();
    for (idx, seg) in stack.iter().enumerate() {
        if idx > 0 {
            out.push(sep);
        }
        out.push_str(seg);
    }
    out
}

fn key_prefix(base: &str, sep: char) -> String {
    if base.ends_with(sep) {
        base.to_owned()
    } else {
        format!("{base}{sep}")
    }
}

fn is_key_inside(key: &str, base: &str, sep: char) -> bool {
    key != base && key.starts_with(&key_prefix(base, sep))
}

fn is_inside(value: &str, root: &str, is_windows: bool) -> bool {
    if !is_absolute_path(value, is_windows) || !is_absolute_path(root, is_windows) {
        return false;
    }
    let sep = if is_windows { '\\' } else { '/' };
    let key = path_key(value, is_windows);
    let base = path_key(root, is_windows);
    is_key_inside(&key, &base, sep)
}

fn resolve_root_variants(path: &Path, is_windows: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(raw_str) = path.to_str() {
        if !raw_str.is_empty() {
            out.push(path_key(raw_str, is_windows));
        }
    }
    if let Ok(canon) = fs::canonicalize(path) {
        if let Some(canon_str) = canon.to_str() {
            let key = path_key(canon_str, is_windows);
            if !out.contains(&key) {
                out.push(key);
            }
        }
    }
    out
}

fn is_scratch_subdir_name(name: &str) -> bool {
    // Matches `^scratch-\d{4}-\d{2}-\d{2}-[0-9a-f]{6}$` (case-insensitive for lowercased keys).
    let bytes = name.as_bytes();
    if bytes.len() != 25 || !name.starts_with("scratch-") {
        return false;
    }
    bytes[8..12].iter().all(u8::is_ascii_digit)
        && bytes[12] == b'-'
        && bytes[13..15].iter().all(u8::is_ascii_digit)
        && bytes[15] == b'-'
        && bytes[16..18].iter().all(u8::is_ascii_digit)
        && bytes[18] == b'-'
        && bytes[19..25]
            .iter()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn is_scratch_subdir_path(key: &str, is_windows: bool) -> bool {
    let sep = if is_windows { '\\' } else { '/' };
    let last = key.rsplit(sep).next().unwrap_or("");
    is_scratch_subdir_name(last)
}

fn is_in_bots_root(folder: &str, bots_root_key: &str, is_windows: bool) -> bool {
    if folder.is_empty() || bots_root_key.is_empty() {
        return false;
    }
    let sep = if is_windows { '\\' } else { '/' };
    let key = path_key(folder, is_windows);
    let prefix = key_prefix(bots_root_key, sep);
    let Some(rest) = key.strip_prefix(&prefix) else {
        return false;
    };
    let mut parts = rest.split(sep);
    let Some(bot) = parts.next() else {
        return false;
    };
    if bot.is_empty() {
        return false;
    }
    let Some(second) = parts.next() else {
        return false;
    };
    second == "workspace"
}

// -----------------------------------------------------------------------------
// Focused unit tests (isolated temp directories, no real profile or network)
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(label: &str) -> Self {
            let n = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-catalog-test-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create test dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn write_json(&self, rel: &[&str], value: &Value) {
            let mut target = self.path.clone();
            for seg in rel {
                target.push(seg);
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).expect("create parent dirs");
            }
            fs::write(target, serde_json::to_vec(value).unwrap()).expect("write json");
        }

        fn create_threads_db(&self, version: i64, rows: &[(&str, &str, &str, i64, i64)]) {
            let state = self.path.join("state");
            fs::create_dir_all(&state).expect("create state dir");
            let db_path = state.join("threads.db");
            let conn = rusqlite::Connection::open(&db_path).expect("open test db");
            conn.execute_batch(&format!(
                "CREATE TABLE threads (
                    session_id     TEXT PRIMARY KEY,
                    agent_id       TEXT NOT NULL,
                    acp_session_id TEXT NOT NULL,
                    session_json   TEXT NOT NULL,
                    next_pos       INTEGER NOT NULL,
                    updated_at     INTEGER NOT NULL
                 ) STRICT;
                 PRAGMA user_version = {version};"
            ))
            .expect("init schema");
            for &(sid, aid, acp, next_pos, updated_at) in rows {
                conn.execute(
                    "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
                     VALUES (?1, ?2, ?3, '{}', ?4, ?5)",
                    params![sid, aid, acp, next_pos, updated_at],
                )
                .expect("insert thread row");
            }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn is_uuid_v4(value: &str) -> bool {
        if value.len() != 36 {
            return false;
        }
        let bytes = value.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            if matches!(i, 8 | 13 | 18 | 23) {
                if b != b'-' {
                    return false;
                }
            } else if !(b.is_ascii_digit() || matches!(b, b'a'..=b'f')) {
                return false;
            }
        }
        bytes[14] == b'4' && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
    }

    fn base_session(id: &str, agent_id: &str, project_path: &str, updated_at: u64) -> Value {
        json!({
            "id": id,
            "agentId": agent_id,
            "acpSessionId": format!("acp-{id}"),
            "projectPath": project_path,
            "title": format!("Title {id}"),
            "createdAt": 1000,
            "updatedAt": updated_at,
            "lastViewedAt": updated_at,
            "parentId": null,
            "origin": "user",
            "description": null,
            "branch": null
        })
    }

    #[test]
    fn empty_and_missing_profiles_return_valid_empty_catalog() {
        let missing = std::env::temp_dir().join(format!(
            "kettu-catalog-nonexistent-{}-{}",
            std::process::id(),
            NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let frame = catalog(&missing).expect("missing profile is empty catalog");
        assert_eq!(
            frame,
            json!({"v": 1, "op": "catalog", "projects": [], "sessions": []})
        );

        let empty_dir = TestDir::new("empty");
        assert_eq!(
            catalog(empty_dir.path()).unwrap(),
            json!({"v": 1, "op": "catalog", "projects": [], "sessions": []})
        );

        fs::create_dir_all(empty_dir.path().join("state")).unwrap();
        assert_eq!(
            catalog(empty_dir.path()).unwrap(),
            json!({"v": 1, "op": "catalog", "projects": [], "sessions": []})
        );

        empty_dir.write_json(
            &["state", "projects.json"],
            &json!({"version": 1, "projects": []}),
        );
        empty_dir.write_json(
            &["state", "sessions.json"],
            &json!({"version": 1, "sessions": []}),
        );
        assert_eq!(
            catalog(empty_dir.path()).unwrap(),
            json!({"v": 1, "op": "catalog", "projects": [], "sessions": []})
        );
        // Must never create threads.db on cold read.
        assert!(!empty_dir.path().join("state").join("threads.db").exists());
    }

    #[test]
    fn projects_ordering_archive_missing_git_and_handles() {
        let profile = TestDir::new("projects");
        let work = TestDir::new("projects-work");
        let git_repo = work.path().join("repo-a");
        fs::create_dir_all(git_repo.join(".git")).unwrap();
        let plain_dir = work.path().join("plain-b");
        fs::create_dir_all(&plain_dir).unwrap();
        let missing_dir = work.path().join("gone-c");
        let archived_dir = work.path().join("arch-d");
        fs::create_dir_all(&archived_dir).unwrap();

        let git_str = git_repo.to_string_lossy().into_owned();
        let plain_str = plain_dir.to_string_lossy().into_owned();
        let missing_str = missing_dir.to_string_lossy().into_owned();
        let archived_str = archived_dir.to_string_lossy().into_owned();

        profile.write_json(
            &["state", "projects.json"],
            &json!({
                "version": 1,
                "projects": [
                    {"path": plain_str, "name": "Plain", "addedAt": 100, "lastOpenedAt": 500, "pinnedAt": 700},
                    {"path": git_str, "name": "Repo", "addedAt": 200, "lastOpenedAt": 900},
                    {"path": missing_str, "name": "Gone", "addedAt": 300, "lastOpenedAt": 700},
                    {"path": archived_str, "name": "Old", "addedAt": 50, "lastOpenedAt": 999, "archivedAt": 1200}
                ]
            }),
        );

        let frame = catalog(profile.path()).expect("catalog succeeds");
        assert_eq!(frame["v"], 1);
        assert_eq!(frame["op"], "catalog");
        let projects = frame["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 3);
        assert_eq!(projects[0]["name"], "Repo");
        assert_eq!(projects[0]["missing"], false);
        assert_eq!(projects[0]["git"], true);
        assert_eq!(projects[0]["pinnedAt"], Value::Null);
        assert_eq!(projects[1]["name"], "Gone");
        assert_eq!(projects[1]["missing"], true);
        assert_eq!(projects[1]["git"], false);
        assert_eq!(projects[2]["name"], "Plain");
        assert_eq!(projects[2]["missing"], false);
        assert_eq!(projects[2]["git"], false);
        assert_eq!(projects[2]["pinnedAt"], 700);

        let mut handles = HashSet::new();
        for p in projects {
            let h = p["handle"].as_str().expect("uuid handle");
            assert!(is_uuid_v4(h));
            assert!(handles.insert(h.to_owned()));
        }

        // Explicit `order` overrides `lastOpenedAt`, with unordered records trailing by `addedAt`.
        profile.write_json(
            &["state", "projects.json"],
            &json!({
                "version": 1,
                "projects": [
                    {"path": plain_str, "name": "Plain", "addedAt": 100, "lastOpenedAt": 500, "order": 1},
                    {"path": git_str, "name": "Repo", "addedAt": 200, "lastOpenedAt": 900},
                    {"path": missing_str, "name": "Gone", "addedAt": 300, "lastOpenedAt": 700, "order": 0}
                ]
            }),
        );
        let ordered = catalog(profile.path()).unwrap();
        let names: Vec<&str> = ordered["projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["Gone", "Plain", "Repo"]);
    }

    #[test]
    fn protects_internal_sessions_archives_hierarchy_and_projects_metadata() {
        let profile = TestDir::new("sessions");
        let work = TestDir::new("sessions-work");
        let proj = work.path().join("app");
        let wt_ready = work.path().join("wt-ready");
        fs::create_dir_all(&proj).unwrap();
        fs::create_dir_all(&wt_ready).unwrap();
        let proj_str = proj.to_string_lossy().into_owned();
        let wt_str = wt_ready.to_string_lossy().into_owned();
        let scratch_path = profile
            .path()
            .join("scratch")
            .join("scratch-2026-12-30-abcdef")
            .to_string_lossy()
            .into_owned();

        profile.write_json(
            &["state", "projects.json"],
            &json!({
                "version": 1,
                "projects": [
                    {"path": proj_str, "name": "App", "addedAt": 10, "lastOpenedAt": 20}
                ]
            }),
        );

        let mut parent = base_session("u-parent", "claude-code", &proj_str, 5000);
        parent["title"] = json!("<kettu-guide>internal</kettu-guide>\nReal parent title");
        parent["pinnedAt"] = json!(4000);
        parent["pinScope"] = json!("project");
        parent["lastViewedAt"] = json!(4000);
        parent["cache"] = json!({"lastRequestAt": 1000, "ttl": null});
        parent["model"] = json!("claude-sonnet-4-5");
        parent["worktree"] = json!({
            "path": wt_str,
            "branch": "feat/cold",
            "base": "main",
            "baseOid": "0123456789abcdef0123456789abcdef01234567"
        });
        parent["pullRequests"] = json!([
            "https://github.com/octocat/hello-world/pull/1",
            "https://github.com/octocat/hello-world/pull/2"
        ]);
        parent["dismissedReferences"] = json!(["https://github.com/Octocat/Hello-World/pull/1"]);

        // Child user session is newer than parent; parentId must still resolve.
        let mut child_user = base_session("u-child", "codex", &proj_str, 6000);
        child_user["parentId"] = json!("u-parent");
        child_user["title"] = json!("/root");
        child_user["waitingDecisions"] = json!(["dec-1"]);
        child_user["lastViewedAt"] = json!(1000);
        child_user["cache"] = json!({"lastRequestAt": 2000, "ttl": null});
        child_user["model"] = json!("gpt-5.6");

        // Subagent of u-parent with description fallback and lastTurn digest.
        let mut sub_ok = base_session("sub-1", "claude-code", &proj_str, 5500);
        sub_ok["origin"] = json!("subagent");
        sub_ok["parentId"] = json!("u-parent");
        sub_ok["title"] = json!(null);
        sub_ok["description"] = json!("Inspect\tmodule");
        sub_ok["lastTurn"] = json!({"reason": "failed", "endedAt": 5500, "workedMs": 1234});

        // Scratch session under default scratch directory.
        let mut scratch_sess = base_session("u-scratch", "claude-code", &scratch_path, 4500);
        scratch_sess["manualUnread"] = json!(true);
        scratch_sess["cache"] = json!({"lastRequestAt": 5000, "ttl": 3600000});

        // Muted unread session suppressed via agent-inbox.json.
        let mut muted_sess = base_session("u-muted", "claude-code", &proj_str, 4400);
        muted_sess["lastViewedAt"] = json!(1000);

        // Internal and archived sessions that MUST NOT appear in catalog.
        let mut routine = base_session("r-1", "claude-code", &proj_str, 9000);
        routine["origin"] = json!("routine");
        let mut disguised_task = base_session("t-1", "claude-code", &proj_str, 9000);
        disguised_task["task"] = json!({"taskId": "tk-1", "stepId": "st-1", "roundId": "rd-1"});
        let mut bot_main = base_session("b-main", "claude-code", &proj_str, 9000);
        bot_main["origin"] = json!("bot_main");
        let mut bot_sub = base_session("b-sub", "claude-code", &proj_str, 9000);
        bot_sub["origin"] = json!("subagent");
        bot_sub["parentId"] = json!("b-main");
        let mut side = base_session("side-1", "claude-code", &proj_str, 9000);
        side["side"] = json!({"of": "u-parent", "access": "read", "readAt": null});
        let mut side_sub = base_session("side-sub", "claude-code", &proj_str, 9000);
        side_sub["origin"] = json!("subagent");
        side_sub["parentId"] = json!("side-1");
        let mut fake = base_session("fake-1", "fake-agent", &proj_str, 9000);
        fake["origin"] = json!("user");
        let mut archived_parent = base_session("arch-p", "claude-code", &proj_str, 9000);
        archived_parent["archivedAt"] = json!(9100);
        let mut unarchived_child_of_archived =
            base_session("arch-c", "claude-code", &proj_str, 9200);
        unarchived_child_of_archived["parentId"] = json!("arch-p");

        profile.write_json(
            &["state", "sessions.json"],
            &json!({
                "version": 1,
                "sessions": [
                    parent,
                    child_user,
                    sub_ok,
                    scratch_sess,
                    muted_sess,
                    routine,
                    disguised_task,
                    bot_main,
                    bot_sub,
                    side,
                    side_sub,
                    fake,
                    archived_parent,
                    unarchived_child_of_archived
                ]
            }),
        );
        profile.write_json(
            &["state", "workflow-suggestions.json"],
            &json!({
                "version": 1,
                "drafts": {},
                "suggestions": {
                    "wfs-aaaaaaaaaaaa": {
                        "sessionId": "u-child",
                        "purpose": "start",
                        "answer": {"kind": "waiting"}
                    },
                    "wfs-bbbbbbbbbbbb": {
                        "sessionId": "u-parent",
                        "purpose": "start",
                        "answer": {"kind": "waiting"},
                        "passedAt": 1234
                    }
                }
            }),
        );
        profile.write_json(
            &["state", "agent-inbox.json"],
            &json!({
                "version": 1,
                "items": [],
                "muted": [{"kind": "session", "id": "u-muted"}]
            }),
        );
        profile.create_threads_db(
            20,
            &[
                ("u-parent", "claude-code", "acp-u-parent", 4, 5000),
                ("u-child", "codex", "acp-u-child", 2, 6000),
            ],
        );

        let frame = catalog(profile.path()).expect("catalog succeeds");
        let sessions = frame["sessions"].as_array().unwrap();
        let ids: Vec<&str> = sessions.iter().map(|s| s["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            vec!["u-child", "u-parent", "u-scratch", "u-muted", "sub-1"]
        );

        let by_id: HashMap<&str, &Value> = sessions
            .iter()
            .map(|s| (s["id"].as_str().unwrap(), s))
            .collect();

        let p = by_id["u-parent"];
        assert_eq!(p["title"], "Real parent title");
        assert_eq!(p["status"], "closed");
        assert_eq!(p["pinScope"], "project");
        assert_eq!(p["unread"], true);
        assert_eq!(p["permissionCount"], 0);
        assert_eq!(
            p["cache"],
            json!({"state": "known", "lastRequestAt": 1000, "ttl": 300000, "expiresAt": 301000, "estimate": true})
        );
        assert_eq!(p["worktree"]["state"], "ready");
        assert_eq!(p["prs"].as_array().unwrap().len(), 1);
        assert_eq!(p["prs"][0]["number"], 2);
        assert!(is_uuid_v4(p["handle"].as_str().unwrap()));

        let c = by_id["u-child"];
        assert_eq!(c["parentId"], "u-parent");
        assert_eq!(c["child"], true);
        assert_eq!(c["title"], Value::Null); // Codex reserved /root repaired
        assert_eq!(c["permissionCount"], 2); // 1 waitingDecision + 1 waiting workflow suggestion
        assert_eq!(c["unread"], false); // permission overrides unread
        assert!(c.get("cache").is_none()); // Codex without accountKind omits estimate

        let s = by_id["u-scratch"];
        assert_eq!(s["projectPath"], "");
        assert_eq!(s["scratch"], true);
        assert_eq!(s["unread"], true);
        assert_eq!(
            s["cache"],
            json!({"state": "known", "lastRequestAt": 5000, "ttl": 3600000, "expiresAt": 3605000, "estimate": false})
        );

        let m = by_id["u-muted"];
        assert_eq!(m["unread"], false);
        assert_eq!(m["cache"], json!({"state": "none"}));

        let sub = by_id["sub-1"];
        assert_eq!(sub["origin"], "subagent");
        assert_eq!(sub["parentId"], "u-parent");
        assert_eq!(sub["title"], "Inspect module");
        assert_eq!(
            sub["digest"],
            json!({"durationMs": 1234, "taskFailed": true})
        );
        assert!(sub.get("cache").is_none());
    }

    #[test]
    fn delegates_on_migrations_interrupted_pending_or_inconsistent_db() {
        let dir = TestDir::new("delegate");
        let work = TestDir::new("delegate-work");
        let proj_str = work.path().to_string_lossy().into_owned();

        // Unknown projects.json version -> needs_host
        dir.write_json(
            &["state", "projects.json"],
            &json!({"version": 2, "projects": []}),
        );
        assert_eq!(catalog(dir.path()), Err("needs_host"));

        // Valid projects.json, non-empty running-sessions.json -> needs_host
        dir.write_json(
            &["state", "projects.json"],
            &json!({"version": 1, "projects": []}),
        );
        dir.write_json(
            &["state", "running-sessions.json"],
            &json!({"version": 1, "updatedAt": 1000, "gracefulShutdown": false, "sessions": [{"sessionId": "s1", "startedAt": 1000, "waitingForUser": false}]}),
        );
        assert_eq!(catalog(dir.path()), Err("needs_host"));

        // Empty running-sessions.json -> ok
        dir.write_json(
            &["state", "running-sessions.json"],
            &json!({"version": 1, "updatedAt": 1000, "gracefulShutdown": true, "sessions": []}),
        );
        assert!(catalog(dir.path()).is_ok());

        // update-resume.json present -> needs_host
        dir.write_json(
            &["update-resume.json"],
            &json!({"version": 1, "createdAt": 1, "sessions": []}),
        );
        assert_eq!(catalog(dir.path()), Err("needs_host"));
        fs::remove_file(dir.path().join("update-resume.json")).unwrap();

        // project-move-request.json present -> needs_host
        dir.write_json(&["state", "project-move-request.json"], &json!({}));
        assert_eq!(catalog(dir.path()), Err("needs_host"));
        fs::remove_file(dir.path().join("state").join("project-move-request.json")).unwrap();

        // sessions-unreadable.json present -> needs_host
        dir.write_json(
            &["state", "sessions-unreadable.json"],
            &json!({"version": 1, "copies": [], "entries": []}),
        );
        assert_eq!(catalog(dir.path()), Err("needs_host"));
        fs::remove_file(dir.path().join("state").join("sessions-unreadable.json")).unwrap();

        // threads.db old schema version -> needs_host
        dir.create_threads_db(19, &[]);
        assert_eq!(catalog(dir.path()), Err("needs_host"));

        // threads.db schema 20 with rows while sessions.json missing -> needs_host
        fs::remove_file(dir.path().join("state").join("threads.db")).unwrap();
        dir.create_threads_db(20, &[("s1", "claude-code", "acp-1", 1, 1000)]);
        assert_eq!(catalog(dir.path()), Err("needs_host"));

        // threads.db agent mismatch without pending carry -> needs_host
        dir.write_json(
            &["state", "sessions.json"],
            &json!({"version": 1, "sessions": [base_session("s1", "codex", &proj_str, 1000)]}),
        );
        assert_eq!(catalog(dir.path()), Err("needs_host"));

        // With matching carry + earlier agent, takeover consistency is accepted.
        let mut takeover = base_session("s1", "codex", &proj_str, 1000);
        takeover["carry"] = json!({"entryId": "e-1", "fromTurn": 2});
        takeover["earlier"] =
            json!([{"agentId": "claude-code", "acpSessionId": "acp-1", "endedAt": "e-1"}]);
        dir.write_json(
            &["state", "sessions.json"],
            &json!({"version": 1, "sessions": [takeover]}),
        );
        assert!(catalog(dir.path()).is_ok());
    }

    #[test]
    fn rejects_non_directory_profile_and_symlinks() {
        let dir = TestDir::new("safety");
        let file_as_profile = dir.path().join("not-a-dir");
        fs::write(&file_as_profile, b"x").unwrap();
        assert_eq!(catalog(&file_as_profile), Err("host_start_failed"));

        let state_as_file = TestDir::new("state-file");
        fs::write(state_as_file.path().join("state"), b"x").unwrap();
        assert_eq!(catalog(state_as_file.path()), Err("host_start_failed"));

        // Orphan WAL without threads.db -> needs_host
        let orphan_wal = TestDir::new("orphan-wal");
        fs::create_dir_all(orphan_wal.path().join("state")).unwrap();
        fs::write(
            orphan_wal.path().join("state").join("threads.db-wal"),
            b"wal",
        )
        .unwrap();
        assert_eq!(catalog(orphan_wal.path()), Err("needs_host"));

        // Symlink protection test (runs when OS permissions allow creating symlinks).
        let sym_profile = TestDir::new("symlink");
        fs::create_dir_all(sym_profile.path().join("state")).unwrap();
        let target_file = dir.path().join("target-projects.json");
        fs::write(&target_file, br#"{"version":1,"projects":[]}"#).unwrap();
        let link_path = sym_profile.path().join("state").join("projects.json");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target_file, &link_path).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&target_file, &link_path).is_ok();
        if linked {
            assert_eq!(catalog(sym_profile.path()), Err("host_start_failed"));
        }
    }

    #[test]
    fn breaks_parent_cycles_symmetrically_without_losing_rows() {
        let dir = TestDir::new("cycles");
        let work = TestDir::new("cycles-work");
        let proj = work.path().to_string_lossy().into_owned();
        let mut a = base_session("a", "claude-code", &proj, 2000);
        a["parentId"] = json!("b");
        let mut b = base_session("b", "claude-code", &proj, 1000);
        b["parentId"] = json!("a");
        let mut leaf = base_session("c", "claude-code", &proj, 1500);
        leaf["parentId"] = json!("a");

        dir.write_json(
            &["state", "sessions.json"],
            &json!({"version": 1, "sessions": [a, b, leaf]}),
        );
        let frame = catalog(dir.path()).unwrap();
        let by_id: HashMap<&str, &Value> = frame["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| (s["id"].as_str().unwrap(), s))
            .collect();
        assert!(by_id["a"].get("parentId").is_none());
        assert!(by_id["b"].get("parentId").is_none());
        assert_eq!(by_id["c"]["parentId"], "a");
    }

    #[test]
    fn recognizes_custom_scratch_root_and_rejects_duplicate_project_keys() {
        let dir = TestDir::new("custom-scratch");
        let scratch_root = TestDir::new("scratch-root");
        let direct_str = scratch_root.path().to_string_lossy().into_owned();

        dir.write_json(
            &["settings.json"],
            &json!({
                "version": 1,
                "general": {
                    "scratchRoot": direct_str,
                    "scratchSessionSubdirs": false
                }
            }),
        );
        dir.write_json(
            &["state", "sessions.json"],
            &json!({
                "version": 1,
                "sessions": [base_session("direct-s", "claude-code", &direct_str, 2000)]
            }),
        );

        let frame = catalog(dir.path()).expect("direct scratch catalog succeeds");
        let row = &frame["sessions"][0];
        assert_eq!(row["projectPath"], "");
        assert_eq!(row["scratch"], true);

        // Duplicate project paths (same normalized path key) must delegate to Node merge.
        let dup_a = scratch_root.path().join("alpha");
        let dup_b = dup_a.to_string_lossy().into_owned() + if HOST_IS_WINDOWS { "\\" } else { "/" };
        let dup_a_str = dup_a.to_string_lossy().into_owned();
        dir.write_json(
            &["state", "projects.json"],
            &json!({
                "version": 1,
                "projects": [
                    {"path": dup_a_str, "name": "Alpha", "addedAt": 1, "lastOpenedAt": 2},
                    {"path": dup_b, "name": "Alpha2", "addedAt": 3, "lastOpenedAt": 4}
                ]
            }),
        );
        assert_eq!(catalog(dir.path()), Err("needs_host"));
    }
}
